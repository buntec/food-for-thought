//! One article as the reader shows it: its metadata and the sanitized
//! fragment rebuilt from the stored original, shared by `GET /entries/{id}`
//! and `fft show`. [`text`] turns that fragment into plain text.
use ego_tree::iter::Edge;
use reqwest::Url;
use scraper::{ElementRef, Node, node::Element};
use serde::Serialize;
use std::collections::BTreeMap;

use crate::feeds::{FieldValue, fields};
use crate::fragment::{discard_html, discard_math, fragment, hidden, styles};
use crate::http::HttpClient;
use crate::storage::{Storage, StorageError};

mod text;
pub use text::text;

const MAX_URL_BYTES: usize = 16 * 1024;

fn unsafe_control(c: char) -> bool {
    c.is_control() && !matches!(c, '\n' | '\t')
}

/// An article with its state. The stored original stays private: only
/// [`Article::content_html`] gives out its content, sanitized.
#[derive(Serialize)]
pub struct Article {
    pub id: i64,
    pub feed_id: i64,
    /// The feed's custom title, or else the publisher's.
    pub feed_title: Option<String>,
    pub feed_url: String,
    pub title: Option<String>,
    /// Only HTTP(S) addresses without credentials.
    pub url: Option<String>,
    pub author: Option<String>,
    pub published_at: Option<i64>,
    pub updated_at: Option<i64>,
    pub fetched_at: i64,
    pub read: bool,
    pub starred: bool,
    pub tag_ids: Vec<i64>,
    #[serde(skip)]
    pub fields: BTreeMap<String, FieldValue>,
    /// Tag names in order.
    pub tags: Vec<String>,
    #[serde(skip)]
    content: Option<String>,
    #[serde(skip)]
    base: Option<Url>,
}

impl Article {
    /// The publication time, or else the update or fetch time, as in lists.
    pub fn date(&self) -> i64 {
        self.published_at
            .or(self.updated_at)
            .unwrap_or(self.fetched_at)
    }

    /// The fragment the reader shows, never the stored original. Parsing a
    /// large article takes a while: keep it off async worker threads.
    pub fn content_html(&self, http: &HttpClient) -> Option<String> {
        let html = self.content.as_deref()?;
        // Only the feed's own address was chosen by the user.
        let http = http.trusting_url(&self.feed_url);
        Some(sanitize(html, self.base.as_ref(), &|host| {
            http.refuses(host)
        }))
    }
}

impl Storage {
    /// One article, or None if there is no such entry. Reading leaves its
    /// state unchanged.
    pub async fn article(&self, id: i64) -> Result<Option<Article>, StorageError> {
        use rusqlite::OptionalExtension;
        self.read(move |db| {
            let tx = db.unchecked_transaction()?;
            tx.query_row(
                "SELECT e.id,e.feed_id,e.title,e.url,e.author,e.published_at,e.updated_at,e.fetched_at,
                        s.read_at IS NOT NULL,s.starred_at IS NOT NULL,
                        (SELECT json_group_array(DISTINCT tag_id) FROM entry_tags WHERE entry_id=e.id),
                        (SELECT json_group_array(DISTINCT t.name ORDER BY t.name)
                         FROM entry_tags et JOIN tags t ON t.id=et.tag_id WHERE et.entry_id=e.id),
                        e.content,f.site_url,f.url,coalesce(f.custom_title,f.title)
                 FROM entries e JOIN entry_state s ON s.entry_id=e.id
                 JOIN feeds f ON f.id=e.feed_id WHERE e.id=?",
                [id],
                |r| {
                    let url = r
                        .get::<_, Option<String>>(3)?
                        .and_then(|s| web_url(&s, None));
                    let site: Option<String> = r.get(13)?;
                    let feed_url: String = r.get(14)?;
                    let base = url
                        .clone()
                        .or_else(|| site.as_deref().and_then(|s| web_url(s, None)))
                        .or_else(|| web_url(&feed_url, None));
                    let list = |i| -> rusqlite::Result<String> { r.get(i) };
                    Ok(Article {
                        id: r.get(0)?,
                        feed_id: r.get(1)?,
                        title: r.get(2)?,
                        url: url.map(Into::into),
                        author: r.get(4)?,
                        published_at: r.get(5)?,
                        updated_at: r.get(6)?,
                        fetched_at: r.get(7)?,
                        read: r.get(8)?,
                        starred: r.get(9)?,
                        tag_ids: serde_json::from_str(&list(10)?).expect("SQLite integer array"),
                        fields: fields::values(&tx, &[id])?.remove(&id).unwrap_or_default(),
                        tags: serde_json::from_str(&list(11)?).expect("SQLite text array"),
                        content: r.get(12)?,
                        base,
                        feed_url,
                        feed_title: r.get(15)?,
                    })
                },
            )
            .optional()
        })
        .await
    }
}

pub(crate) fn web_url(value: &str, base: Option<&Url>) -> Option<Url> {
    if value.len() > MAX_URL_BYTES || value.trim().is_empty() {
        return None;
    }
    let url = Url::options().base_url(base).parse(value).ok()?;
    (matches!(url.scheme(), "https" | "http")
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

/// quick-xml writes a carriage return as a reference, which would hide it from
/// the replacement of control characters.
fn escape(text: &str) -> String {
    quick_xml::escape::escape(text.replace('\r', " ")).into_owned()
}

fn attribute(out: &mut String, name: &str, value: &str) {
    out.push(' ');
    out.push_str(name);
    out.push_str("=\"");
    out.push_str(&escape(value));
    out.push('"');
}

fn tiny_media(element: &Element) -> bool {
    let tiny = |s: &str| {
        let s = s.trim().to_ascii_lowercase();
        s.strip_suffix("px")
            .unwrap_or(&s)
            .trim()
            .parse::<f64>()
            .is_ok_and(|n| n <= 1.)
    };
    let aspect_ratio = styles(element).any(|(key, value)| {
        (key.eq_ignore_ascii_case("padding-bottom") || key.eq_ignore_ascii_case("padding-top"))
            && value
                .strip_suffix('%')
                .and_then(|v| v.parse::<f64>().ok())
                .is_some_and(|v| v > 0.)
    });
    ["width", "height"]
        .iter()
        .any(|k| element.attr(k).is_some_and(tiny))
        || styles(element).any(|(key, value)| match key.to_ascii_lowercase().as_str() {
            "height" if aspect_ratio => false,
            "width" | "height" | "max-width" | "max-height" => tiny(value),
            _ => false,
        })
}

// Extract one URL, never forward a publisher-controlled candidate list.
// Commas inside a URL (notably data: placeholders) belong to that URL.
fn candidate(mut set: &str, base: Option<&Url>) -> Option<Url> {
    for _ in 0..32 {
        set = set.trim_start_matches(|c: char| c == ',' || c.is_ascii_whitespace());
        let end = set
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(set.len());
        let (url, rest) = set.split_at(end);
        if let Some(url) = web_url(url.trim_end_matches(','), base) {
            return Some(url);
        }
        set = if url.ends_with(',') {
            rest
        } else {
            rest.split_once(',')?.1
        };
    }
    None
}

fn image_url(img: &Element, base: Option<&Url>) -> Option<Url> {
    let src = |key| img.attr(key).and_then(|s| web_url(s, base));
    let set = |key| img.attr(key).and_then(|s| candidate(s, base));
    src("src")
        .or_else(|| set("srcset"))
        .or_else(|| src("data-src"))
        .or_else(|| set("data-srcset"))
}

fn link_attrs(out: &mut String, url: &Url) {
    attribute(out, "href", url.as_str());
    out.push_str(" target=\"_blank\" rel=\"noopener noreferrer\"");
}

fn media_link(out: &mut String, media: ElementRef<'_>, base: Option<&Url>) {
    let src = |e: &Element| e.attr("src").and_then(|v| web_url(v, base));
    let url = src(media.value()).or_else(|| {
        media
            .child_elements()
            .filter(|child| child.value().name() == "source" && !hidden(child.value()))
            .find_map(|child| src(child.value()))
    });
    let label = match media.value().name() {
        "video" => "Video",
        "audio" => "Audio",
        _ => "Embedded content",
    };
    // A nested anchor would implicitly close the publisher's link, leaving
    // the following text outside it when the browser parses our fragment.
    if media
        .ancestors()
        .any(|n| n.value().as_element().is_some_and(|e| e.name() == "a"))
    {
        out.push('[');
        out.push_str(label);
        out.push(']');
    } else if let Some(url) = url {
        out.push_str("<a");
        link_attrs(out, &url);
        out.push('>');
        out.push_str(label);
        out.push_str("</a>");
    }
}

fn list_attrs(out: &mut String, element: &Element) {
    let key = if element.name() == "ol" {
        "start"
    } else {
        "value"
    };
    if let Some(n) = element.attr(key).and_then(|v| v.parse::<i32>().ok()) {
        attribute(out, key, &n.to_string());
    }
    if element.name() == "ol" {
        if element.attr("reversed").is_some() {
            out.push_str(" reversed");
        }
        if let Some(kind @ ("1" | "a" | "A" | "i" | "I")) = element.attr("type") {
            attribute(out, "type", kind);
        }
    }
}

// Build a new fragment from HTML5 tokens. Only fixed HTML names and escaped
// text/quoted values reach the output, even for malformed or foreign markup.
/// The page showing this runs on the user's machine or network, so browsers may let it
/// load images from there. `refused` tells which hosts an article must not reach.
fn sanitize(html: &str, base: Option<&Url>, refused: &dyn Fn(&str) -> bool) -> String {
    let doc = fragment(html);
    let mut out = String::new();
    let mut skip = None;
    let mut math = None;
    for edge in doc.tree.root().traverse() {
        // A long base repeated by many short relative URLs can amplify a
        // small feed. Stop at a token boundary and let the browser close tags.
        if out.len() >= 16 * 1024 * 1024 {
            break;
        }
        let (node, open) = match edge {
            Edge::Open(n) => (n, true),
            Edge::Close(n) => (n, false),
        };
        if let Some(id) = skip {
            if !open && node.id() == id {
                skip = None;
            }
            continue;
        }
        let element = match node.value() {
            Node::Text(t) if open => {
                out.push_str(&escape(t));
                continue;
            }
            Node::Element(e) => e,
            _ => continue,
        };
        let name = element.name();
        if open && hidden(element) {
            skip = Some(node.id());
            continue;
        }
        // Keep traversing formulas without emitting markup. Collecting
        // all descendant text would expose hidden and alternate encodings.
        if let Some(root) = math {
            if !open && node.id() == root {
                math = None;
            } else if open && discard_math(name) {
                skip = Some(node.id());
            }
            continue;
        }
        if &*element.name.ns != "http://www.w3.org/1999/xhtml" {
            if name == "math" && &*element.name.ns == "http://www.w3.org/1998/Math/MathML" {
                if let Some(alt) = element.attr("alttext").filter(|s| !s.trim().is_empty()) {
                    out.push_str(&escape(alt));
                } else {
                    math = Some(node.id());
                    continue;
                }
            }
            skip = Some(node.id());
            continue;
        }
        let name = match name {
            "iframe" | "video" | "audio" => {
                if open && !tiny_media(element) {
                    media_link(&mut out, ElementRef::wrap(node).unwrap(), base);
                }
                // Keep sanitized download links inside native media.
                if name == "iframe" {
                    skip = Some(node.id());
                }
                continue;
            }
            _ if discard_html(name) => {
                skip = Some(node.id());
                continue;
            }
            "address" | "main" | "center" => "div",
            "tt" => "code",
            "strike" => "s",
            "details" | "summary" | "a" | "abbr" | "article" | "aside" | "b" | "bdi" | "bdo"
            | "blockquote" | "br" | "caption" | "cite" | "code" | "dd" | "del" | "dfn" | "div"
            | "dl" | "dt" | "em" | "figcaption" | "figure" | "footer" | "h1" | "h2" | "h3"
            | "h4" | "h5" | "h6" | "header" | "hr" | "i" | "img" | "ins" | "kbd" | "li"
            | "mark" | "ol" | "p" | "pre" | "q" | "rp" | "rt" | "ruby" | "s" | "samp"
            | "section" | "small" | "span" | "strong" | "sub" | "sup" | "table" | "tbody"
            | "td" | "tfoot" | "th" | "thead" | "time" | "tr" | "u" | "ul" | "var" | "wbr" => name,
            _ => continue, // unwrap other containers
        };
        if !open {
            if !matches!(name, "img" | "br" | "hr" | "wbr") {
                out.push_str("</");
                out.push_str(name);
                out.push('>');
            }
            continue;
        }
        let attr = |key| element.attr(key);
        if name == "img" {
            if tiny_media(element) {
                continue;
            }
            let Some(src) = image_url(element, base) else {
                continue;
            };
            if src.host_str().is_none_or(refused) {
                continue;
            }
            out.push_str("<img loading=\"lazy\" referrerpolicy=\"no-referrer\"");
            attribute(&mut out, "src", src.as_str());
            for key in ["width", "height"] {
                if let Some(n) = attr(key)
                    .and_then(|s| s.parse::<u16>().ok())
                    .filter(|n| (1..=4096).contains(n))
                {
                    attribute(&mut out, key, &n.to_string());
                }
            }
            if let Some(alt) = attr("alt") {
                attribute(&mut out, "alt", alt);
            }
        } else {
            out.push('<');
            out.push_str(name);
        }
        if let Some(title) = attr("title") {
            attribute(&mut out, "title", title);
        }
        if let Some(dir) = attr("dir").map(str::to_ascii_lowercase)
            && matches!(dir.as_str(), "ltr" | "rtl" | "auto")
        {
            attribute(&mut out, "dir", &dir);
        }
        if let Some(lang) = attr("lang")
            .filter(|s| s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        {
            attribute(&mut out, "lang", lang);
        }
        match name {
            "a" => {
                if let Some(raw) = attr("href").filter(|s| s.len() <= MAX_URL_BYTES)
                    && let Some(href) = web_url(raw, base).or_else(|| {
                        Url::parse(raw)
                            .ok()
                            .filter(|u| u.scheme() == "mailto" && !u.has_host())
                    })
                {
                    link_attrs(&mut out, &href);
                }
            }
            "td" | "th" => {
                for key in ["colspan", "rowspan"] {
                    if let Some(n) = attr(key)
                        .and_then(|v| v.parse::<u16>().ok())
                        .filter(|n| (1..=100).contains(n))
                    {
                        attribute(&mut out, key, &n.to_string());
                    }
                }
            }
            "details" if attr("open").is_some() => out.push_str(" open"),
            "ol" | "li" => list_attrs(&mut out, element),
            _ => (),
        }
        out.push('>');
        // HTML parsing consumes one leading newline in pre on each pass.
        if name == "pre"
            && node
                .first_child()
                .and_then(|n| n.value().as_text())
                .is_some_and(|t| t.starts_with('\n'))
        {
            out.push('\n');
        }
    }
    // Control characters other than line breaks and tabs mean nothing in
    // HTML. Replacing them here keeps fft show's terminal output and the
    // API's fragment the same.
    if out.contains(unsafe_control) {
        out = out
            .chars()
            .map(|c| if unsafe_control(c) { ' ' } else { c })
            .collect();
    }
    out
}

#[cfg(test)]
mod tests;
