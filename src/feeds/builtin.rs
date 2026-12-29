use super::{
    Entry, FeedConfig, FeedDetails, FetchFuture, FetchResult, FetchState, MAX_ENTRIES, Source,
};
use crate::{
    fragment::fragment,
    http::{HttpClient, HttpError, MAX_URL, RateLimit, Response},
};
use encoding_rs::Encoding;
use feed_rs::{
    model::{FeedType, Link, Person, Text},
    parser,
};
use quick_xml::{
    Reader,
    events::{BytesStart, Event},
};
use reqwest::{StatusCode, Url, header::*};
use serde_json::value::RawValue;
use std::{borrow::Cow, collections::BTreeMap, time::Duration};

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
    #[error(transparent)]
    Selector(#[from] super::SelectorError),
    #[error("feed parser failed: {0}")]
    Parser(#[from] tokio::task::JoinError),
}

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error(transparent)]
    Plugin(#[from] crate::plugins::PluginError),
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

impl FetchError {
    pub(crate) fn http_status(status: StatusCode, limit: Option<RateLimit>) -> Self {
        if status == StatusCode::GONE {
            Self::Gone(status)
        } else if let Some(limit) = limit {
            Self::RateLimited {
                status,
                retry_after: limit.retry_after,
            }
        } else {
            Self::Temporary(TemporaryError::Status(status))
        }
    }
}

/// Keep the original response available to site discovery when parsing fails.
pub(super) enum Document {
    Feed(FetchResult),
    Other(Response),
}

impl Source for FeedSource {
    type Error = FetchError;
    fn fetch<'a>(
        &'a self,
        config: &'a FeedConfig,
        state: &'a FetchState,
    ) -> FetchFuture<'a, Self::Error> {
        Box::pin(async move {
            if config.source == "css" {
                return self
                    .fetch_css(config, state)
                    .await
                    .map(|(result, _)| result);
            }
            match self.load(&config.url, state).await? {
                Document::Feed(result) => Ok(result),
                Document::Other(_) => Err(FetchError::NotFeed),
            }
        })
    }
}

impl FeedSource {
    pub fn new(http: HttpClient) -> Self {
        Self { http }
    }

    pub(super) async fn load(&self, url: &str, old: &FetchState) -> Result<Document, FetchError> {
        let (response, unchanged) = self.request(url, old).await?;
        let fingerprint = old.source_state["discovery_digest"].is_string();
        Self::document(response, unchanged.then_some(old), fingerprint).await
    }
    pub(super) async fn request(
        &self,
        url: &str,
        old: &FetchState,
    ) -> Result<(Response, bool), FetchError> {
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
            .trusting_url(url)
            .get(url, Some((&target, headers)))
            .await
            .map_err(TemporaryError::from)?;
        let unchanged =
            response.status == StatusCode::NOT_MODIFIED && conditional && response.url == target;
        Ok((response, unchanged))
    }

    pub(super) fn metadata(
        response: &Response,
        previous: Option<&FetchState>,
        fingerprint: bool,
    ) -> Result<FetchResult, FetchError> {
        let status = response.status;
        let unchanged = previous.is_some();
        let header = |name| response.headers.get(name).and_then(|v| v.to_str().ok());
        match status {
            StatusCode::NOT_MODIFIED if unchanged => (),
            StatusCode::OK => (),
            _ => return Err(FetchError::http_status(status, response.rate_limit())),
        }
        let mut state = previous.cloned().unwrap_or_default();
        if let Some(value) = header(ETAG) {
            state.etag = Some(value.into());
        }
        if let Some(value) = header(LAST_MODIFIED) {
            state.last_modified = Some(value.into());
        }
        if state.etag.is_some() || state.last_modified.is_some() {
            let mut metadata = serde_json::json!({"validator_url":response.url.as_str()});
            if unchanged && fingerprint {
                metadata["discovery_digest"] = state.source_state["discovery_digest"].take();
            }
            state.source_state = metadata;
        }
        let result = FetchResult {
            state,
            permanent_url: response.permanent_url.clone().map(Into::into),
            ..Default::default()
        };
        Ok(result)
    }
    pub(super) async fn document(
        response: Response,
        previous: Option<&FetchState>,
        fingerprint: bool,
    ) -> Result<Document, FetchError> {
        let mut result = Self::metadata(&response, previous, fingerprint)?;
        let unchanged = previous.is_some();
        if unchanged {
            return Ok(Document::Feed(result));
        }
        tokio::task::spawn_blocking(move || match parse(&response) {
            Ok((details, entries, truncated)) => {
                // A guessed subscription may have equivalent paths. Compare the
                // latest document without probing it again or reading old entries.
                if fingerprint {
                    let data = serde_json::to_vec(&(&details, &entries))
                        .expect("feed details and entries serialize to JSON");
                    result.state.source_state["discovery_digest"] =
                        super::identity::digest_hex(data).into();
                }
                result.details = Some(details);
                result.entries = entries;
                result.truncated = truncated;
                Ok(Document::Feed(result))
            }
            Err(FetchError::NotFeed) => Ok(Document::Other(response)),
            Err(error) => Err(error),
        })
        .await
        .map_err(TemporaryError::from)?
    }
}

// Decode once. In particular, a stale XML declaration must not override a BOM
// or cause feed-rs to decode the resulting UTF-8 a second time.
pub(super) fn decode(response: &Response) -> Cow<'_, str> {
    decode_bytes(response.body.trim_ascii_start(), || response.charset())
}

pub(super) fn decode_bytes(
    bytes: &[u8],
    fallback: impl FnOnce() -> Option<&'static Encoding>,
) -> Cow<'_, str> {
    let encoding = Encoding::for_bom(bytes.trim_ascii_start())
        .map(|(encoding, _)| encoding)
        .or_else(|| match bytes {
            [b'<', 0, b'?', 0, ..] => Some(encoding_rs::UTF_16LE),
            [0, b'<', 0, b'?', ..] => Some(encoding_rs::UTF_16BE),
            _ => declared_encoding(bytes.trim_ascii_start()),
        })
        .or_else(fallback)
        .unwrap_or(encoding_rs::UTF_8);
    encoding.decode(bytes).0
}

fn declared_encoding(bytes: &[u8]) -> Option<&'static Encoding> {
    if !bytes.starts_with(b"<?xml") {
        return None;
    }
    let Event::Decl(decl) = Reader::from_reader(bytes).read_event().ok()? else {
        return None;
    };
    let encoding = Encoding::for_label(&decl.encoding()?.ok()?)?;
    // An ASCII-readable declaration cannot itself be UTF-16.
    if encoding == encoding_rs::UTF_16LE || encoding == encoding_rs::UTF_16BE {
        Some(encoding_rs::UTF_8)
    } else {
        Some(encoding)
    }
}

fn without_declaration(text: &str) -> &str {
    let text = text.trim_start();
    if text
        .strip_prefix("<?xml")
        .is_some_and(|s| s.starts_with(char::is_whitespace))
        && let Some((_, rest)) = text.split_once("?>")
    {
        return rest.trim_start();
    }
    text
}

/// How much memory copies of base addresses may take while parsing one feed.
const BASE_LIMIT: usize = 128 * 1024 * 1024;
/// Titles are for display, and some feeds repeat whole posts in them.
const MAX_TITLE: usize = 16 * 1024;
/// Every entry without an author of its own repeats that of the feed.
const MAX_AUTHOR: usize = 1024;
/// feed-rs compares each author of an item with all others.
const MAX_AUTHORS: usize = 64;
/// All links of one feed together, as relative ones repeat its address.
const LINK_LIMIT: usize = 16 * 1024 * 1024;

fn shorten(text: &str, bytes: usize) -> &str {
    &text[..text.floor_char_boundary(bytes)]
}

// feed-rs can accept EOF inside an item. Don't commit validators for a partial feed.
// It also copies the current xml:base for every element and link, so a small feed
// with a long one could take all memory. Returns the feed without the entries over
// the limit, or None if it has no more than that.
fn check_xml(text: &str, base: &Url) -> Result<Option<String>, FetchError> {
    let mut reader = Reader::from_reader(text.as_bytes());
    let mut entries = 0;
    let mut entry_depth = 1;
    let mut kept = String::new();
    // Where to continue copying, and the depth of the entry being left out.
    let mut copied_to = 0;
    let mut skipping = None;
    let mut bases = vec![base.as_str().len()];
    let mut copied = 0usize;
    let mut copy_base = |bases: &[usize], tag: &BytesStart<'_>| {
        // Like feed-rs, don't stop at a broken or repeated attribute.
        let mut attributes = tag.attributes();
        let own = attributes.with_checks(false).flatten();
        let own = own.filter(|attr| attr.key.as_ref() == b"xml:base");
        // Relative ones extend the one around them. Escaping can triple the length.
        let own: usize = own.map(|base| 3 * base.value.len()).sum();
        let length = bases.last().unwrap_or(&0) + own;
        copied += length;
        (copied <= BASE_LIMIT).then_some(length)
    };
    let mut depth = 0usize;
    let mut roots = 0;
    loop {
        let start = reader.buffer_position() as usize;
        let event = reader.read_event().map_err(|_| FetchError::NotFeed)?;
        if let Event::Start(tag) | Event::Empty(tag) = &event {
            // feed-rs goes by what follows the last colon.
            let name = tag.name().into_inner();
            let name = name.rsplit(|&byte| byte == b':').next().unwrap();
            if depth == 0 && name == b"rss" {
                // Inside the channel. Other formats have them in the root.
                entry_depth = 2;
            }
            if depth == entry_depth && matches!(name, b"item" | b"entry") {
                entries += 1;
                if entries > MAX_ENTRIES {
                    kept.push_str(&text[copied_to..start]);
                    skipping = Some(depth);
                }
            }
        }
        let is_closed = matches!(event, Event::Empty(_) | Event::End(_));
        match event {
            Event::Start(tag) => {
                bases.push(copy_base(&bases, &tag).ok_or(FetchError::NotFeed)?);
                if depth == 0 {
                    roots += 1;
                }
                depth += 1;
                if depth > 256 {
                    return Err(FetchError::NotFeed);
                }
            }
            Event::Empty(tag) => {
                copy_base(&bases, &tag).ok_or(FetchError::NotFeed)?;
                roots += usize::from(depth == 0);
            }
            Event::End(_) => {
                depth = depth.checked_sub(1).ok_or(FetchError::NotFeed)?;
                bases.pop();
            }
            Event::Text(t) if depth == 0 && !t.trim_ascii().is_empty() => {
                return Err(FetchError::NotFeed);
            }
            Event::CData(_) | Event::GeneralRef(_) if depth == 0 => {
                return Err(FetchError::NotFeed);
            }
            Event::Eof if depth == 0 && roots == 1 => {
                return Ok((entries > MAX_ENTRIES).then(|| kept + &text[copied_to..]));
            }
            Event::Eof => return Err(FetchError::NotFeed),
            _ => (),
        }
        if is_closed && skipping == Some(depth) {
            copied_to = reader.buffer_position() as usize;
            skipping = None;
        }
    }
}

fn parse(response: &Response) -> Result<(FeedDetails, Vec<Entry>, bool), FetchError> {
    let decoded = decode(response);
    let text = without_declaration(&decoded);
    let base = &response.url;
    let parser = parser::Builder::new()
        .base_uri(Some(base.as_str()))
        .id_generator(|_, _, _| String::new())
        .sanitize_content(false)
        .build();
    let truncated;
    let mut feed_author = None;
    let (feed, site_url) = match text.as_bytes().first() {
        Some(b'<') => {
            let kept = check_xml(text, base)?;
            truncated = kept.is_some();
            let feed = parser
                .parse(kept.as_deref().unwrap_or(text).as_bytes())
                .map_err(|_| FetchError::NotFeed)?;
            // feed-rs dispatches by local root name alone. An unrelated RDF
            // document or foreign <feed> can produce a completely empty model.
            if feed.entries.is_empty()
                && feed.title.is_none()
                && feed.links.is_empty()
                && feed.id.is_empty()
            {
                return Err(FetchError::NotFeed);
            }
            let site = link(base, &feed.links);
            (feed, site)
        }
        Some(b'{') => {
            let json = normalize_json(text, base)?;
            truncated = json.truncated;
            feed_author = json.author;
            let feed = parser.parse(json.bytes.as_slice());
            (feed.map_err(|_| FetchError::NotFeed)?, json.site)
        }
        _ => return Err(FetchError::NotFeed),
    };
    let format = &feed.feed_type;
    // A logo can be a wide banner, so prefer the icon. Skip embedded images.
    let mut icon_urls: Vec<_> = [&feed.icon, &feed.logo]
        .into_iter()
        .flatten()
        .filter_map(|image| resolve(base, &image.uri))
        .filter(|url| url.len() <= 2048)
        .collect();
    icon_urls.dedup();
    let details = FeedDetails {
        title: title(format, feed.title),
        site_url,
        icon_urls,
    };
    let feed_author = feed_author.or_else(|| authors(format, &feed.authors));
    let mut link_bytes = 0;
    let entries = feed
        .entries
        .into_iter()
        .map(|entry| {
            let url = link(base, &entry.links).or_else(|| {
                // feed-rs discards isPermaLink. Restrict the fallback to web URLs.
                if !matches!(format, FeedType::RSS0 | FeedType::RSS2) {
                    return None;
                }
                web_address(Url::parse(entry.id.trim()).ok()?)
            });
            link_bytes += url.as_ref().map_or(0, String::len);
            if link_bytes > LINK_LIMIT {
                return Err(FetchError::NotFeed);
            }
            let content = entry
                .content
                .and_then(|c| body(format, c.body?, c.content_type.as_str()))
                .or_else(|| {
                    entry
                        .summary
                        .and_then(|s| body(format, s.content, s.content_type.as_str()))
                });
            Ok(Entry {
                source_id: nonempty(&entry.id),
                url,
                title: title(format, entry.title),
                author: authors(format, &entry.authors).or_else(|| feed_author.clone()),
                published_at: entry.published.map(|d| d.timestamp()),
                updated_at: entry.updated.map(|d| d.timestamp()),
                content,
                fields: Default::default(),
            })
        })
        .collect::<Result<_, _>>()?;
    Ok((details, entries, truncated))
}

struct JsonFeed {
    /// For feed-rs, without what it would copy or fft doesn't use.
    bytes: Vec<u8>,
    site: Option<String>,
    author: Option<String>,
    truncated: bool,
}

/// Values stay text until needed. Parsing everything takes a hundred times the size of
/// a document that consists of tiny objects. As in most parsers, the last of repeated
/// names counts.
type Fields<'a> = BTreeMap<String, &'a RawValue>;

fn json<'a, T: serde::Deserialize<'a>>(value: &'a RawValue) -> Result<T, FetchError> {
    serde_json::from_str(value.get()).map_err(|_| FetchError::NotFeed)
}

fn raw(value: &impl serde::Serialize) -> Box<RawValue> {
    serde_json::value::to_raw_value(value).expect("JSON values and strings serialize")
}

/// The fields that fft uses. feed-rs checks their types.
fn pick(fields: &Fields, names: &[&'static str]) -> BTreeMap<&'static str, Box<RawValue>> {
    let found = names
        .iter()
        .filter_map(|&name| Some((name, (*fields.get(name)?).to_owned())));
    found.collect()
}

fn normalize_json(text: &str, base: &Url) -> Result<JsonFeed, FetchError> {
    let feed: Fields = serde_json::from_str(text).map_err(|_| FetchError::NotFeed)?;
    let string = |value: &&RawValue| json::<String>(value).ok();
    // feed-rs combines home_page_url and feed_url into unlabelled links.
    let site = feed
        .get("home_page_url")
        .and_then(string)
        .and_then(|url| resolve(base, &url));
    // feed-rs would copy all authors in full to every item without one.
    let listed = feed.get("authors").and_then(|list| json(list).ok());
    let listed: Vec<&RawValue> = listed.unwrap_or_default();
    let people = feed.get("author").copied().into_iter().chain(listed);
    let names: Vec<String> = people
        .filter_map(|person| string(json::<Fields>(person).ok()?.get("name")?))
        .collect();
    let author = join_names(names.iter().map(String::as_str));

    let mut items: Vec<&RawValue> = json(feed.get("items").ok_or(FetchError::NotFeed)?)?;
    let truncated = items.len() > MAX_ENTRIES;
    items.truncate(MAX_ENTRIES);
    let items = items
        .into_iter()
        .map(|item| {
            let fields: Fields = json(item)?;
            let mut item = pick(
                &fields,
                &[
                    "id",
                    "url",
                    "external_url",
                    "title",
                    "content_html",
                    "content_text",
                    "summary",
                    "date_published",
                    "date_modified",
                    "author",
                    "authors",
                ],
            );
            if let Some(id) = fields.get("id")
                && id.get() != "null"
                && !id.get().starts_with('"')
            {
                item.insert("id", raw(&id.get()));
            }
            // Let feed-rs prefer content_text over summary when HTML is blank.
            let html = fields.get("content_html").and_then(string);
            if html.is_some_and(|html| html.trim().is_empty()) {
                item.remove("content_html");
            }
            if let Some(authors) = fields.get("authors")
                && let Ok(mut authors) = json::<Vec<&RawValue>>(authors)
            {
                authors.truncate(MAX_AUTHORS);
                item.insert("authors", raw(&authors));
            }
            Ok(item)
        })
        .collect::<Result<Vec<_>, FetchError>>()?;
    let mut normalized = pick(&feed, &["version", "title", "icon", "favicon"]);
    normalized.insert("items", raw(&items));
    Ok(JsonFeed {
        bytes: serde_json::to_vec(&normalized).map_err(|_| FetchError::NotFeed)?,
        site,
        author,
        truncated,
    })
}

fn join_names<'a>(names: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut joined = String::new();
    let mut seen = std::collections::HashSet::new();
    for name in names.map(str::trim) {
        if name.is_empty() || !seen.insert(name) {
            continue;
        }
        if !joined.is_empty() {
            joined.push_str(", ");
        }
        joined.push_str(shorten(name, MAX_AUTHOR));
        if joined.len() >= MAX_AUTHOR {
            break;
        }
    }
    (!joined.is_empty()).then(|| shorten(&joined, MAX_AUTHOR).to_owned())
}

fn authors(format: &FeedType, people: &[Person]) -> Option<String> {
    let names =
        people.iter().map(
            |person| match (format, person.name.trim(), person.email.as_deref()) {
                (FeedType::RSS0 | FeedType::RSS2, "author", Some(raw)) => {
                    let raw = raw.trim();
                    raw.strip_suffix(')')
                        .and_then(|s| s.split_once('('))
                        .map(|(_, name)| name.trim())
                        .filter(|n| !n.is_empty())
                        .unwrap_or(raw)
                }
                (FeedType::Atom, "unknown", email) => email.unwrap_or_default().trim(),
                (_, name, _) => name,
            },
        );
    join_names(names)
}

fn body(format: &FeedType, content: String, mime: &str) -> Option<String> {
    if content.trim().is_empty() {
        return None;
    }
    if matches!(format, FeedType::JSON | FeedType::Atom)
        && mime
            .split(';')
            .next()
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("text/plain"))
    {
        return Some(
            content
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace("\r\n", "\n")
                .replace(['\r', '\n'], "<br>"),
        );
    }
    Some(content)
}

fn resolve(base: &Url, href: &str) -> Option<String> {
    let href = href.trim();
    if href.is_empty() {
        return None;
    }
    web_address(base.join(href).ok()?)
}

fn web_address(url: Url) -> Option<String> {
    (matches!(url.scheme(), "http" | "https") && url.as_str().len() <= MAX_URL).then(|| url.into())
}

fn link(base: &Url, links: &[Link]) -> Option<String> {
    let mut fallback = None;
    for link in links {
        if !matches!(link.rel.as_deref(), None | Some("alternate")) {
            continue;
        }
        let Some(url) = resolve(base, &link.href) else {
            continue;
        };
        let Some(media_type) = &link.media_type else {
            return Some(url);
        };
        if media_type
            .parse::<mime::Mime>()
            .is_ok_and(|mime| matches!(mime.essence_str(), "text/html" | "application/xhtml+xml"))
        {
            return Some(url);
        }
        // Keep a PDF or other representation when there is no web page.
        fallback.get_or_insert(url);
    }
    fallback
}

fn nonempty(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

fn title(format: &FeedType, text: Option<Text>) -> Option<String> {
    use ego_tree::iter::Edge;
    use scraper::Node;
    let text = text?;
    let raw = shorten(&text.content, MAX_TITLE);
    if *format == FeedType::JSON
        || (*format == FeedType::Atom && text.content_type.as_str() != "text/html")
    {
        return nonempty(raw);
    }
    let fragment = fragment(raw);
    let mut visible = String::new();
    let mut hidden = false;
    for edge in fragment.root_element().traverse() {
        let node = match edge {
            Edge::Open(node) | Edge::Close(node) => node,
        };
        match node.value() {
            Node::Element(element) => match element.name() {
                "script" | "style" => hidden = matches!(edge, Edge::Open(_)),
                "br" | "hr" | "div" | "p" | "li" | "ul" | "ol" | "blockquote" | "pre" | "h1"
                | "h2" | "h3" | "h4" | "h5" | "h6" | "section" | "article" | "address"
                | "aside" | "header" | "footer" | "main" | "nav" | "figure" | "figcaption"
                | "dl" | "dt" | "dd" | "table" | "tr" | "td" | "th" => visible.push(' '),
                _ => (),
            },
            Node::Text(t) if !hidden && matches!(edge, Edge::Open(_)) => visible.push_str(t),
            _ => (),
        }
    }
    nonempty(&visible.split_whitespace().collect::<Vec<_>>().join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_authors_are_not_multiplied() {
        let url = format!("https://example.org/{}", "a".repeat(1 << 20));
        let people: Vec<_> = (0..100_000)
            .map(|i| serde_json::json!({"name": format!("Writer {i}"), "url": ""}))
            .collect();
        let feed = serde_json::json!({
            "version": "https://jsonfeed.org/version/1.1",
            "title": "x",
            "author": {"name": "First", "url": url},
            "authors": people,
            "items": [
                {"id": "1", "title": "a"},
                {"id": "2", "title": "b", "authors": [{"name": "Own"}]},
                {"id": "3", "title": "c", "authors": people},
            ],
        });
        let base = Url::parse("https://example.org/").unwrap();
        let json = normalize_json(&feed.to_string(), &base).unwrap();
        // What feed-rs gets has nothing to inherit, and few authors to compare.
        let value: serde_json::Value = serde_json::from_slice(&json.bytes).unwrap();
        assert!(value.get("author").is_none() && value.get("authors").is_none());
        assert_eq!(
            value["items"][2]["authors"].as_array().unwrap().len(),
            MAX_AUTHORS
        );
        assert!(json.bytes.len() < 10_000);
        let response = Response {
            url: base,
            permanent_url: None,
            status: StatusCode::OK,
            headers: HeaderMap::new(),
            body: feed.to_string().into(),
        };
        let (_, entries, _) = parse(&response).unwrap();
        let author = |i: usize| entries[i].author.as_deref().unwrap();
        assert!(author(0).starts_with("First, Writer 0, Writer 1"));
        assert_eq!(author(0).len(), MAX_AUTHOR);
        assert_eq!(author(1), "Own");
        assert!(author(2).starts_with("Writer 0, "));
    }

    #[test]
    fn json_keeps_only_known_fields_and_the_last_of_repeated_ones() {
        let feed = r#"{"version": "https://jsonfeed.org/version/1.1", "title": "Old", "title": "New",
            "extra": [{"": 0}],
            "items": [{"id": {"a": 1}, "id": 1.50, "title": "x", "extra": [{"": 0}], "tags": 5}]}"#;
        let base = Url::parse("https://example.org/").unwrap();
        let json = normalize_json(feed, &base).unwrap();
        assert_eq!(
            String::from_utf8(json.bytes).unwrap(),
            r#"{"items":[{"id":"1.50","title":"x"}],"title":"New","version":"https://jsonfeed.org/version/1.1"}"#
        );
        for wrong in [
            "{}",
            r#"{"items":{}}"#,
            r#"{"items":[1]}"#,
            r#"{"items":[]"#,
        ] {
            assert!(normalize_json(wrong, &base).is_err(), "{wrong}");
        }
    }
}
