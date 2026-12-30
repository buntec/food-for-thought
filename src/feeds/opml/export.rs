//! OPML that other readers understand and that fft imports without losing feeds or folders.
use super::{BUILTIN, NAMESPACE};
use crate::{
    feeds::{Feed, feed, folders::folders},
    storage::{Storage, StorageError},
};
use std::fmt::Write;

// XML 1.0 can't represent most control characters, even as references.
fn is_illegal(c: char) -> bool {
    matches!(c, '\0'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\u{fffe}' | '\u{ffff}')
}

fn attribute(out: &mut String, name: &str, value: &str) {
    write!(out, " {name}=\"").unwrap();
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            // Parsers turn literal line breaks and tabs in attributes into spaces.
            '\t' | '\n' | '\r' => write!(out, "&#{};", c as u32).unwrap(),
            c if is_illegal(c) => out.push(char::REPLACEMENT_CHARACTER),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn name(out: &mut String, feed: &Feed, custom: Option<&str>) {
    let title = custom.or(feed.details.title.as_deref());
    attribute(out, "text", title.unwrap_or(&feed.config.url));
    if let Some(title) = title {
        attribute(out, "title", title);
    }
    if custom.is_some() {
        attribute(out, "fft:renamed", "true");
    }
}

impl Storage {
    /// Sources other than plain feeds have no address that another reader could use.
    /// They go into the head as elements of fft's own, which other readers ignore.
    pub async fn export_opml(&self) -> Result<String, StorageError> {
        self.read(Self::export_from).await
    }

    pub(crate) fn export_from(db: &rusqlite::Connection) -> rusqlite::Result<String> {
        // Both queries must see the same library. Release the snapshot before rendering.
        let (folders, feeds) = {
            let tx = db.unchecked_transaction()?;
            let feeds = tx
                .prepare("SELECT * FROM feeds ORDER BY id")?
                .query_map([], |row| Ok((feed(row)?, row.get("custom_title")?)))?
                .collect::<rusqlite::Result<Vec<(Feed, Option<String>)>>>()?;
            (folders(&tx)?, feeds)
        };
        let mut out = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <opml version=\"2.0\" xmlns:fft=\"{NAMESPACE}\">\n  <head>\n    \
             <title>food-for-thought subscriptions</title>\n    <dateCreated>{}</dateCreated>\n",
            httpdate::fmt_http_date(std::time::SystemTime::now())
        );
        for (feed, custom) in feeds.iter().filter(|(f, _)| f.config.source != BUILTIN) {
            out.push_str("    <fft:feed");
            name(&mut out, feed, custom.as_deref());
            attribute(&mut out, "source", &feed.config.source);
            attribute(&mut out, "url", &feed.config.url);
            let mut config = String::new();
            for c in feed.config.config.to_string().chars() {
                // Only strings can contain these, and JSON has its own escapes.
                if is_illegal(c) {
                    write!(config, "\\u{:04x}", c as u32).unwrap();
                } else {
                    config.push(c);
                }
            }
            attribute(&mut out, "config", &config);
            if let Some(folder) = folders.iter().find(|f| Some(f.id) == feed.folder_id) {
                attribute(&mut out, "folder", &folder.name);
            }
            out.push_str("/>\n");
        }
        out.push_str("  </head>\n  <body>\n");
        let outlines = |out: &mut String, folder: Option<i64>, indent: &str| {
            for (feed, custom) in &feeds {
                if feed.config.source != BUILTIN || feed.folder_id != folder {
                    continue;
                }
                write!(out, "{indent}<outline type=\"rss\"").unwrap();
                name(out, feed, custom.as_deref());
                attribute(out, "xmlUrl", &feed.config.url);
                if let Some(url) = &feed.details.site_url {
                    attribute(out, "htmlUrl", url);
                }
                out.push_str("/>\n");
            }
        };
        for folder in &folders {
            let mut members = feeds.iter().filter(|(f, _)| f.folder_id == Some(folder.id));
            let is_empty = members.next().is_none();
            let mut children = String::new();
            outlines(&mut children, Some(folder.id), "      ");
            // Other readers would show a folder with only scraped feeds as empty.
            if children.is_empty() && !is_empty {
                continue;
            }
            out.push_str("    <outline");
            attribute(&mut out, "text", &folder.name);
            attribute(&mut out, "title", &folder.name);
            if is_empty {
                // Without this, import takes a childless outline for a stray note.
                attribute(&mut out, "fft:folder", "true");
                out.push_str("/>\n");
            } else {
                write!(out, ">\n{children}    </outline>\n").unwrap();
            }
        }
        outlines(&mut out, None, "    ");
        out.push_str("  </body>\n</opml>\n");
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feeds::{FeedConfig, PluginSource};

    type Row = (
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    );

    async fn library(db: &Storage) -> (Vec<String>, Vec<Row>) {
        let folders = db.folders().await.unwrap();
        let feeds = db
            .read(|db| {
                db.prepare(
                    "SELECT f.source,f.url,f.config,coalesce(f.custom_title,f.title,f.url),
                        f.custom_title,d.name
                     FROM feeds f LEFT JOIN folders d ON d.id=f.folder_id ORDER BY 1,2,3",
                )?
                .query_map([], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                })?
                .collect()
            })
            .await
            .unwrap();
        (folders.into_iter().map(|f| f.name).collect(), feeds)
    }

    #[tokio::test]
    async fn import_restores_every_feed_and_folder() {
        let dir = tempfile::tempdir().unwrap();
        let db = Storage::open(&dir.path().join("a")).await.unwrap();
        let page = || reqwest::Url::parse("https://site.example/news?a=1&b=2").unwrap();
        let nested = db.ensure_folder("News / <Local> & \"more\"\nü".into());
        let nested = Some(nested.await.unwrap());
        let scraped = Some(db.ensure_folder("Only scraped".into()).await.unwrap());
        db.ensure_folder("Empty".into()).await.unwrap();
        let options = r#"{"topic":"a \"b\" <c> & \ud83d\ude00\uffff\u0001\n","n":1.50,"on":true}"#;
        let plugin = |config: &str| FeedConfig {
            url: page().into(),
            source: "plugin:news".into(),
            config: PluginSource::parse_config(config).unwrap(),
        };
        for (config, folder, title, custom) in [
            (
                FeedConfig::builtin("https://a.example/f?a=1&b=2".into()),
                nested,
                Some("A & <b> \"c\"\tü"),
                None,
            ),
            (
                FeedConfig::builtin("https://b.example/".into()),
                None,
                Some("B"),
                Some("Mine"),
            ),
            (
                FeedConfig::builtin("https://untitled.example/".into()),
                None,
                None,
                None,
            ),
            (
                FeedConfig::builtin("https://named.example/".into()),
                None,
                Some("Publisher"),
                Some("https://named.example/"),
            ),
            (
                FeedConfig::css(page(), "li > a[href*=\"x\"]", ":scope", None, None, None),
                nested,
                Some("Scraped"),
                Some("Renamed"),
            ),
            (
                FeedConfig::css(page(), "li", "a", Some("h2"), Some("time"), Some("p")),
                None,
                None,
                None,
            ),
            (plugin(options), scraped, Some("Plugin"), None),
            (
                plugin("{}"),
                None,
                None,
                Some("https://site.example/news?a=1&b=2"),
            ),
        ] {
            let id = db.add_feed(config, folder).await.unwrap();
            db.write(move |db| {
                db.execute(
                    "UPDATE feeds SET title=?,custom_title=? WHERE id=?",
                    (title, custom, id),
                )
            })
            .await
            .unwrap();
        }
        let xml = db.export_opml().await.unwrap();

        let copy = Storage::open(&dir.path().join("b")).await.unwrap();
        let report = copy.import_opml(xml.as_bytes()).await.unwrap();
        assert!(report.invalid.is_empty() && report.skipped.is_empty());
        assert_eq!(report.added.len(), 8);
        assert_eq!(library(&copy).await, library(&db).await, "{xml}");

        // Nothing changes on a second import.
        let report = copy.import_opml(xml.as_bytes()).await.unwrap();
        assert!(report.added.is_empty());
        assert_eq!(report.skipped.len(), 8);
        assert_eq!(library(&copy).await, library(&db).await);

        // Other readers look at outlines only. None may lack a feed address or look empty.
        let (_, body) = xml.split_once("<body>").unwrap();
        assert!(!body.contains("site.example") && !body.contains("Only scraped"));
        assert_eq!(body.matches("xmlUrl=").count(), 4);
    }

    #[tokio::test]
    async fn characters_that_xml_forbids_are_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let db = Storage::open(dir.path()).await.unwrap();
        db.ensure_folder("a\u{1}b".into()).await.unwrap();
        let xml = db.export_opml().await.unwrap();
        assert!(xml.contains("text=\"a\u{fffd}b\""), "{xml}");
    }

    #[tokio::test]
    async fn only_top_level_folders_are_created_empty() {
        let dir = tempfile::tempdir().unwrap();
        let db = Storage::open(dir.path()).await.unwrap();
        let depth = 2000;
        let xml = format!(
            "<opml><body>{}{}<outline text='Note'/></body></opml>",
            "<outline text='Deep' fft:folder='true'>".repeat(depth),
            "</outline>".repeat(depth)
        );
        db.import_opml(xml.as_bytes()).await.unwrap();
        let names = db.folders().await.unwrap();
        assert_eq!(names.len(), 1);
        assert_eq!(names[0].name, "Deep");
    }

    #[tokio::test]
    async fn damaged_scraped_feeds_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let db = Storage::open(dir.path()).await.unwrap();
        let mut xml = String::from("<opml><head>\n");
        // As in outlines, the first of repeated attributes wins.
        let repeated = " source=\"feed\" url=\"nowhere\" config=\"\" text=\"Last\"";
        let css = r#"{"item":"li","link":"a"}"#;
        for (source, url, config) in [
            ("css", "https://ok.example/", css),
            ("css", "https://user:secret@x.example/", css),
            ("css", "https://x.example/", r#"{"item":"li"}"#),
            (
                "css",
                "https://x.example/",
                r#"{"item":"li","link":"a","title":1}"#,
            ),
            ("css", "https://x.example/", "not json"),
            ("plugin:../x", "https://x.example/", "{}"),
            ("plugin:x", "https://x.example/", "[]"),
            ("plugin:x", "https://x.example/", r#"{"url":"https://y"}"#),
            ("feed", "https://x.example/", "null"),
        ] {
            xml.push_str("<fft:feed text=\"T\"");
            attribute(&mut xml, "source", source);
            attribute(&mut xml, "url", url);
            attribute(&mut xml, "config", config);
            xml.push_str(repeated);
            xml.push_str("/>\n");
        }
        xml.push_str("</head><body/></opml>");
        let report = db.import_opml(xml.as_bytes()).await.unwrap();
        assert_eq!(report.added, ["https://ok.example/"]);
        assert_eq!(report.invalid.len(), 8);
        for (i, issue) in report.invalid.iter().enumerate() {
            assert_eq!((issue.outline, issue.line), (None, i + 3));
            assert_eq!(issue.title.as_deref(), Some("T"));
        }
        // Stored like a subscription made with `fft add`, so that duplicates are found.
        let feed = db.feeds().await.unwrap().remove(0);
        let url = reqwest::Url::parse("https://ok.example/").unwrap();
        assert_eq!(
            feed.config,
            FeedConfig::css(url, "li", "a", None, None, None)
        );
    }
}
