//! Finds, checks and stores the icons of the feeds' sites, in the background.
//! A missing icon is never a problem of the feed. See docs/ingestion.md.
use crate::{
    feeds::FeedConfig,
    http::{HttpClient, HttpError, Response},
    scrape::{self, Document},
    storage::{Storage, StorageError},
};
use reqwest::{StatusCode, Url};
use rusqlite::{OptionalExtension, params};
use scraper::Selector;
use std::time::{Duration, Instant, SystemTime};
use tokio::task::{JoinSet, spawn_blocking};

mod image;
#[cfg(test)]
mod tests;
use image::{Icon, SHARP};

const DAY: i64 = 86400;
/// After an answer, with or without an icon.
const CHECK_AGAIN: i64 = 30 * DAY;
/// After the site could not be asked.
const RETRY: i64 = 7 * DAY;
const MAX_JOBS: usize = 4;
const IDLE: Duration = Duration::from_secs(5);
const MAX_BYTES: usize = 1024 * 1024;
const MAX_DECLARED: usize = 6;

/// Look for missing and outdated icons until dropped.
pub(crate) async fn run(db: Storage, http: HttpClient) {
    let http = http.background();
    let mut jobs = JoinSet::new();
    loop {
        if jobs.len() < MAX_JOBS {
            match db.claim_icon(now()).await {
                Ok(Some(site)) => {
                    let (db, http) = (db.clone(), http.clone());
                    jobs.spawn(async move {
                        let found = find(&http, &site).await;
                        db.store_icon(site, found, now()).await
                    });
                    continue;
                }
                Ok(None) => (),
                Err(error) => tracing::warn!(%error, "cannot look for missing icons"),
            }
        }
        tokio::select! {
            Some(done) = jobs.join_next() => {
                // After a failure or panic, the claim defers the next attempt.
                if let Err(error) = done.map_err(StorageError::from).flatten() {
                    tracing::warn!(%error, "icon check failed");
                }
            }
            _ = tokio::time::sleep(IDLE) => (),
        }
    }
}

fn now() -> i64 {
    SystemTime::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs() as i64
}

/// What a feed says about where its icon may be.
#[derive(Debug)]
struct Site {
    feed_id: i64,
    source: String,
    url: String,
    site_url: Option<String>,
    icon_url: Option<String>,
}

#[derive(Debug)]
struct Found {
    icon: Option<Icon>,
    /// False if a better icon may only be out of reach right now.
    is_final: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Candidate {
    /// Lower comes first. The second number orders sizes.
    rank: (u8, u32),
    address: String,
}

// Try icons that should be sharp first.
const SCALABLE: u8 = 0;
const LARGE: u8 = 1;
const UNKNOWN: u8 = 2;
const OF_FEED: u8 = 3;
// Made for home screens, so often with a margin.
const TOUCH: u8 = 4;
const SMALL: u8 = 5;
const CONVENTIONAL: u8 = 6;
// Likely invisible in light mode.
const FOR_DARK: u8 = 7;

/// The icons a page declares, best first.
fn declared(page: &Document) -> Vec<Candidate> {
    let mut found = Vec::new();
    for link in page.select(&Selector::parse("link[rel][href]").unwrap()) {
        let attr = |name| link.attr(name).unwrap_or_default().to_ascii_lowercase();
        let rel = attr("rel");
        let has = |token| rel.split_ascii_whitespace().any(|t| t == token);
        let is_touch = has("apple-touch-icon") || has("apple-touch-icon-precomposed");
        if !is_touch && !has("icon") {
            continue;
        }
        let href = link.attr("href").unwrap().trim();
        let is_data = href
            .get(..5)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"));
        let (address, path) = if is_data {
            (href.to_owned(), String::new())
        } else {
            let Some(url) = page.link(href) else { continue };
            let path = url.path().to_ascii_lowercase();
            (url.into(), path)
        };
        let kind = attr("type");
        let is_svg = kind.contains("svg")
            || path.ends_with(".svg")
            || address
                .get(..14)
                .is_some_and(|start| start.eq_ignore_ascii_case("data:image/svg"));
        let size = attr("sizes")
            .split_ascii_whitespace()
            .filter_map(|size| size.split('x').next()?.parse::<u32>().ok())
            .max();
        let rank = if attr("media").contains("dark") {
            (FOR_DARK, 0)
        } else if is_svg {
            (SCALABLE, 0)
        } else if is_touch {
            (TOUCH, 0)
        } else {
            match size {
                Some(size) if size >= SHARP => (LARGE, size),
                Some(size) => (SMALL, SHARP - size),
                None => (UNKNOWN, 0),
            }
        };
        found.push(Candidate { rank, address });
    }
    // Stable, so that the page's order decides between equals.
    found.sort_by_key(|candidate| candidate.rank);
    found.truncate(MAX_DECLARED);
    found
}

/// Whether the server's answer says that there is nothing, not just for now.
fn is_final(result: &Result<Response, HttpError>) -> bool {
    match result {
        Ok(response) => {
            response.status.is_success()
                || matches!(response.status, StatusCode::NOT_FOUND | StatusCode::GONE)
        }
        Err(error) => !matches!(error, HttpError::Timeout | HttpError::Request(_)),
    }
}

async fn find(http: &HttpClient, site: &Site) -> Found {
    let mut complete = true;
    let mut candidates = Vec::new();
    let mut conventional = Vec::new();
    for page in pages(site) {
        let result = http.get(page.as_str(), None).await;
        complete &= is_final(&result);
        let (base, body) = match result {
            Ok(response) if response.status.is_success() => (response.url.clone(), Some(response)),
            _ => (page, None),
        };
        conventional.extend(base.join("/favicon.ico").map(String::from).ok());
        let Some(response) = body else { continue };
        let links = spawn_blocking(move || {
            let text = scrape::page_text(&response).ok()?;
            let deadline = Instant::now() + Duration::from_secs(1);
            // Icons are declared early, so a page that is cut off is fine.
            let (page, _) = Document::parse_partial(&text, response.url, deadline);
            Some(declared(&page))
        });
        candidates = links.await.ok().flatten().unwrap_or_default();
        if !candidates.is_empty() {
            break;
        }
    }
    candidates.extend(site.icon_url.clone().map(|address| Candidate {
        rank: (OF_FEED, 0),
        address,
    }));
    candidates.extend(conventional.into_iter().map(|address| Candidate {
        rank: (CONVENTIONAL, 0),
        address,
    }));
    candidates.sort_by_key(|candidate| candidate.rank);

    let http = http.with_limit(MAX_BYTES);
    let mut tried = Vec::new();
    let mut best: Option<Icon> = None;
    for Candidate { rank, address } in candidates {
        if tried.contains(&address) {
            continue;
        }
        if rank.0 == FOR_DARK && best.is_some() {
            break;
        }
        let bytes = if address
            .get(..5)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
        {
            data_url::DataUrl::process(&address)
                .ok()
                .and_then(|url| Some(url.decode_to_vec().ok()?.0))
        } else {
            let result = http.get(&address, None).await;
            complete &= is_final(&result);
            result
                .ok()
                .filter(|response| response.status.is_success())
                .map(|response| response.body)
        };
        tried.push(address);
        let Some(bytes) = bytes else { continue };
        let Ok(Some(icon)) = spawn_blocking(move || image::check(&bytes)).await else {
            continue;
        };
        if icon.size >= SHARP {
            return Found {
                icon: Some(icon),
                is_final: true,
            };
        }
        if best.as_ref().is_none_or(|best| icon.size > best.size) {
            best = Some(icon);
        }
    }
    Found {
        icon: best,
        is_final: complete,
    }
}

/// The pages that may declare the icon: the feed's site, then the front page.
fn pages(site: &Site) -> Vec<Url> {
    let parse = |url: &str| {
        FeedConfig::parse_url(url)
            .ok()
            .filter(|_| url.contains("://"))
    };
    let feed = parse(&site.url);
    let home = site.site_url.as_deref().and_then(parse).or_else(|| {
        // Scraped feeds and most plugins are subscribed by the page's address.
        feed.clone().filter(|_| site.source != "feed")
    });
    let front = home.as_ref().or(feed.as_ref()).and_then(|url| {
        let url = url.join("/").ok()?;
        (Some(&url) != home.as_ref()).then_some(url)
    });
    home.into_iter().chain(front).collect()
}

impl Storage {
    /// Reserve a feed whose icon is due. This also postpones its next check, so
    /// that other processes skip it, and a crash doesn't repeat right away.
    async fn claim_icon(&self, now: i64) -> Result<Option<Site>, StorageError> {
        const DUE: &str = "SELECT f.id FROM feeds f LEFT JOIN feed_icons i ON i.feed_id=f.id
            WHERE f.last_success_at IS NOT NULL AND coalesce(i.next_check_at,0)<=?
            ORDER BY coalesce(i.next_check_at,0),f.id LIMIT 1";
        // Only take the writer if there is something to do.
        let due = self
            .read(move |db| db.query_row(DUE, [now], |r| r.get::<_, i64>(0)).optional())
            .await?;
        let Some(id) = due else { return Ok(None) };
        self.write(move |db| {
            let tx = db.transaction()?;
            let claimed = tx.execute(
                "INSERT INTO feed_icons(feed_id,checked_at,next_check_at)
                 SELECT id,?2,?3 FROM feeds WHERE id=?1
                 ON CONFLICT(feed_id) DO UPDATE SET
                    checked_at=excluded.checked_at,next_check_at=excluded.next_check_at
                 WHERE next_check_at<=?2",
                params![id, now, now + DAY],
            )?;
            if claimed == 0 {
                return Ok(None);
            }
            let site = tx.query_row(
                "SELECT source,url,site_url,icon_url FROM feeds WHERE id=?",
                [id],
                |r| {
                    Ok(Site {
                        feed_id: id,
                        source: r.get(0)?,
                        url: r.get(1)?,
                        site_url: r.get(2)?,
                        icon_url: r.get(3)?,
                    })
                },
            )?;
            tx.commit()?;
            Ok(Some(site))
        })
        .await
    }

    async fn store_icon(&self, site: Site, found: Found, now: i64) -> Result<(), StorageError> {
        self.write(move |db| {
            let tx = db.transaction()?;
            // The feed may be gone or point to another site by now. The claim
            // already scheduled another check.
            let current: Option<Option<String>> = tx
                .query_row(
                    "SELECT i.hash FROM feed_icons i JOIN feeds f ON f.id=i.feed_id
                     WHERE f.id=? AND f.url=? AND f.site_url IS ? AND f.icon_url IS ?",
                    params![site.feed_id, site.url, site.site_url, site.icon_url],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(current) = current else {
                return Ok(());
            };
            let hash = if found.is_final || current.is_none() {
                match found.icon {
                    Some(icon) => {
                        let hash = crate::feeds::digest_hex(&icon.data);
                        tx.execute(
                            "INSERT OR IGNORE INTO icons(hash,mime,data) VALUES(?,?,?)",
                            params![hash, icon.mime, icon.data],
                        )?;
                        Some(hash)
                    }
                    None => None,
                }
            } else {
                current
            };
            let wait = if found.is_final { CHECK_AGAIN } else { RETRY };
            // Triggers remove the previous icon and tell the reader.
            tx.execute(
                "UPDATE feed_icons SET hash=?,next_check_at=? WHERE feed_id=?",
                params![hash, now + wait, site.feed_id],
            )?;
            tx.commit()
        })
        .await
    }

    /// The type and content of an icon.
    pub(crate) async fn icon(&self, hash: String) -> Result<(String, Vec<u8>), StorageError> {
        self.read(move |db| {
            db.query_row("SELECT mime,data FROM icons WHERE hash=?", [hash], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
        })
        .await
    }
}
