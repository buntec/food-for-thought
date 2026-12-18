use super::{Entry, FeedConfig, FeedDetails, FetchFuture, FetchResult, FetchState, Source};
use crate::http::{HttpClient, HttpError, Response};
use encoding_rs::Encoding;
use feed_rs::{
    model::{FeedType, Link, Text},
    parser,
};
use quick_xml::{Reader, events::Event};
use reqwest::{StatusCode, Url, header::*};
use std::{
    borrow::Cow,
    time::{Duration, SystemTime},
};

#[derive(Clone)]
pub struct FeedSource {
    http: HttpClient,
}

#[derive(Debug, thiserror::Error)]
pub enum TemporaryError {
    #[error(transparent)]
    Transport(#[from] HttpError),
    #[error("temporary HTTP failure: {0}")]
    Status(StatusCode),
    #[error("feed parser failed: {0}")]
    Parser(#[from] tokio::task::JoinError),
}

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error(transparent)]
    Temporary(#[from] TemporaryError),
    #[error("rate limited: {status}")]
    RateLimited {
        status: StatusCode,
        retry_after: Option<Duration>,
    },
    #[error("feed gone: {0}")]
    Gone(StatusCode),
    #[error("response is not a valid feed")]
    NotFeed,
}

impl Source for FeedSource {
    type Error = FetchError;
    fn fetch<'a>(
        &'a self,
        config: &'a FeedConfig,
        state: &'a FetchState,
    ) -> FetchFuture<'a, Self::Error> {
        Box::pin(self.load(&config.url, state))
    }
}

impl FeedSource {
    pub fn new(http: HttpClient) -> Self {
        Self { http }
    }

    async fn load(&self, url: &str, old: &FetchState) -> Result<FetchResult, FetchError> {
        let mut target = Url::parse(old.source_state["validator_url"].as_str().unwrap_or(url))
            .map_err(|_| TemporaryError::Transport(HttpError::InvalidUrl))?;
        target.set_fragment(None);
        let mut headers = HeaderMap::new();
        for (name, value) in [
            (IF_NONE_MATCH, &old.etag),
            (IF_MODIFIED_SINCE, &old.last_modified),
        ] {
            if let Some(value) = value.as_ref().and_then(|v| HeaderValue::from_str(v).ok()) {
                headers.insert(name, value);
            }
        }
        let conditional = !headers.is_empty();
        let response = self
            .http
            .get(url, Some((&target, headers)))
            .await
            .map_err(TemporaryError::from)?;
        let status = response.status;
        let unchanged = status == StatusCode::NOT_MODIFIED && conditional && response.url == target;
        let header = |name| response.headers.get(name).and_then(|v| v.to_str().ok());
        match (status, header(RETRY_AFTER)) {
            (StatusCode::NOT_MODIFIED, _) if unchanged => (),
            (StatusCode::OK, _) => (),
            (StatusCode::GONE, _) => return Err(FetchError::Gone(status)),
            (StatusCode::TOO_MANY_REQUESTS, _) | (StatusCode::SERVICE_UNAVAILABLE, Some(_)) => {
                return Err(FetchError::RateLimited {
                    status,
                    retry_after: header(RETRY_AFTER).and_then(retry_after),
                });
            }
            _ => return Err(TemporaryError::Status(status).into()),
        }
        let mut state = if unchanged {
            old.clone()
        } else {
            FetchState::default()
        };
        if let Some(value) = header(ETAG) {
            state.etag = Some(value.into());
        }
        if let Some(value) = header(LAST_MODIFIED) {
            state.last_modified = Some(value.into());
        }
        if state.etag.is_some() || state.last_modified.is_some() {
            state.source_state = serde_json::json!({"validator_url":response.url.as_str()});
        }
        let mut result = FetchResult {
            state,
            permanent_url: response.permanent_url.clone().map(Into::into),
            ..Default::default()
        };
        if !unchanged {
            let (details, entries) = tokio::task::spawn_blocking(move || parse(response))
                .await
                .map_err(TemporaryError::from)??;
            result.details = Some(details);
            result.entries = entries;
        }
        Ok(result)
    }
}

fn retry_after(value: &str) -> Option<Duration> {
    if let Ok(seconds) = value.parse() {
        return Some(Duration::from_secs(seconds));
    }
    Some(
        httpdate::parse_http_date(value)
            .ok()?
            .duration_since(SystemTime::now())
            .unwrap_or_default(),
    )
}

// Keep XML declarations intact for feed-rs. Fall back to HTTP charset for
// undeclared legacy encodings. UTF-16 must be transcoded before sniffing.
fn decode(response: &Response) -> Cow<'_, [u8]> {
    let bytes = response.body.as_slice();
    let encoding = if let Some((encoding, _)) = Encoding::for_bom(bytes) {
        encoding
    } else {
        let prefix = &bytes[..bytes.len().min(512)];
        if prefix.starts_with(b"<?xml")
            && prefix
                .split(|b| *b == b'>')
                .next()
                .unwrap()
                .windows(8)
                .any(|s| s == b"encoding")
        {
            return Cow::Borrowed(bytes);
        }
        response
            .headers
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()?.parse::<mime::Mime>().ok())
            .and_then(|mime| {
                Encoding::for_label(mime.get_param(mime::CHARSET)?.as_str().as_bytes())
            })
            .unwrap_or(encoding_rs::UTF_8)
    };
    let (text, _, _) = encoding.decode(bytes);
    match text {
        Cow::Borrowed(s) => Cow::Borrowed(s.as_bytes()),
        Cow::Owned(s) => {
            let mut bytes = s.into_bytes();
            if bytes.starts_with(b"<?xml ")
                && let Some(end) = bytes.windows(2).position(|s| s == b"?>")
            {
                bytes.drain(..end + 2);
            }
            Cow::Owned(bytes)
        }
    }
}

// feed-rs can accept EOF inside an item. Don't commit validators for a partial feed.
fn check_xml(bytes: &[u8]) -> Result<(), FetchError> {
    let mut reader = Reader::from_reader(bytes);
    let mut depth = 0usize;
    let mut roots = 0;
    loop {
        match reader.read_event().map_err(|_| FetchError::NotFeed)? {
            Event::Start(_) => {
                if depth == 0 {
                    roots += 1;
                }
                depth += 1;
                if depth > 256 {
                    return Err(FetchError::NotFeed);
                }
            }
            Event::Empty(_) if depth == 0 => roots += 1,
            Event::End(_) => depth = depth.checked_sub(1).ok_or(FetchError::NotFeed)?,
            Event::Eof if depth == 0 && roots == 1 => return Ok(()),
            Event::Eof => return Err(FetchError::NotFeed),
            _ => (),
        }
    }
}

fn parse(response: Response) -> Result<(FeedDetails, Vec<Entry>), FetchError> {
    let bytes = decode(&response);
    let bytes = bytes.trim_ascii_start();
    match bytes.first() {
        Some(b'<') => check_xml(bytes)?,
        Some(b'{') => (),
        _ => return Err(FetchError::NotFeed),
    }
    let base = &response.url;
    let feed = parser::Builder::new()
        .base_uri(Some(base.as_str()))
        .id_generator(|_, _, _| String::new())
        .sanitize_content(false)
        .build()
        .parse(bytes)
        .map_err(|_| FetchError::NotFeed)?;
    let json = feed.feed_type == FeedType::JSON;
    // feed-rs puts feed_url and home_page_url into indistinguishable links.
    let site_url = if json {
        #[derive(serde::Deserialize)]
        struct Home {
            home_page_url: Option<String>,
        }
        serde_json::from_slice::<Home>(bytes)
            .ok()
            .and_then(|home| resolve(base, home.home_page_url.as_deref()?))
    } else {
        link(base, &feed.links, false)
    };
    let details = FeedDetails {
        title: title(feed.title),
        site_url,
    };
    let entries = feed
        .entries
        .into_iter()
        .map(|entry| {
            let authors = if entry.authors.is_empty() {
                &feed.authors
            } else {
                &entry.authors
            };
            Entry {
                source_id: nonempty(&entry.id),
                url: link(base, &entry.links, json),
                title: title(entry.title),
                author: nonempty(
                    &authors
                        .iter()
                        .map(|a| a.name.trim())
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(", "),
                ),
                published_at: entry.published.map(|d| d.timestamp()),
                updated_at: entry.updated.map(|d| d.timestamp()),
                content: entry
                    .content
                    .and_then(|c| c.body)
                    .or_else(|| entry.summary.map(|s| s.content)),
            }
        })
        .collect();
    Ok((details, entries))
}

fn resolve(base: &Url, href: &str) -> Option<String> {
    let href = href.trim();
    if href.is_empty() {
        return None;
    }
    let url = base.join(href).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.into())
}

fn link(base: &Url, links: &[Link], json: bool) -> Option<String> {
    links
        .iter()
        .filter(|l| matches!(l.rel.as_deref(), None | Some("alternate")))
        .filter(|l| !json || l.media_type.is_none())
        .find_map(|l| resolve(base, &l.href))
}

fn nonempty(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

fn title(text: Option<Text>) -> Option<String> {
    let raw = text?.content;
    if !raw.contains(['<', '&']) {
        return nonempty(&raw);
    }
    let fragment = scraper::Html::parse_fragment(&raw);
    nonempty(&fragment.root_element().text().collect::<String>())
}
