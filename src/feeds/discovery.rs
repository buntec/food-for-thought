use super::builtin::Document;
use super::{Feed, FeedConfig, FeedSource, FetchError, FetchResult, TemporaryError};
use crate::{
    http::{HttpClient, HttpError, MAX_URL},
    scrape,
    storage::{Storage, StorageError},
};
use quick_xml::{Reader, events::Event};
use reqwest::{StatusCode, Url};
use rusqlite::OptionalExtension;
use scraper::Selector;
use std::{
    ops::ControlFlow::{self, Break, Continue},
    time::{Duration, Instant},
};
use tokio::task::{JoinSet, spawn_blocking};

const PATHS: &[&str] = &[
    "/feed",
    "/rss",
    "/rss.xml",
    "/atom.xml",
    "/feed.xml",
    "/index.xml",
    "/feed.json",
    "/feed/",
    "/atom",
    "/rss2.xml",
];

fn links(page: &Url, body: &str) -> Vec<Url> {
    let deadline = Instant::now() + Duration::from_secs(5);
    // What was read before reaching a limit is enough, as feeds are declared early.
    let (html, _) = scrape::Document::parse_partial(body, page.clone(), deadline);
    let mut urls = Vec::new();
    // Each relative link repeats the base.
    if html.base().as_str().len() > MAX_URL {
        return urls;
    }
    for el in html.select(&Selector::parse("link[href],a[href]").unwrap()) {
        if Instant::now() >= deadline {
            break;
        }
        let Ok(mut url) = html.base().join(el.attr("href").unwrap()) else {
            continue;
        };
        url.set_fragment(None);
        let mime = el
            .attr("type")
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap()
            .trim()
            .to_ascii_lowercase();
        let path = url.path().trim_end_matches('/').to_ascii_lowercase();
        // Generic JSON and XML links also advertise unrelated services such as
        // the WordPress REST API. Only treat alternate representations as feeds.
        let alternate = el.attr("rel").is_none_or(|rel| {
            rel.split_ascii_whitespace()
                .any(|token| token.eq_ignore_ascii_case("alternate"))
        });
        let typed = matches!(
            mime.as_str(),
            "application/rss+xml"
                | "application/atom+xml"
                | "application/feed+json"
                | "application/rdf+xml"
        ) || (alternate
            && matches!(
                mime.as_str(),
                "application/xml" | "text/xml" | "application/json"
            ));
        let hinted = PATHS.iter().any(|suffix| path.ends_with(suffix))
            || path.ends_with(".rss")
            || path.ends_with(".atom")
            || (el.value().name() == "a"
                && matches!(
                    el.text()
                        .collect::<String>()
                        .trim()
                        .to_ascii_lowercase()
                        .as_str(),
                    "rss" | "atom" | "json feed" | "rss feed"
                ));
        if (typed || hinted)
            && url != *page
            && !urls.contains(&url)
            && url.username().is_empty()
            && url.password().is_none()
            && matches!(url.scheme(), "http" | "https")
            // It would fail later, in the place of one that works.
            && url.as_str().len() <= MAX_URL
        {
            urls.push(url);
            if urls.len() == 16 {
                break;
            }
        }
    }
    urls
}

#[derive(Debug, thiserror::Error)]
pub enum DiscoveryError {
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Fetch(#[from] FetchError),
}

pub enum Discovery {
    Existing { id: i64, permanent: bool },
    Fetched(Box<FetchResult>),
}

pub struct Candidate {
    pub config: FeedConfig,
    pub result: Result<Discovery, FetchError>,
}

impl Candidate {
    fn duplicates(&self, other: &Self, guessed: bool) -> bool {
        let (a, b) = match (&self.result, &other.result) {
            (Ok(Discovery::Existing { id: a, .. }), Ok(Discovery::Existing { id: b, .. })) => {
                return a == b;
            }
            (Ok(Discovery::Fetched(a)), Ok(Discovery::Fetched(b))) => (a, b),
            _ => return false,
        };
        a.permanent_url.as_ref().unwrap_or(&self.config.url)
            == b.permanent_url.as_ref().unwrap_or(&other.config.url)
            || (guessed && a.details == b.details && a.entries == b.entries)
    }
}

// A redirect can lead to an existing subscription even when the link is new.
async fn probe(
    db: &Storage,
    http: &HttpClient,
    url: &str,
    guessed: bool,
    replacing: Option<&(i64, String)>,
) -> Result<ControlFlow<Discovery, crate::http::Response>, DiscoveryError> {
    let response = http
        .get_until(url, None, |target, permanent| {
            let config = FeedConfig::builtin(target.to_string());
            // IDs are positive.
            let ignored = replacing
                .filter(|(_, current)| *current != config.url)
                .map_or(0, |(id, _)| *id);
            async move {
                db.subscription_id(config)
                    .await
                    .map(|id| {
                        id.filter(|&id| id != ignored)
                            .map(|id| Discovery::Existing { id, permanent })
                    })
                    .transpose()
            }
        })
        .await
        .map_err(|e| FetchError::from(TemporaryError::from(e)))?;
    match response {
        Break(existing) => Ok(Break(existing?)),
        Continue(response) => match FeedSource::document(response, None, guessed).await? {
            Document::Feed(feed) => Ok(Break(Discovery::Fetched(Box::new(feed)))),
            Document::Other(page) => Ok(Continue(page)),
        },
    }
}

async fn verified(
    db: &Storage,
    http: &HttpClient,
    urls: &[Url],
    guessed: bool,
    replacing: Option<&(i64, String)>,
) -> Result<Vec<Candidate>, DiscoveryError> {
    let mut candidates = Vec::new();
    for chunk in urls.chunks(4) {
        let mut jobs = JoinSet::new();
        let mut results = Vec::new();
        for (index, url) in chunk.iter().enumerate() {
            let config = FeedConfig::builtin(url.to_string());
            let db = db.clone();
            let http = http.clone();
            let replacing = replacing.cloned();
            jobs.spawn(async move {
                let result = probe(&db, &http, &config.url, guessed, replacing.as_ref()).await;
                (index, config, result)
            });
        }
        while let Some(job) = jobs.join_next().await {
            let (index, config, result) = job
                .map_err(TemporaryError::from)
                .map_err(FetchError::from)?;
            let result = match result {
                Ok(Break(found)) => Ok(found),
                Ok(Continue(_)) => continue,
                Err(DiscoveryError::Fetch(error)) => Err(error),
                Err(error) => return Err(error),
            };
            match &result {
                Err(
                    FetchError::NotFeed
                    | FetchError::Gone(_)
                    | FetchError::Temporary(
                        TemporaryError::Status(StatusCode::NOT_FOUND)
                        // Often left over from building the site, or else malicious.
                        // Offering it would let one click lead fft there.
                        | TemporaryError::Transport(HttpError::LocalHost(_)),
                    ),
                ) => continue,
                Err(_) if guessed => continue,
                _ => results.push((index, Candidate { config, result })),
            }
        }
        results.sort_by_key(|r| r.0);
        for (_, candidate) in results {
            if !candidates
                .iter()
                .any(|other| candidate.duplicates(other, guessed))
            {
                candidates.push(candidate);
            }
        }
    }
    if guessed {
        let mut known = std::collections::HashSet::new();
        for candidate in &candidates {
            if let Ok(Discovery::Existing { id, .. }) = &candidate.result {
                let id = *id;
                let digest = db.read(move |db| {
                    db.query_row(
                        "SELECT json_extract(source_state, '$.discovery_digest') FROM feeds WHERE id=?",
                        [id], |row| row.get::<_, Option<String>>(0),
                    ).optional()
                }).await?;
                if let Some(Some(digest)) = digest {
                    known.insert(digest);
                }
            }
        }
        candidates.retain(|candidate| match &candidate.result {
            Ok(Discovery::Fetched(feed)) => feed.state.source_state["discovery_digest"]
                .as_str()
                .is_none_or(|digest| !known.contains(digest)),
            _ => true,
        });
    }
    Ok(candidates)
}

// A broken feed is not a site. Never silently substitute a different subscription.
fn feed_document(body: &str) -> bool {
    // JSON Feed uses a top-level object. Even truncated JSON can contain HTML links.
    if body.trim_start().starts_with(['{', '[']) {
        return true;
    }
    let mut reader = Reader::from_str(body);
    loop {
        match reader.read_event() {
            Ok(Event::Start(tag) | Event::Empty(tag)) => {
                return matches!(tag.local_name().as_ref(), b"rss" | b"feed" | b"RDF");
            }
            Ok(Event::Eof) | Err(_) => return false,
            _ => (),
        }
    }
}

/// Try a feed first, then advertised links in document order, then conventional paths.
pub async fn discover(
    db: &Storage,
    http: HttpClient,
    config: FeedConfig,
) -> Result<Vec<Candidate>, DiscoveryError> {
    search(db, http, config, None).await
}

/// Look for a new address for a subscription. Its former URLs count as new and are
/// fetched. Its current URL is reported as `Existing` without a request, so that the
/// caller can leave fetching it to the scheduler, with its lock and deadlines.
pub(super) async fn discover_replacement(
    db: &Storage,
    http: HttpClient,
    config: FeedConfig,
    feed: &Feed,
) -> Result<Vec<Candidate>, DiscoveryError> {
    let replacing = (feed.id, feed.config.url.clone());
    search(db, http, config, Some(&replacing)).await
}

async fn search(
    db: &Storage,
    http: HttpClient,
    config: FeedConfig,
    replacing: Option<&(i64, String)>,
) -> Result<Vec<Candidate>, DiscoveryError> {
    // The page must not lead to other hosts on the local network.
    let http = http.trusting_url(&config.url);
    let page = match probe(db, &http, &config.url, false, replacing).await? {
        Break(found) => {
            return Ok(vec![Candidate {
                config,
                result: Ok(found),
            }]);
        }
        Continue(page) => page,
    };
    let url = page.url.clone();
    let advertised = spawn_blocking(move || {
        let body = super::builtin::decode(&page);
        (!feed_document(&body)).then(|| links(&page.url, &body))
    })
    .await
    .map_err(TemporaryError::from)
    .map_err(FetchError::from)?
    .ok_or(FetchError::NotFeed)?;
    let found = verified(db, &http, &advertised, false, replacing).await?;
    if !found.is_empty() {
        return Ok(found);
    }
    let mut directory = url.clone();
    if !directory.path().ends_with('/') {
        let last = directory.path().rsplit('/').next().unwrap();
        if last.contains('.') {
            directory = directory.join(".").expect("HTTP URL");
        } else {
            directory.path_segments_mut().expect("HTTP URL").push("");
        }
    }
    let root = url.join("/").expect("HTTP URL");
    for base in [&directory, &root] {
        let guesses: Vec<_> = PATHS
            .iter()
            .filter_map(|path| base.join(&path[1..]).ok())
            .filter(|guess| *guess != url && !advertised.contains(guess))
            .collect();
        let found = verified(db, &http, &guesses, true, replacing).await?;
        if !found.is_empty() || base.path() == "/" {
            return Ok(found);
        }
    }
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_base_addresses_cannot_multiply() {
        let page = Url::parse("https://example.org/blog/").unwrap();
        let link = "<link rel=alternate type='application/rss+xml' href='feed.xml'>";
        let with_base = |path: &str| format!("<base href='/{path}/'>{link}");
        let found = links(&page, &with_base("news"));
        assert_eq!(found[0].as_str(), "https://example.org/news/feed.xml");
        assert!(links(&page, &with_base(&"a".repeat(MAX_URL))).is_empty());
        // Links that are too long by themselves don't take the place of others.
        let long = format!("<a href='/{}.rss'>RSS</a>", "a".repeat(MAX_URL));
        let found = links(&page, &(long.repeat(20) + link));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].as_str(), "https://example.org/blog/feed.xml");
    }
}
