//! Subscriptions to pages without a feed, described by CSS selectors.
use super::*;

/// How many matches a preview shows.
const MATCHES: usize = 10;
/// Characters of a title or text shown for each.
const TEXT: usize = 300;

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(super) struct CssSelectors {
    item: String,
    link: String,
    #[cfg_attr(test, ts(optional = nullable))]
    title: Option<String>,
    #[cfg_attr(test, ts(optional = nullable))]
    date: Option<String>,
    #[cfg_attr(test, ts(optional = nullable))]
    content: Option<String>,
}

impl CssSelectors {
    pub(super) fn config(&self, url: reqwest::Url) -> FeedConfig {
        FeedConfig::css(
            url,
            &self.item,
            &self.link,
            self.title.as_deref(),
            self.date.as_deref(),
            self.content.as_deref(),
        )
    }
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(super) struct CssPage {
    url: String,
    selectors: CssSelectors,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(super) struct CssMatch {
    title: Option<String>,
    url: Option<String>,
    published_at: Option<i64>,
    /// The start of the content as plain text. Empty if it has none, such as for an image.
    excerpt: Option<String>,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(super) struct CssPreview {
    title: Option<String>,
    count: usize,
    /// The first matches in page order.
    matches: Vec<CssMatch>,
    warnings: Vec<String>,
}

fn shorten(mut text: String) -> String {
    if let Some((end, _)) = text.char_indices().nth(TEXT) {
        text.truncate(end);
        text.push('…');
    }
    text
}

pub(super) async fn preview(
    Extension(http): Http,
    Extension(scheduler): Extension<Scheduler>,
    Json(input): Json<CssPage>,
) -> Result<Json<CssPreview>, ApiError> {
    let url = FeedConfig::parse_url(&input.url).map_err(|_| Code::InvalidUrl)?;
    let config = input.selectors.config(url);
    let (source, state) = (FeedSource::new(http), Default::default());
    let (result, warnings) = tokio::select! {
        biased;
        _ = scheduler.cancelled() => return Err(Code::Busy.into()),
        result = source.fetch_css(&config, &state) => result?,
    };
    let count = result.entries.len();
    // Turning publisher HTML into text can take a moment.
    let matches = tokio::task::spawn_blocking(move || {
        result
            .entries
            .into_iter()
            .take(MATCHES)
            .map(|entry| CssMatch {
                title: entry.title.map(shorten),
                url: entry.url,
                published_at: entry.published_at,
                excerpt: entry
                    .content
                    .map(|html| shorten(crate::search::plain(&html))),
            })
            .collect()
    })
    .await
    .map_err(|error| FetchError::from(TemporaryError::from(error)))?;
    Ok(Json(CssPreview {
        title: result.details.and_then(|d| d.title).map(shorten),
        count,
        matches,
        warnings,
    }))
}

/// Fetches the page again, as a preview stores nothing.
pub(super) async fn subscribe(
    db: Storage,
    http: HttpClient,
    scheduler: Scheduler,
    config: FeedConfig,
    folder: Option<i64>,
) -> Result<Json<Subscription>, ApiError> {
    if let Some(id) = db.subscription_id(config.clone()).await? {
        return Ok(Json(Subscription::Subscribed { id, created: false }));
    }
    let (id, created) = tokio::select! {
        biased;
        _ = scheduler.cancelled() => return Err(Code::Busy.into()),
        result = async {
            let (result, _) = FeedSource::new(http)
                .fetch_css(&config, &Default::default())
                .await?;
            let found = Discovery::Fetched(Box::new(result));
            let added = db
                .subscribe_discovered(config, found, folder, scheduler.plugins.as_ref())
                .await?;
            Ok::<_, ApiError>(added)
        } => result?,
    };
    Ok(Json(Subscription::Subscribed { id, created }))
}
