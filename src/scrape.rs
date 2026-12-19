//! HTML and date primitives shared with the Luau host.
use crate::{fragment::Usage, http::Response};
use encoding_rs::Encoding;
use html5ever::tendril::TendrilSink;
use reqwest::Url;
use scraper::{ElementRef, Html, Selector};
use std::time::Instant;

pub(crate) const SELECTOR_LIMIT: usize = 1024;
pub(crate) const PAGE_LIMIT: usize = 8 * 1024 * 1024;
/// Repairing misnested markup can copy hundreds of elements for every few bytes.
const NODE_LIMIT: usize = 500_000;
/// They copy the attributes too. Counts 64 bytes for each besides its text.
const ATTRIBUTE_LIMIT: usize = 64 * 1024 * 1024;

pub struct Document {
    pub html: Html,
    base: Url,
}

impl Document {
    pub fn parse(body: &str, base: Url) -> Self {
        Self::from_html(Html::parse_document(body), base)
    }

    /// Feed small chunks to the real HTML parser so implicit closing tags,
    /// comments and raw script text use exactly the same rules as selection.
    pub fn parse_bounded(body: &str, base: Url, deadline: Instant) -> Result<Self, String> {
        let (document, complete) = Self::parse_partial(body, base, deadline);
        complete.map(|()| document)
    }

    /// Also returns what was parsed before reaching a limit.
    pub fn parse_partial(
        mut body: &str,
        base: Url,
        deadline: Instant,
    ) -> (Self, Result<(), String>) {
        let mut parser = html5ever::parse_document(
            scraper::HtmlTreeSink::new(Html::new_document()),
            Default::default(),
        );
        let mut complete = Ok(());
        let mut usage = Usage::default();
        while !body.is_empty() {
            complete = check_deadline(deadline);
            if complete.is_err() {
                break;
            }
            let (chunk, rest) = usage.chunk(body, 512);
            parser.process(chunk.into());
            body = rest;
            usage.update(&parser.tokenizer.sink);
            complete = if usage.handles > 256 {
                Err("HTML nesting exceeds parser limit (256 active handles)".into())
            } else if usage.nodes > NODE_LIMIT {
                Err("HTML exceeds parser limit (500,000 nodes)".into())
            } else if usage.attributes > ATTRIBUTE_LIMIT {
                Err("HTML exceeds parser limit (64 MiB of attributes)".into())
            } else {
                Ok(())
            };
            if complete.is_err() {
                break;
            }
        }
        (Self::from_html(parser.finish(), base), complete)
    }

    fn from_html(html: Html, base: Url) -> Self {
        let base = html
            .root_element()
            .select(&Selector::parse("base[href]").unwrap())
            .next()
            .and_then(|e| base.join(e.attr("href")?).ok())
            .unwrap_or(base);
        Self { html, base }
    }
    pub fn base(&self) -> &Url {
        &self.base
    }
    pub fn link(&self, value: &str) -> Option<Url> {
        self.base
            .join(value)
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https"))
    }
    pub fn select<'a>(&'a self, selector: &'a Selector) -> impl Iterator<Item = ElementRef<'a>> {
        // Html::select uses allocation order, which can differ after HTML repairs.
        let root = self.html.root_element();
        std::iter::once(root)
            .filter(|el| selector.matches(el))
            .chain(root.select(selector))
    }
}
pub fn selector(css: &str) -> Result<Selector, &'static str> {
    if css.len() > SELECTOR_LIMIT {
        return Err("selector too long");
    }
    Selector::parse(css).map_err(|_| "invalid CSS selector")
}
pub fn check_deadline(deadline: Instant) -> Result<(), String> {
    if Instant::now() >= deadline {
        return Err("HTML parsing or selector extraction timed out".into());
    }
    Ok(())
}

pub fn date(s: &str) -> Result<i64, chrono::ParseError> {
    use chrono::{DateTime, NaiveDate, NaiveDateTime};
    let s = s.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(s).or_else(|_| DateTime::parse_from_rfc2822(s)) {
        return Ok(dt.timestamp());
    }
    // Chrono's space directive matches even zero characters. Require a
    // single HTML separator and parse it as a literal T instead.
    if let Some((day, time)) = s.split_once(['T', ' '])
        && !time.contains(char::is_whitespace)
    {
        let mut normalized = format!("{day}T{time}");
        if normalized.ends_with('Z') {
            normalized.pop();
            normalized.push_str("+0000");
        }
        for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"] {
            if let Ok(dt) = DateTime::parse_from_str(&normalized, &format!("{format}%z")) {
                return Ok(dt.timestamp());
            }
            if let Ok(dt) = NaiveDateTime::parse_from_str(&normalized, format) {
                return Ok(dt.and_utc().timestamp());
            }
        }
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .map(|day| day.and_time(chrono::NaiveTime::MIN).and_utc().timestamp())
}

pub fn page_text(response: &Response) -> Result<String, String> {
    let bytes = &response.body;
    let encoding = Encoding::for_bom(bytes)
        .map(|(encoding, _)| encoding)
        .or_else(|| response.charset())
        .or_else(|| {
            // Limit charset sniffing in the parent to the HTML declaration window.
            let prefix = &bytes[..bytes.len().min(1024)];
            if !prefix.trim_ascii_start().starts_with(b"<") {
                return None;
            }
            let doc = scraper::Html::parse_document(&String::from_utf8_lossy(prefix));
            doc.select(&Selector::parse("meta").unwrap())
                .find_map(|el| {
                    if let Some(label) = el.attr("charset") {
                        return Encoding::for_label(label.as_bytes());
                    }
                    if !el
                        .attr("http-equiv")?
                        .trim()
                        .eq_ignore_ascii_case("content-type")
                    {
                        return None;
                    }
                    let mime = el.attr("content")?.parse::<mime::Mime>().ok()?;
                    Encoding::for_label(mime.get_param(mime::CHARSET)?.as_str().as_bytes())
                })
        })
        .unwrap_or(encoding_rs::UTF_8);
    let text = encoding.decode(bytes).0;
    if text.len() > PAGE_LIMIT {
        return Err("decoded response exceeds size limit".into());
    }
    Ok(text.into_owned())
}

// Keep selector matching on the publisher's original attributes. Rebase only
// during serialization, before the listing URL is lost. This is not sanitization.
impl Document {
    pub fn content(&self, root: ElementRef<'_>, limit: usize) -> Result<String, String> {
        use ego_tree::iter::Edge;
        use html5ever::serialize::{HtmlSerializer, Serializer};
        use scraper::Node;
        let mut out = HtmlSerializer::new(Vec::new(), Default::default());
        for edge in root.traverse() {
            match edge {
                Edge::Open(n) if n != *root => match n.value() {
                    Node::Element(el) => {
                        let mut attrs = Vec::new();
                        let mut remaining = limit - out.writer.len();
                        for (name, value) in &el.attrs {
                            let value = match name.local.as_ref() {
                                "href" | "src" | "poster" | "data-src" => self.absolute(value),
                                "srcset" | "data-srcset" => self.srcset(value, remaining)?,
                                _ => value.to_string(),
                            };
                            remaining = remaining
                                .checked_sub(value.len())
                                .ok_or("selector content exceeds output limit")?;
                            attrs.push((name, value));
                        }
                        out.start_elem(el.name.clone(), attrs.iter().map(|(k, v)| (*k, v.as_str())))
                    }
                    Node::Text(t) => out.write_text(t),
                    Node::Comment(c) => out.write_comment(c),
                    _ => continue,
                },
                Edge::Close(n)
                    if n != *root
                        && let Some(el) = n.value().as_element() =>
                {
                    out.end_elem(el.name.clone())
                }
                _ => continue,
            }
            .map_err(|e| e.to_string())?;
            if out.writer.len() > limit {
                return Err("selector content exceeds output limit".into());
            }
        }
        String::from_utf8(out.writer).map_err(|e| e.to_string())
    }

    fn absolute(&self, value: &str) -> String {
        // Empty src must not mask a lazy-loading fallback in the reader.
        if value.trim().is_empty() {
            return value.to_owned();
        }
        self.base
            .join(value)
            .map(String::from)
            .unwrap_or_else(|_| value.to_owned())
    }

    // A comma inside a URL (e.g. data:image/...) isn't a separator.
    fn srcset(&self, mut input: &str, limit: usize) -> Result<String, String> {
        let mut out = String::new();
        loop {
            input = input.trim_start_matches(|c: char| c == ',' || c.is_ascii_whitespace());
            if input.is_empty() {
                return Ok(out);
            }
            let end = input
                .find(|c: char| c.is_ascii_whitespace())
                .unwrap_or(input.len());
            let (url, rest) = input.split_at(end);
            if !out.is_empty() {
                out.push_str(", ")
            }
            out.push_str(&self.absolute(url.trim_end_matches(',')));
            input = if url.ends_with(',') {
                rest
            } else {
                let (descriptor, next) = rest.split_once(',').unwrap_or((rest, ""));
                out.push_str(descriptor);
                next
            };
            if out.len() > limit {
                return Err("selector content exceeds output limit".into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_datetime_requires_one_separator() {
        for invalid in ["2026-12-1810:00", "2026-12-18TT10:00", "2026-12-18  10:00"] {
            assert!(date(invalid).is_err(), "{invalid}");
        }
        assert_eq!(
            date("2026-12-18 10:00").unwrap(),
            date("2026-12-18T10:00").unwrap()
        );
    }

    #[test]
    fn legacy_meta_encoding() {
        let mut body =
            b"<meta http-equiv='Content-Type' content='text/html; charset=windows-1251'>".to_vec();
        body.extend_from_slice(b"<title>\xcf\xf0\xe8\xe2\xe5\xf2</title>");
        let response = Response {
            url: Url::parse("https://example.org/").unwrap(),
            permanent_url: None,
            status: reqwest::StatusCode::OK,
            headers: Default::default(),
            body,
        };
        assert!(
            page_text(&response)
                .unwrap()
                .contains("<title>Привет</title>")
        );
    }

    #[test]
    fn content_uses_html_base_and_keeps_srcset_descriptors() {
        let doc = Document::parse(
            r#"<base href="/assets/"><article><video poster="v.png"></video><img src="" data-src="small.jpg" srcset="s 1x, l 2x" data-srcset="data:image/png,abc 1x, big 2x"></article>"#,
            Url::parse("https://example.org/blog/").unwrap(),
        );
        let sel = selector("article").unwrap();
        let article = doc.select(&sel).next().unwrap();
        let html = doc.content(article, 4096).unwrap();
        for attr in [
            r#"poster="https://example.org/assets/v.png""#,
            r#"src="""#,
            r#"data-src="https://example.org/assets/small.jpg""#,
            r#"srcset="https://example.org/assets/s 1x, https://example.org/assets/l 2x""#,
            r#"data-srcset="data:image/png,abc 1x, https://example.org/assets/big 2x""#,
        ] {
            assert!(html.contains(attr), "{html}");
        }
        assert!(doc.content(article, 32).is_err());
    }

    #[test]
    fn bounds_nodes_that_repairs_multiply() {
        let mut body = String::from("<p>");
        for i in 0..100 {
            body.push_str(&format!("<b a{i}>"));
        }
        // Each paragraph repeats all of the open formatting.
        body.push_str(&"<p>x".repeat(PAGE_LIMIT / 4));
        let url = Url::parse("https://example.org/").unwrap();
        let deadline = Instant::now() + std::time::Duration::from_secs(60);
        let (page, complete) = Document::parse_partial(&body, url, deadline);
        assert!(complete.is_err_and(|e| e.contains("nodes")));
        assert!(page.html.tree.nodes().len() < NODE_LIMIT + 512 * 100);
    }

    #[test]
    fn bounds_attributes_that_repairs_multiply() {
        let url = Url::parse("https://example.org/").unwrap();
        let attributes = |count: usize| {
            let names = (0..count).map(|i| format!(" a{i}"));
            names.collect::<String>()
        };
        // A few nodes with many attributes, and many with few.
        for (elements, count) in [(1, 20_000), (4, 2_000), (50, 100)] {
            let tags = (0..elements).map(|i| format!("<b i{i}{}>", attributes(count)));
            let body = format!("<p>{}{}", tags.collect::<String>(), "<p>x".repeat(500_000));
            let deadline = Instant::now() + std::time::Duration::from_secs(60);
            let (page, complete) = Document::parse_partial(&body, url.clone(), deadline);
            assert!(complete.is_err_and(|e| e.contains("attributes")));
            assert!(page.html.tree.nodes().len() < NODE_LIMIT / 4);
            let nodes = page.html.tree.values();
            let copied: usize = nodes
                .filter_map(|node| Some(node.as_element()?.attrs().count()))
                .sum();
            assert!(64 * copied < 2 * ATTRIBUTE_LIMIT, "{elements} {copied}");
        }
    }

    #[test]
    fn stops_deep_or_expired_parses() {
        let url = Url::parse("https://example.org/").unwrap();
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        assert!(
            Document::parse_bounded(&"<div>".repeat(20000), url.clone(), deadline)
                .is_err_and(|e| e.contains("nesting"))
        );
        assert!(
            Document::parse_bounded("<div>", url, Instant::now())
                .is_err_and(|e| e.contains("timed out"))
        );
    }
}
