//! OPML subscription import and export. No discovery or network requests.
use super::{FeedConfig, PluginSource, subscriptions::existing};
use crate::{
    plugins::valid_name,
    storage::{Storage, StorageError},
};
use quick_xml::{
    Reader, XmlVersion,
    events::{BytesStart, Event, attributes::Attribute},
};
use reqwest::Url;
use rusqlite::params;
use serde::Serialize;

mod export;

/// Identifies the names that fft adds to OPML. Import only looks at their `fft:` prefix.
const NAMESPACE: &str = "https://github.com/buntec/food-for-thought";
const BUILTIN: &str = "feed";

#[derive(Default, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(rename = "ImportReport"))]
pub struct Report {
    pub added: Vec<String>,
    pub skipped: Vec<String>,
    pub invalid: Vec<Invalid>,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(rename = "InvalidFeed"))]
pub struct Invalid {
    /// None for a feed in the document's head, which isn't an outline.
    pub outline: Option<usize>,
    pub line: usize,
    pub title: Option<String>,
    pub reason: &'static str,
}

struct Subscription {
    config: FeedConfig,
    title: Option<String>,
    renamed: bool,
    folder: Option<usize>,
}

// Store each outline name once. A long folder name shared by thousands of
// subscriptions should neither be copied nor written thousands of times.
struct Folder {
    name: String,
    depth: usize,
    /// Length of the name it gets in fft, which includes the folders around it.
    length: usize,
    parent: Option<usize>,
    id: Option<i64>,
}

/// Every folder with a feed stores its full path, which grows with the square of the
/// depth. Feeds in deeper folders go to the last one that fits.
const MAX_PATH: usize = 1024;

fn folder_id(
    db: &rusqlite::Connection,
    folders: &mut [Folder],
    index: usize,
) -> rusqlite::Result<i64> {
    if let Some(id) = folders[index].id {
        return Ok(id);
    }
    let mut path = Vec::new();
    let mut cursor = Some(index);
    while let Some(i) = cursor {
        path.push(folders[i].name.as_str());
        cursor = folders[i].parent;
    }
    path.reverse();
    let id = super::ensure_folder(db, &path.join(" / "))?;
    folders[index].id = Some(id);
    Ok(id)
}

#[derive(Default)]
struct Plan {
    feeds: Vec<Subscription>,
    folders: Vec<Folder>,
    /// Folders to create even without a new feed.
    empty: Vec<usize>,
    report: Report,
}

#[derive(Default)]
struct Outline {
    title: Option<String>,
    url: Option<String>,
    expects_url: bool,
    is_folder: bool,
    renamed: bool,
}

// Some exports mix escaped XML with literal ampersands and HTML entities.
// Decode valid references individually and preserve the rest verbatim.
fn lenient_value(raw: &str) -> String {
    let mut result = String::new();
    for chunk in raw.split_inclusive(';') {
        if let Some(i) = chunk.rfind('&')
            && let Ok(decoded) = quick_xml::escape::unescape(&chunk[i..])
        {
            result.push_str(&chunk[..i]);
            result.push_str(&decoded);
        } else {
            result.push_str(chunk);
        }
    }
    result
}

fn value(attr: &Attribute<'_>) -> String {
    let value = attr
        .normalized_value(XmlVersion::Implicit1_0)
        .unwrap_or_else(|_| lenient_value(&attr.value).into());
    value.trim().to_owned()
}

// SQLite length() stops at NUL. A damaged folder label must not
// violate the nonempty name constraint and roll back every feed.
fn is_name(s: &str) -> bool {
    !s.is_empty() && !s.contains('\0')
}

// Readers sometimes copy the rejected URL into the title.
fn safe_title(title: Option<&String>) -> Option<String> {
    title
        .filter(|s| !(s.contains("://") && s.contains('@')))
        .cloned()
}

// Exports name a feed without a title by its URL. That isn't a title, unless the user chose it.
fn given_title(title: Option<String>, url: &str, renamed: bool) -> Option<String> {
    title.filter(|title| renamed || title != url)
}

impl Outline {
    fn read(start: &BytesStart<'_>) -> Self {
        let mut outline = Self::default();
        let mut text = None;
        let mut kind = None;
        let mut folder = None;
        let mut renamed = None;
        let mut malformed = false;
        for attr in start.attributes().with_checks(false) {
            let Ok(attr) = attr else {
                malformed = true;
                continue;
            };
            let slot = match attr.key.as_ref().to_ascii_lowercase().as_str() {
                "xmlurl" => &mut outline.url,
                "title" => &mut outline.title,
                "text" => &mut text,
                "type" => &mut kind,
                "fft:folder" => &mut folder,
                "fft:renamed" => &mut renamed,
                _ => continue,
            };
            slot.get_or_insert_with(|| value(&attr));
        }
        outline.title = outline.title.into_iter().chain(text).find(|s| is_name(s));
        outline.is_folder = folder.as_deref() == Some("true");
        outline.renamed = renamed.as_deref() == Some("true");
        outline.expects_url = malformed
            || kind.is_some_and(|value| {
                matches!(
                    value.to_ascii_lowercase().as_str(),
                    "rss" | "atom" | "feed" | "json" | "jsonfeed"
                )
            });
        outline
    }
}

fn feed_url(raw: &str) -> Result<String, &'static str> {
    let expanded;
    let raw = if let Some((scheme, rest)) = raw.split_once(':')
        && scheme.eq_ignore_ascii_case("feed")
    {
        if rest.starts_with("//") {
            expanded = format!("http:{rest}");
            &expanded
        } else {
            rest
        }
    } else {
        raw
    };
    // Don't request a different resource after lossy decoding or URL
    // parser repairs. Check the scheme separator before any nested URL.
    if raw.contains(char::is_control) || raw.contains(char::REPLACEMENT_CHARACTER) {
        return Err("invalid characters in xmlUrl");
    }
    if !raw
        .split_once(':')
        .and_then(|(_, rest)| rest.strip_prefix("//"))
        .is_some_and(|rest| !rest.starts_with(['/', '\\']))
    {
        return Err("expected an absolute xmlUrl");
    }
    let mut url = Url::parse(raw).map_err(|_| "invalid xmlUrl")?;
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err("expected an HTTP or HTTPS xmlUrl");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("embedded credentials are unsupported");
    }
    url.set_fragment(None);
    Ok(url.into())
}

/// A CSS selector or plugin subscription, which fft exports to the head.
struct Scraped {
    title: Option<String>,
    renamed: bool,
    folder: Option<String>,
    config: Result<FeedConfig, &'static str>,
}

impl Scraped {
    fn read(start: &BytesStart<'_>) -> Self {
        let mut fields = std::collections::HashMap::new();
        for attr in start.attributes().with_checks(false).flatten() {
            let key = attr.key.as_ref().to_owned();
            fields.entry(key).or_insert_with(|| value(&attr));
        }
        let get = |name: &str| fields.get(name);
        let name = |name| get(name).filter(|s| is_name(s)).cloned();
        let text = |name| get(name).map(String::as_str).unwrap_or_default();
        Self {
            title: name("title").or_else(|| name("text")),
            renamed: text("fft:renamed") == "true",
            folder: name("folder"),
            config: scraped_config(text("source"), text("url"), text("config")),
        }
    }
}

// Normalize as `fft add` does, as duplicates are recognized by the stored options.
fn scraped_config(source: &str, url: &str, options: &str) -> Result<FeedConfig, &'static str> {
    const OPTIONS: &str = "invalid source options";
    let url = feed_url(url)?;
    let config = PluginSource::parse_config(options).map_err(|_| OPTIONS)?;
    let fields = config.as_object().ok_or(OPTIONS)?;
    if source == "css" {
        let field = |name: &str| match fields.get(name) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(value) => value.as_str().map(Some).ok_or(OPTIONS),
        };
        return Ok(FeedConfig::css(
            Url::parse(&url).map_err(|_| "invalid url")?,
            field("item")?.ok_or(OPTIONS)?,
            field("link")?.ok_or(OPTIONS)?,
            field("title")?,
            field("date")?,
            field("content")?,
        ));
    }
    if !source.strip_prefix("plugin:").is_some_and(valid_name) {
        return Err("unknown source");
    }
    if fields.contains_key("url") {
        return Err(OPTIONS);
    }
    Ok(FeedConfig {
        url,
        source: source.into(),
        config,
    })
}

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("invalid OPML at line {line}: {reason}")]
    Structure { line: usize, reason: String },
    #[error(transparent)]
    Storage(#[from] StorageError),
}

// XML counts CR, LF and CRLF as one line break each.
fn line_breaks(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .enumerate()
        .filter(|&(i, &byte)| byte == b'\n' || (byte == b'\r' && bytes.get(i + 1) != Some(&b'\n')))
        .count()
}

fn parse(xml: &str) -> Result<Plan, ImportError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().expand_empty_elements = true;
    let mut plan = Plan::default();
    let mut depth = 0usize;
    let mut root = false;
    let mut body = false;
    let mut in_body = false;
    let mut folder = None;
    let mut number = 0;
    let mut pending_leaf = None;
    let mut line = 1;
    let mut offset = 0;
    loop {
        let pos = reader.buffer_position() as usize;
        line += line_breaks(&xml.as_bytes()[offset..pos]);
        offset = pos;
        let error = |reason: &str| ImportError::Structure {
            line,
            reason: reason.into(),
        };
        let event = reader
            .read_event()
            .map_err(|cause| ImportError::Structure {
                line: 1 + line_breaks(&xml.as_bytes()[..reader.error_position() as usize]),
                // The error itself only names its kind. Mismatched element names
                // come directly from the input.
                reason: std::error::Error::source(&cause)
                    .map_or_else(|| cause.to_string(), |detail| format!("{cause}: {detail}"))
                    .escape_debug()
                    .to_string(),
            })?;
        match event {
            Event::Start(start) => {
                depth += 1;
                let name = start.name();
                if depth == 1 {
                    if root || !name.as_ref().eq_ignore_ascii_case("opml") {
                        return Err(error("expected a single opml root element"));
                    }
                    root = true;
                } else if depth == 2 && name.as_ref().eq_ignore_ascii_case("body") {
                    if body {
                        return Err(error("duplicate body element"));
                    }
                    body = true;
                    in_body = true;
                } else if in_body && name.as_ref().eq_ignore_ascii_case("outline") {
                    number += 1;
                    // A child proves its parent is a folder even if that parent
                    // was marked as a feed or had an empty xmlUrl.
                    pending_leaf = None;
                    let outline = Outline::read(&start);
                    let invalid = |reason| Invalid {
                        outline: Some(number),
                        line,
                        title: safe_title(outline.title.as_ref()),
                        reason,
                    };
                    let Some(url) = outline.url.as_deref().filter(|s| !s.is_empty()) else {
                        if outline.url.is_some() || outline.expects_url {
                            pending_leaf = Some((depth, invalid("missing xmlUrl")));
                        }
                        let length = |title: &String| {
                            folder.map_or(0, |i: usize| plan.folders[i].length + 3) + title.len()
                        };
                        if let Some(title) = outline.title
                            && let length = length(&title)
                            && (length <= MAX_PATH || folder.is_none())
                        {
                            plan.folders.push(Folder {
                                name: title,
                                depth,
                                length,
                                parent: folder,
                                id: None,
                            });
                            let index = plan.folders.len() - 1;
                            folder = Some(index);
                            // Export marks only top-level folders. Creating nested ones would
                            // store every path in full, which grows with the square of the depth.
                            if outline.is_folder && plan.folders[index].parent.is_none() {
                                plan.empty.push(index);
                            }
                        }
                        continue;
                    };
                    match feed_url(url) {
                        Ok(url) => plan.feeds.push(Subscription {
                            title: given_title(outline.title, &url, outline.renamed),
                            config: FeedConfig::builtin(url),
                            renamed: outline.renamed,
                            folder,
                        }),
                        Err(reason) => plan.report.invalid.push(invalid(reason)),
                    }
                } else if !in_body && name.as_ref() == "fft:feed" {
                    let feed = Scraped::read(&start);
                    match feed.config {
                        Ok(config) => {
                            let folder = feed.folder.map(|name| {
                                plan.folders.push(Folder {
                                    length: name.len(),
                                    name,
                                    depth,
                                    parent: None,
                                    id: None,
                                });
                                plan.folders.len() - 1
                            });
                            plan.feeds.push(Subscription {
                                title: given_title(feed.title, &config.url, feed.renamed),
                                config,
                                renamed: feed.renamed,
                                folder,
                            });
                        }
                        Err(reason) => plan.report.invalid.push(Invalid {
                            outline: None,
                            line,
                            title: safe_title(feed.title.as_ref()),
                            reason,
                        }),
                    }
                }
            }
            Event::End(_) => {
                if let Some((_, issue)) = pending_leaf.take_if(|(level, _)| *level == depth) {
                    plan.report.invalid.push(issue);
                }
                if let Some(index) = folder
                    && plan.folders[index].depth == depth
                {
                    folder = plan.folders[index].parent;
                }
                if depth == 2 {
                    in_body = false;
                }
                depth -= 1;
            }
            Event::Decl(_) | Event::DocType(_) if root => {
                return Err(error("XML declarations and doctypes must precede opml"));
            }
            Event::CData(_) | Event::GeneralRef(_) if depth == 0 => {
                return Err(error("unexpected content outside opml"));
            }
            Event::Text(text) if depth == 0 && !text.bytes().all(|b| b.is_ascii_whitespace()) => {
                return Err(error("unexpected text outside opml"));
            }
            Event::Eof if depth == 0 && body => return Ok(plan),
            Event::Eof if depth != 0 => {
                return Err(error("unexpected end of file with unclosed elements"));
            }
            Event::Eof => return Err(error("missing opml body")),
            _ => {}
        }
    }
}

impl Storage {
    /// Decode the original file bytes using the BOM or XML declaration.
    /// Validate the document before taking the writer lock. Duplicate checks,
    /// folder creation and first deadlines share one immediate transaction.
    pub async fn import_opml(&self, bytes: &[u8]) -> Result<Report, ImportError> {
        let xml = super::builtin::decode_bytes(bytes, || None);
        let Plan {
            feeds,
            mut folders,
            empty,
            mut report,
        } = parse(&xml)?;
        Ok(self
            .write(move |db| {
                let tx = db.transaction()?;
                let now: i64 = tx.query_row("SELECT unixepoch()", [], |row| row.get(0))?;
                for feed in feeds {
                    let config = feed.config;
                    if existing(&tx, &config, None)?.is_some() {
                        report.skipped.push(config.url);
                        continue;
                    }
                    let folder_id = feed
                        .folder
                        .map(|index| folder_id(&tx, &mut folders, index))
                        .transpose()?;
                    // Keep a name the user chose when the feed is refreshed.
                    let (title, custom) = if feed.renamed {
                        (None, feed.title)
                    } else {
                        (feed.title, None)
                    };
                    tx.execute(
                        "INSERT INTO feeds(url,source,config,folder_id,title,custom_title,next_fetch_at)
                     VALUES(?,?,?,?,?,?,?)",
                        params![
                            config.url,
                            config.source,
                            config.config.to_string(),
                            folder_id,
                            title,
                            custom,
                            now + report.added.len() as i64
                        ],
                    )?;
                    report.added.push(config.url);
                }
                for index in empty {
                    folder_id(&tx, &mut folders, index)?;
                }
                tx.commit()?;
                Ok(report)
            })
            .await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn deep_folders_cannot_multiply_their_names() {
        let name = "n".repeat(100);
        let mut opml = String::from("<opml><body>");
        for i in 0..200 {
            opml.push_str(&format!(
                "<outline text='{name}'><outline xmlUrl='https://example.org/{i}'/>"
            ));
        }
        opml.push_str(&"</outline>".repeat(200));
        // A feed after them is back at the top.
        opml.push_str("<outline xmlUrl='https://example.org/last'/></body></opml>");
        let dir = tempfile::tempdir().unwrap();
        let db = Storage::open(dir.path()).await.unwrap();
        let report = db.import_opml(opml.as_bytes()).await.unwrap();
        assert_eq!((report.added.len(), report.invalid.len()), (201, 0));
        let (folders, longest, loose): (i64, i64, i64) = db
            .read(|db| {
                db.query_row(
                    "SELECT count(*), max(length(name)),
                        (SELECT count(*) FROM feeds WHERE folder_id IS NULL) FROM folders",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
            })
            .await
            .unwrap();
        assert!((2..=10).contains(&folders) && longest <= MAX_PATH as i64);
        assert_eq!(loose, 1);
    }
}
