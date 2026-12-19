use super::*;
use ego_tree::iter::Edge;
use quick_xml::escape::escape;
use reqwest::Url;
use scraper::{ElementRef, Node, node::Element};
use tokio::sync::Semaphore;

mod parse;

const MAX_URL_BYTES: usize = 16 * 1024;
static JOBS: Semaphore = Semaphore::const_new(2);

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(super) struct EntryDetail {
    entry: entries::Entry,
    content_html: Option<String>,
}

pub(super) async fn detail(Extension(db): Db, Path(id): Path<i64>) -> Reply<EntryDetail> {
    // Queue before loading a body. A disconnected client cannot release
    // the permit while its blocking job is still running.
    let permit = JOBS.acquire().await.map_err(|_| Code::Internal)?;
    let (entry, content, base) = db
        .read(move |db| {
            db.query_row(
                "SELECT e.id,e.feed_id,e.title,e.url,e.author,e.published_at,e.updated_at,e.fetched_at,
                        s.read_at IS NOT NULL,s.starred_at IS NOT NULL, (SELECT json_group_array(DISTINCT tag_id) FROM entry_tags WHERE entry_id=e.id),e.content,f.site_url,f.url
                 FROM entries e JOIN entry_state s ON s.entry_id=e.id
                 JOIN feeds f ON f.id=e.feed_id WHERE e.id=?",
                [id],
                |r| {
                    let entry = entries::entry(r)?;
                    let site: Option<String> = r.get(12)?;
                    let feed: String = r.get(13)?;
                    let base = [entry.url.as_deref(), site.as_deref(), Some(&feed)]
                        .into_iter().flatten().find_map(|s| web_url(s, None));
                    Ok((entry, r.get::<_, Option<String>>(11)?, base))
                },
            )
        })
        .await?;
    // Release the reader before parsing publisher HTML.
    let content_html = if let Some(html) = content {
        Some(
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                sanitize(&html, base.as_ref())
            })
            .await
            .map_err(|err| {
                tracing::error!(%err, "article worker failed");
                Code::Internal
            })?,
        )
    } else {
        None
    };
    Ok(Json(EntryDetail {
        entry,
        content_html,
    }))
}

pub(super) fn web_url(value: &str, base: Option<&Url>) -> Option<Url> {
    if value.len() > MAX_URL_BYTES || value.trim().is_empty() {
        return None;
    }
    let url = Url::options().base_url(base).parse(value).ok()?;
    (matches!(url.scheme(), "https" | "http")
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

fn attribute(out: &mut String, name: &str, value: &str) {
    out.push(' ');
    out.push_str(name);
    out.push_str("=\"");
    out.push_str(&escape(value));
    out.push('"');
}

fn styles(element: &Element) -> impl Iterator<Item = (&str, &str)> {
    element
        .attr("style")
        .unwrap_or_default()
        .split(';')
        .filter_map(|decl| {
            let (key, value) = decl.split_once(':')?;
            Some((key.trim(), value.split('!').next()?.trim()))
        })
}

fn hidden(element: &Element) -> bool {
    element.attr("hidden").is_some()
        || styles(element).any(|(key, value)| {
            (key.eq_ignore_ascii_case("display") && value.eq_ignore_ascii_case("none"))
                || (key.eq_ignore_ascii_case("visibility") && value.eq_ignore_ascii_case("hidden"))
        })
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
fn sanitize(html: &str, base: Option<&Url>) -> String {
    let doc = parse::fragment(html);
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
                out.push_str(&escape(&**t));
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
            } else if open
                && matches!(
                    name,
                    "script"
                        | "style"
                        | "template"
                        | "noscript"
                        | "annotation"
                        | "annotation-xml"
                        | "mphantom"
                        | "svg"
                )
            {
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
            "script" | "style" | "template" | "noscript" | "object" | "button" | "textarea"
            | "select" | "canvas" | "datalist" => {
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
    out
}

#[cfg(test)]
mod tests;
