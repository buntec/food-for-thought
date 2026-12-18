use super::{FeedConfig, FeedSource, FetchError, FetchResult, Source, TemporaryError};
use crate::http::HttpClient;
use reqwest::Url;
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

fn links(page: &Url, body: &[u8]) -> Vec<Url> {
    let html = Html::parse_document(&String::from_utf8_lossy(body));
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
        let typed = matches!(
            mime.as_str(),
            "application/rss+xml"
                | "application/atom+xml"
                | "application/feed+json"
                | "application/rdf+xml"
                | "application/xml"
                | "text/xml"
                | "application/json"
        );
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

async fn verified(
    source: &FeedSource,
    urls: &[Url],
) -> Result<Vec<(FeedConfig, FetchResult)>, FetchError> {
    let mut valid = Vec::new();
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
            if let Ok(result) = result {
                results.push((index, config, result));
            }
        }
        results.sort_by_key(|r| r.0);
        for (_, config, result) in results {
            let target = result.permanent_url.as_ref().unwrap_or(&config.url);
            if !valid.iter().any(|(c, r): &(FeedConfig, FetchResult)| {
                r.permanent_url.as_ref().unwrap_or(&c.url) == target
            }) {
                valid.push((config, result));
            }
        }
    }
    Ok(valid)
}

/// Try a feed first, then advertised links in document order, then conventional paths.
pub async fn discover(
    http: HttpClient,
    config: FeedConfig,
) -> Result<Vec<(FeedConfig, FetchResult)>, FetchError> {
    let source = FeedSource::new(http.clone());
    match source.fetch(&config, &Default::default()).await {
        Ok(result) => return Ok(vec![(config, result)]),
        Err(FetchError::NotFeed) => (),
        Err(e) => return Err(e),
    }
    let page = http
        .get(&config.url, None)
        .await
        .map_err(TemporaryError::from)?;
    if !page.status.is_success() {
        return Err(TemporaryError::Status(page.status).into());
    }
    let advertised = links(&page.url, &page.body);
    let found = verified(&source, &advertised).await?;
    if !found.is_empty() {
        return Ok(found);
    }
    let guesses: Vec<_> = PATHS
        .iter()
        .filter_map(|path| page.url.join(path).ok())
        .filter(|url| url != &page.url && !advertised.contains(url))
        .collect();
    verified(&source, &guesses).await
}
