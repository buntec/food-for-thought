use super::{
    Entry, FeedConfig, FeedDetails, FeedSource, FetchError, FetchResult, FetchState, MAX_ENTRIES,
    TemporaryError,
};
use crate::{
    http::MAX_URL,
    scrape::{self, Document},
};
use scraper::{ElementRef, Selector};
use serde::Serialize;

const MAX_OUTPUT: usize = 16 * 1024 * 1024;

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SelectorField {
    Item,
    Link,
    Title,
    Date,
    Content,
}

/// The selectors found nothing usable on a page that loaded.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct SelectorError {
    /// The selector to correct, if a single one is at fault.
    pub field: Option<SelectorField>,
    pub message: String,
}

impl From<SelectorError> for FetchError {
    fn from(error: SelectorError) -> Self {
        TemporaryError::from(error).into()
    }
}

fn invalid(message: String) -> SelectorError {
    SelectorError {
        field: None,
        message,
    }
}

fn wrong(field: SelectorField, message: String) -> SelectorError {
    SelectorError {
        field: Some(field),
        message,
    }
}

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

/// The selectors of a `css` subscription, in the shape of its stored config.
#[derive(serde::Deserialize, Serialize, Clone, Debug)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct CssSelectors {
    pub item: String,
    pub link: String,
    #[cfg_attr(test, ts(optional = nullable))]
    pub title: Option<String>,
    #[cfg_attr(test, ts(optional = nullable))]
    pub date: Option<String>,
    #[cfg_attr(test, ts(optional = nullable))]
    pub content: Option<String>,
}

impl CssSelectors {
    /// Parse a JSON object, rejecting unknown and repeated fields.
    pub fn parse(text: &str) -> Result<Self, String> {
        // Serde also accepts positional arrays for structs.
        let raw: &serde_json::value::RawValue =
            serde_json::from_str(text).map_err(|e| format!("invalid selectors: {e}"))?;
        if !raw.get().starts_with('{') {
            return Err("selectors must be a JSON object".into());
        }
        serde_json::from_str(raw.get()).map_err(|e| format!("invalid selectors: {e}"))
    }

    pub fn config(&self, url: reqwest::Url) -> FeedConfig {
        FeedConfig {
            url: url.into(),
            source: "css".into(),
            config: self.value(),
        }
    }

    /// The stored config: trimmed selectors, null for those not given.
    pub fn value(&self) -> serde_json::Value {
        serde_json::json!({
            "item": self.item.trim(),
            "link": self.link.trim(),
            "title": self.title.as_deref().map(str::trim),
            "date": self.date.as_deref().map(str::trim),
            "content": self.content.as_deref().map(str::trim)
        })
    }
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
        CssSelectors {
            item: item.into(),
            link: link.into(),
            title: title.map(Into::into),
            date: date.map(Into::into),
            content: content.map(Into::into),
        }
        .config(url)
    }
}

impl FeedSource {
    /// Return the first fetch and setup diagnostics without subscribing.
    pub async fn fetch_css(
        &self,
        config: &FeedConfig,
        state: &FetchState,
    ) -> Result<(FetchResult, Vec<String>), FetchError> {
        use SelectorField::*;
        let field = |kind: SelectorField, name: &str| -> Result<Option<Field>, SelectorError> {
            let value = &config.config[name];
            if value.is_null() {
                return Ok(None);
            }
            let css = value
                .as_str()
                .ok_or_else(|| wrong(kind, format!("expected a {name} selector")))?
                .trim();
            let selector = scrape::selector(css)
                .map_err(|e| wrong(kind, format!("{name} selector {css:?}: {e}")))?;
            Ok(Some(Field {
                css: css.into(),
                selector,
            }))
        };
        let required = |kind, name: &str| {
            field(kind, name)?.ok_or_else(|| wrong(kind, format!("missing {name} selector")))
        };
        let item = required(Item, "item")?;
        let link = required(Link, "link")?;
        let title = field(Title, "title")?;
        let date = field(Date, "date")?;
        let content = field(Content, "content")?;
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
        let body = scrape::page_text(&response).map_err(invalid)?;
        let doc =
            Document::parse_bounded(&body, response.url.clone(), deadline).map_err(invalid)?;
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
            scrape::check_deadline(deadline).map_err(invalid)?;
            if result.entries.len() == MAX_ENTRIES {
                result.truncated = true;
                break;
            }
            count += 1;
            let Some(anchor) = link.find(el) else {
                continue;
            };
            let Some(url) = anchor
                .attr("href")
                .filter(|href| !href.trim().is_empty())
                .and_then(|href| doc.link(href))
                .filter(|u| u.username().is_empty() && u.password().is_none())
                .filter(|u| u.as_str().len() <= MAX_URL)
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
                .map_err(invalid)?
                .filter(|s| !s.trim().is_empty());
            // Nested items can copy the same subtree many times.
            bytes += url.as_str().len()
                + title.as_ref().map_or(0, String::len)
                + content.as_ref().map_or(0, String::len);
            if bytes > MAX_OUTPUT {
                return Err(invalid(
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
        scrape::check_deadline(deadline).map_err(invalid)?;
        if count == 0 {
            return Err(wrong(
                SelectorField::Item,
                format!("item selector {:?} matched nothing on the page", item.css),
            )
            .into());
        }
        let entries = &result.entries;
        if entries.is_empty() {
            return Err(wrong(
                SelectorField::Link,
                format!(
                    "link selector {:?} found no usable HTTP(S) href in {count} items",
                    link.css
                ),
            )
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
