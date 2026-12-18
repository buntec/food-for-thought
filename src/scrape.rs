//! HTML and date primitives shared with the Luau host.
use crate::http::Response;
use encoding_rs::Encoding;
use reqwest::Url;
use scraper::{ElementRef, Html, Selector};

pub struct Document {
    pub html: Html,
    base: Url,
}

impl Document {
    pub fn parse(body: &str, base: Url) -> Self {
        let html = Html::parse_document(body);
        let base = html
            .root_element()
            .select(&Selector::parse("base[href]").unwrap())
            .next()
            .and_then(|e| base.join(e.attr("href")?).ok())
            .unwrap_or(base);
        Self { html, base }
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
    if css.len() > 1024 {
        return Err("selector too long");
    }
    Selector::parse(css).map_err(|_| "invalid CSS selector")
}
pub fn date(s: &str) -> Result<i64, chrono::ParseError> {
    chrono::DateTime::parse_from_rfc3339(s)
        .or_else(|_| chrono::DateTime::parse_from_rfc2822(s))
        .map(|dt| dt.timestamp())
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
            doc.select(&scraper::Selector::parse("meta[charset]").unwrap())
                .find_map(|el| Encoding::for_label(el.attr("charset")?.as_bytes()))
        })
        .unwrap_or(encoding_rs::UTF_8);
    let text = encoding.decode(bytes).0;
    if text.len() > 8 * 1024 * 1024 {
        return Err("decoded response exceeds size limit".into());
    }
    Ok(text.into_owned())
}
