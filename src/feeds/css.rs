use super::{
    Entry, FeedConfig, FeedDetails, FeedSource, FetchError, FetchResult, FetchState, TemporaryError,
};
use crate::scrape::{self, Document};
use TemporaryError::Selector as Invalid;
use scraper::{ElementRef, Selector};

const MAX_OUTPUT: usize = 16 * 1024 * 1024;

struct Field {
    css: String,
    selector: Selector,
}

impl Field {
    fn find<'a>(&'a self, item: ElementRef<'a>) -> Option<ElementRef<'a>> {
        if self.css == ":scope" {
            Some(item)
        } else {
            item.select(&self.selector).next()
        }
    }
}

fn text(el: ElementRef<'_>) -> Option<String> {
    let value = el
        .text()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!value.is_empty()).then_some(value)
}

struct Selectors {
    item: Field,
    link: Field,
    title: Option<Field>,
    date: Option<Field>,
    content: Option<Field>,
}

impl FeedConfig {
    pub fn css(
        url: reqwest::Url,
        item: &str,
        link: &str,
        title: Option<&str>,
        date: Option<&str>,
        content: Option<&str>,
    ) -> Self {
        Self {
            url: url.into(),
            source: "css".into(),
            config: serde_json::json!({
                "item": item.trim(),
                "link": link.trim(),
                "title": title.map(str::trim),
                "date": date.map(str::trim),
                "content": content.map(str::trim)
            }),
        }
    }
}

impl FeedSource {
    /// Return the first fetch and setup diagnostics without subscribing.
    pub async fn fetch_css(
        &self,
        config: &FeedConfig,
        state: &FetchState,
    ) -> Result<(FetchResult, Vec<String>), FetchError> {
        let field = |name: &str| -> Result<Option<Field>, TemporaryError> {
            let value = &config.config[name];
            if value.is_null() {
                return Ok(None);
            }
            let css = value
                .as_str()
                .ok_or_else(|| Invalid(format!("expected a {name} selector")))?
                .trim();
            let selector = scrape::selector(css)
                .map_err(|e| Invalid(format!("{name} selector {css:?}: {e}")))?;
            Ok(Some(Field {
                css: css.into(),
                selector,
            }))
        };
        let required =
            |name: &str| field(name)?.ok_or_else(|| Invalid(format!("missing {name} selector")));
        let item = required("item")?;
        let link = required("link")?;
        let title = field("title")?;
        let date = field("date")?;
        let content = field("content")?;
        let (response, unchanged) = self.request(&config.url, state).await?;
        let result = Self::metadata(&response, unchanged.then_some(state), false)?;
        if unchanged {
            return Ok((result, vec![]));
        }
        let selectors = Selectors {
            item,
            link,
            title,
            date,
            content,
        };
        tokio::task::spawn_blocking(move || selectors.extract(response, result))
            .await
            .map_err(TemporaryError::from)?
    }
}

impl Selectors {
    fn extract(
        self,
        response: crate::http::Response,
        mut result: FetchResult,
    ) -> Result<(FetchResult, Vec<String>), FetchError> {
        let Self {
            item,
            link,
            title,
            date,
            content,
        } = self;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let body = scrape::page_text(&response).map_err(Invalid)?;
        let doc =
            Document::parse_bounded(&body, response.url.clone(), deadline).map_err(Invalid)?;
        result.details = Some(FeedDetails {
            title: doc
                .select(&scrape::selector("head > title").unwrap())
                .next()
                .and_then(text),
            site_url: Some(response.url.into()),
            ..Default::default()
        });
        let mut count = 0;
        let mut invalid_dates = 0;
        let mut bytes = 0;
        for el in doc.select(&item.selector) {
            scrape::check_deadline(deadline).map_err(Invalid)?;
            count += 1;
            let Some(anchor) = link.find(el) else {
                continue;
            };
            let Some(url) = anchor
                .attr("href")
                .filter(|href| !href.trim().is_empty())
                .and_then(|href| doc.link(href))
                .filter(|u| u.username().is_empty() && u.password().is_none())
            else {
                continue;
            };
            let title = match &title {
                Some(f) => f.find(el).and_then(text),
                None => text(anchor),
            };
            let published_at = date.as_ref().and_then(|f| f.find(el)).and_then(|d| {
                let attr = d.attr("datetime").filter(|s| !s.trim().is_empty());
                if let Some(parsed) = attr.and_then(|raw| scrape::date(raw).ok()) {
                    return Some(parsed);
                }
                let value = text(d);
                if attr.is_none() && value.is_none() {
                    return None;
                }
                let parsed = value.and_then(|raw| scrape::date(&raw).ok());
                if parsed.is_none() {
                    invalid_dates += 1;
                }
                parsed
            });
            let content = content
                .as_ref()
                .and_then(|f| f.find(el))
                .map(|c| doc.content(c, MAX_OUTPUT - bytes))
                .transpose()
                .map_err(Invalid)?
                .filter(|s| !s.trim().is_empty());
            // Nested items can copy the same subtree many times.
            bytes += url.as_str().len()
                + title.as_ref().map_or(0, String::len)
                + content.as_ref().map_or(0, String::len);
            if bytes > MAX_OUTPUT {
                return Err(Invalid(
                    "selector output exceeds 16 MiB; narrow the item or content selector".into(),
                )
                .into());
            }
            result.entries.push(Entry {
                url: Some(url.into()),
                title,
                published_at,
                content,
                ..Default::default()
            });
        }
        scrape::check_deadline(deadline).map_err(Invalid)?;
        if count == 0 {
            return Err(Invalid(format!(
                "item selector {:?} matched nothing on the page",
                item.css
            ))
            .into());
        }
        let entries = &result.entries;
        if entries.is_empty() {
            return Err(Invalid(format!(
                "link selector {:?} found no usable HTTP(S) href in {count} items",
                link.css
            ))
            .into());
        }
        let mut warnings = vec![];
        if entries.len() < count {
            warnings.push(format!(
                "link selector {:?} found no usable href in {} of {count} items; skipped them",
                link.css,
                count - entries.len()
            ));
        }
        for (name, field, missing) in [
            (
                "title",
                title,
                entries.iter().filter(|e| e.title.is_none()).count(),
            ),
            (
                "date",
                date,
                entries.iter().filter(|e| e.published_at.is_none()).count() - invalid_dates,
            ),
            (
                "content",
                content,
                entries.iter().filter(|e| e.content.is_none()).count(),
            ),
        ] {
            if let Some(field) = field
                && missing > 0
            {
                warnings.push(format!(
                    "{name} selector {:?} matched nothing or was empty in {missing} of {} entries",
                    field.css,
                    entries.len()
                ));
            }
        }
        if invalid_dates > 0 {
            warnings.push(format!(
                "could not parse {invalid_dates} dates; expected an HTML date or datetime, RFC 3339 or RFC 2822"
            ));
        }
        Ok((result, warnings))
    }
}
