//! OPML subscription import. No discovery or network requests.
use super::{FeedConfig, subscriptions::existing};
use crate::storage::{Storage, StorageError};
use quick_xml::{
    Reader, XmlVersion,
    events::{BytesStart, Event},
};
use reqwest::Url;
use rusqlite::params;
use serde::Serialize;

#[derive(Default, Serialize)]
pub struct Report {
    pub added: Vec<String>,
    pub skipped: Vec<String>,
    pub invalid: Vec<Invalid>,
}

#[derive(Serialize)]
pub struct Invalid {
    pub outline: usize,
    pub reason: &'static str,
}

struct Subscription {
    url: String,
    title: Option<String>,
    folder: Option<usize>,
}

// Store each outline name once. A long folder name shared by thousands of
// subscriptions should neither be copied nor written thousands of times.
struct Folder {
    name: String,
    depth: usize,
    parent: Option<usize>,
    id: Option<i64>,
}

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
    report: Report,
}

#[derive(Default)]
struct Outline {
    title: Option<String>,
    url: Option<String>,
    feed_type: bool,
}

impl Outline {
    fn read(start: &BytesStart<'_>) -> quick_xml::Result<Self> {
        let mut outline = Self::default();
        let mut text = None;
        for attr in start.attributes() {
            let attr = attr?;
            let value = attr.normalized_value(XmlVersion::Implicit1_0)?;
            let value = value.trim();
            match attr.key.as_ref().to_ascii_lowercase().as_slice() {
                b"xmlurl" => outline.url = Some(value.into()),
                b"title" if !value.is_empty() => outline.title = Some(value.into()),
                b"text" if !value.is_empty() => text = Some(value.into()),
                b"type" => {
                    outline.feed_type = matches!(
                        value.to_ascii_lowercase().as_str(),
                        "rss" | "atom" | "feed" | "json" | "jsonfeed"
                    )
                }
                _ => {}
            }
        }
        outline.title = outline.title.or(text);
        Ok(outline)
    }
}

fn feed_url(raw: Option<String>) -> Result<String, &'static str> {
    let raw = raw.filter(|s| !s.is_empty()).ok_or("missing xmlUrl")?;
    // URL parsers can repair "https:///path" by treating the path as a host.
    if !raw
        .split_once("://")
        .is_some_and(|(_, rest)| !rest.starts_with(['/', '\\']))
    {
        return Err("expected an absolute xmlUrl");
    }
    let mut url = Url::parse(&raw).map_err(|_| "invalid xmlUrl")?;
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err("expected an HTTP or HTTPS xmlUrl");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("embedded credentials are unsupported");
    }
    url.set_fragment(None);
    Ok(url.into())
}

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("invalid OPML XML")]
    Xml(#[from] quick_xml::Error),
    #[error("expected a complete OPML document with a body")]
    Structure,
    #[error(transparent)]
    Storage(#[from] StorageError),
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
    loop {
        match reader.read_event()? {
            Event::Start(start) => {
                depth += 1;
                let name = start.name();
                if depth == 1 {
                    if root || !name.as_ref().eq_ignore_ascii_case(b"opml") {
                        return Err(ImportError::Structure);
                    }
                    root = true;
                } else if depth == 2 && name.as_ref().eq_ignore_ascii_case(b"body") {
                    if body {
                        return Err(ImportError::Structure);
                    }
                    body = true;
                    in_body = true;
                } else if in_body && name.as_ref().eq_ignore_ascii_case(b"outline") {
                    number += 1;
                    let outline = Outline::read(&start)?;
                    if outline.url.is_none() && !outline.feed_type {
                        if let Some(title) = outline.title {
                            plan.folders.push(Folder {
                                name: title,
                                depth,
                                parent: folder,
                                id: None,
                            });
                            folder = Some(plan.folders.len() - 1);
                        }
                        continue;
                    }
                    match feed_url(outline.url) {
                        Ok(url) => plan.feeds.push(Subscription {
                            url,
                            title: outline.title,
                            folder,
                        }),
                        Err(reason) => plan.report.invalid.push(Invalid {
                            outline: number,
                            reason,
                        }),
                    }
                }
            }
            Event::End(_) => {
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
            Event::Text(text) if depth == 0 && !text.iter().all(u8::is_ascii_whitespace) => {
                return Err(ImportError::Structure);
            }
            Event::Eof if depth == 0 && body => return Ok(plan),
            Event::Eof => return Err(ImportError::Structure),
            _ => {}
        }
    }
}

impl Storage {
    /// Validate the document before taking the writer lock. Duplicate checks,
    /// folder creation and first deadlines share one immediate transaction.
    pub async fn import_opml(&self, xml: &str) -> Result<Report, ImportError> {
        let Plan {
            feeds,
            mut folders,
            mut report,
        } = parse(xml)?;
        Ok(self
            .write(move |db| {
                let tx = db.transaction()?;
                let now: i64 = tx.query_row("SELECT unixepoch()", [], |row| row.get(0))?;
                for feed in feeds {
                    let config = FeedConfig::builtin(feed.url);
                    if existing(&tx, &config, None)?.is_some() {
                        report.skipped.push(config.url);
                        continue;
                    }
                    let folder_id = feed
                        .folder
                        .map(|index| folder_id(&tx, &mut folders, index))
                        .transpose()?;
                    tx.execute(
                        "INSERT INTO feeds(url,source,config,folder_id,title,next_fetch_at)
                     VALUES(?,?,?,?,?,?)",
                        params![
                            config.url,
                            config.source,
                            config.config.to_string(),
                            folder_id,
                            feed.title,
                            now + report.added.len() as i64
                        ],
                    )?;
                    report.added.push(config.url);
                }
                tx.commit()?;
                Ok(report)
            })
            .await?)
    }
}
