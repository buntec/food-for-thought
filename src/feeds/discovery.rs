use super::builtin::Document;
use super::{FeedConfig, FeedSource, FetchError, FetchResult, Source, TemporaryError};
use crate::http::HttpClient;
use quick_xml::{Reader, events::Event};
use reqwest::{StatusCode, Url};
use scraper::{Html, Selector};
use tokio::task::JoinSet;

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
    let html = Html::parse_document(body);
    let base = html
        .select(&Selector::parse("base[href]").unwrap())
        .next()
        .and_then(|el| page.join(el.attr("href")?).ok())
        .unwrap_or_else(|| page.clone());
    let mut urls = Vec::new();
    for el in html.select(&Selector::parse("link[href],a[href]").unwrap()) {
        let Ok(mut url) = base.join(el.attr("href").unwrap()) else {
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
        {
            urls.push(url);
            if urls.len() == 16 {
                break;
            }
        }
    }
    urls
}

pub struct Candidate {
    pub config: FeedConfig,
    pub result: Result<FetchResult, FetchError>,
}

impl Candidate {
    fn duplicates(&self, other: &Self, guessed: bool) -> bool {
        let (Ok(a), Ok(b)) = (&self.result, &other.result) else {
            return false;
        };
        a.permanent_url.as_ref().unwrap_or(&self.config.url)
            == b.permanent_url.as_ref().unwrap_or(&other.config.url)
            || (guessed && a.details == b.details && a.entries == b.entries)
    }
}

async fn verified(
    source: &FeedSource,
    urls: &[Url],
    guessed: bool,
) -> Result<Vec<Candidate>, FetchError> {
    let mut candidates = Vec::new();
    for chunk in urls.chunks(4) {
        let mut jobs = JoinSet::new();
        for (index, url) in chunk.iter().enumerate() {
            let source = source.clone();
            let config = FeedConfig::builtin(url.to_string());
            jobs.spawn(async move {
                let result = source.fetch(&config, &Default::default()).await;
                (index, config, result)
            });
        }
        let mut results = Vec::new();
        while let Some(job) = jobs.join_next().await {
            let (index, config, result) = job.map_err(TemporaryError::from)?;
            match &result {
                Err(
                    FetchError::NotFeed
                    | FetchError::Gone(_)
                    | FetchError::Temporary(TemporaryError::Status(StatusCode::NOT_FOUND)),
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
pub async fn discover(http: HttpClient, config: FeedConfig) -> Result<Vec<Candidate>, FetchError> {
    let source = FeedSource::new(http);
    let page = match source.load(&config.url, &Default::default()).await? {
        Document::Feed(result) => {
            return Ok(vec![Candidate {
                config,
                result: Ok(result),
            }]);
        }
        Document::Other(page) => page,
    };
    let body = super::builtin::decode(&page);
    if feed_document(&body) {
        return Err(FetchError::NotFeed);
    }
    let advertised = links(&page.url, &body);
    let found = verified(&source, &advertised, false).await?;
    if !found.is_empty() {
        return Ok(found);
    }
    let mut directory = page.url.clone();
    if !directory.path().ends_with('/') {
        let last = directory.path().rsplit('/').next().unwrap();
        if last.contains('.') {
            directory = directory.join(".").expect("HTTP URL");
        } else {
            directory.path_segments_mut().expect("HTTP URL").push("");
        }
    }
    let root = page.url.join("/").expect("HTTP URL");
    for base in [&directory, &root] {
        let guesses: Vec<_> = PATHS
            .iter()
            .filter_map(|path| base.join(&path[1..]).ok())
            .filter(|url| url != &page.url && !advertised.contains(url))
            .collect();
        let found = verified(&source, &guesses, true).await?;
        if !found.is_empty() || base.path() == "/" {
            return Ok(found);
        }
    }
    Ok(Vec::new())
}
