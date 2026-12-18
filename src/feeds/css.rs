use super::{
    Entry, FeedConfig, FeedDetails, FeedSource, FetchError, FetchResult, FetchState, TemporaryError,
};
use crate::scrape::{self, Document};
use TemporaryError::Selector as Invalid;
use scraper::{ElementRef, Selector};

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
        let body = scrape::page_text(&response).map_err(Invalid)?;
        let doc = Document::parse(&body, response.url.clone());
        result.details = Some(FeedDetails {
            title: doc
                .select(&scrape::selector("title").unwrap())
                .next()
                .and_then(text),
            site_url: Some(response.url.into()),
        });
        let mut count = 0;
        let mut invalid_dates = 0;
        let mut bytes = 0;
        for el in doc.select(&item.selector) {
            count += 1;
            let Some(url) = link
                .find(el)
                .and_then(|a| a.attr("href"))
                .filter(|href| !href.trim().is_empty())
                .and_then(|href| doc.link(href))
                .filter(|u| u.username().is_empty() && u.password().is_none())
            else {
                continue;
            };
            let title = title.as_ref().and_then(|f| f.find(el).and_then(text));
            let published_at = date.as_ref().and_then(|f| f.find(el)).and_then(|d| {
                let raw = d.attr("datetime").map(str::to_owned).or_else(|| text(d))?;
                let parsed = scrape::date(raw.trim()).ok();
                if parsed.is_none() {
                    invalid_dates += 1;
                }
                parsed
            });
            let content = content
                .as_ref()
                .and_then(|f| f.find(el))
                .map(|c| c.inner_html())
                .filter(|s| !s.trim().is_empty());
            // Nested items can copy the same subtree many times.
            bytes += url.as_str().len()
                + title.as_ref().map_or(0, String::len)
                + content.as_ref().map_or(0, String::len);
            if bytes > 16 * 1024 * 1024 {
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
                "could not parse {invalid_dates} dates; expected RFC 3339 or RFC 2822"
            ));
        }
        Ok((result, warnings))
    }
}
