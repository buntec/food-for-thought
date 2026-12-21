use crate::{
    feeds::{
        AddressChange, AddressError, Candidate, ConfigError, CssSelectors, Discovery,
        DiscoveryError, FeedChange, FeedChangeError, FeedConfig, FeedSource, FetchError, Problem,
        Refresh, Scheduler, SelectorField, Skip, TemporaryError, clean_name, discover,
        find_address, find_config,
        opml::{ImportError, Report},
        subscribe_plugin,
    },
    http::HttpClient,
    storage::{Storage, StorageError},
};
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query},
    http::StatusCode as Status,
    response::{IntoResponse, Response},
    routing::{get, patch, post, put},
};
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use std::num::NonZeroU32;

use super::tailscale;
use crate::tags::{Tag, TagChange, TagError};

use crate::retention::{Preview, Retention};
async fn retention(Extension(db): Db, Json(request): Json<Retention>) -> Reply<Preview> {
    use crate::retention::Error;
    db.retention(request)
        .await
        .map(Json)
        .map_err(|error| match error {
            Error::Invalid => Code::InvalidRequest,
            Error::Missing => Code::NotFound,
            Error::Changed => Code::Conflict,
            Error::Storage(e) => Code::from(e),
        })
}

/// Publishers wrote these files. Raster icons were encoded again, but an SVG is
/// still theirs. Opened on its own, it is a document that must stay inert.
async fn icon(Extension(db): Db, Path(hash): Path<String>) -> Result<impl IntoResponse, Code> {
    let (mime, data) = db.icon(hash).await?;
    Ok((
        [
            ("content-type", mime.as_str()),
            // The address names the content.
            ("cache-control", "private, max-age=31536000, immutable"),
            (
                "content-security-policy",
                "default-src 'none'; img-src data:; style-src 'unsafe-inline'; frame-ancestors 'none'; sandbox",
            ),
        ],
        data,
    )
        .into_response())
}

async fn tags(Extension(db): Db) -> Reply<Vec<Tag>> {
    Ok(Json(db.tags().await?))
}
async fn change_tags(Extension(db): Db, Json(change): Json<TagChange>) -> Result<Status, Code> {
    if !change.valid() {
        return Err(Code::InvalidRequest);
    }
    db.change_tags(change).await.map_err(|error| match error {
        TagError::UnknownTag(_) | TagError::UnknownEntry(_) => Code::NotFound,
        TagError::Duplicate(_) => Code::Conflict,
        TagError::Storage(error) => Code::from(error),
    })?;
    Ok(Status::NO_CONTENT)
}

mod article;
mod css;
mod entries;
mod plugins;
#[cfg(test)]
mod tests;

const OPML_LIMIT: usize = 16 * 1024 * 1024;

pub(super) fn routes() -> Router {
    Router::new()
        .route("/feeds", get(feeds).post(add))
        .route("/feeds/{id}", put(edit).delete(remove))
        .route("/feeds/{id}/url", put(change_url))
        .route("/feeds/{id}/config", put(change_config))
        .route("/feeds/{id}/refresh", post(refresh))
        .route(
            "/feeds/{id}/transforms",
            get(plugins::feed).put(plugins::replace_feed),
        )
        .route("/feeds/refresh", post(refresh_all))
        .route("/feeds/preview", post(css::preview))
        .route(
            "/opml",
            get(export)
                .post(import)
                .layer(DefaultBodyLimit::max(OPML_LIMIT)),
        )
        .route("/folders", get(folders).post(create))
        .route("/folders/{id}", put(rename).delete(delete_folder))
        .route("/folders/{id}/feeds", post(change_folder))
        .route("/folders/{id}/refresh", post(refresh_folder))
        .route("/icons/{hash}", get(icon))
        .route("/plugins", get(plugins::list))
        .route("/retention", post(retention))
        .route("/tailscale", get(tailscale::status).put(tailscale::switch))
        .route("/tags", get(tags).patch(change_tags))
        .route(
            "/transforms",
            get(plugins::global).put(plugins::replace_global),
        )
        .route("/entries", get(entries::list))
        .route("/entries/{id}", get(article::detail))
        .route("/entries/state", patch(entries::update))
        .route("/entries/lookup", post(entries::lookup))
        .route("/entries/mark-read", post(entries::mark_read))
        .fallback(|| async { Code::NotFound })
        .method_not_allowed_fallback(|| async { Code::MethodNotAllowed })
        .layer(axum::middleware::map_response(normalize))
}

// Path, query, and JSON extractor rejections otherwise have text bodies.
async fn normalize(response: Response) -> Response {
    let status = response.status();
    if status.is_client_error()
        && response
            .headers()
            .get("content-type")
            .is_none_or(|v| v != "application/json")
    {
        return (status, Json(ApiError::from(Code::InvalidRequest))).into_response();
    }
    response
}

#[derive(Serialize, Clone, Copy, Debug, thiserror::Error)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub(super) enum Code {
    #[error("Invalid request")]
    InvalidRequest,
    #[error("Invalid feed URL")]
    InvalidUrl,
    #[error("Invalid OPML")]
    InvalidOpml,
    #[error("Item not found")]
    NotFound,
    #[error("Method not allowed")]
    MethodNotAllowed,
    #[error("Name already in use")]
    Conflict,
    #[error("Response is not a valid feed")]
    NotFeed,
    #[error("The CSS selectors don't work on this page")]
    BadSelector,
    #[error("Feed fetch failed")]
    FetchFailed,
    #[error("Feed is rate limited")]
    RateLimited,
    #[error("Feed is gone")]
    Gone,
    #[error("Feed refresh is busy")]
    Busy,
    #[error("Feed changed during refresh")]
    Changed,
    #[error("Feed is disabled")]
    Disabled,
    #[error("Unsupported feed source")]
    Unsupported,
    #[error("Internal server error")]
    Internal,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
struct ApiError {
    code: Code,
    message: String,
    problem: Option<Problem>,
    retry_after_seconds: Option<u64>,
    /// The selector to correct after `bad_selector`, if a single one is at fault.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    selector: Option<SelectorField>,
}
impl From<Code> for ApiError {
    fn from(code: Code) -> Self {
        Self {
            code,
            message: code.to_string(),
            problem: None,
            retry_after_seconds: None,
            selector: None,
        }
    }
}
impl IntoResponse for Code {
    fn into_response(self) -> Response {
        ApiError::from(self).into_response()
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        use Code::*;
        let status = match self.code {
            InvalidRequest | InvalidUrl | InvalidOpml => Status::BAD_REQUEST,
            NotFound => Status::NOT_FOUND,
            MethodNotAllowed => Status::METHOD_NOT_ALLOWED,
            Conflict | Busy | Changed | Disabled => Status::CONFLICT,
            NotFeed | BadSelector | Unsupported => Status::UNPROCESSABLE_ENTITY,
            Gone => Status::GONE,
            RateLimited => Status::TOO_MANY_REQUESTS,
            FetchFailed => Status::BAD_GATEWAY,
            Internal => Status::INTERNAL_SERVER_ERROR,
        };
        (status, Json(self)).into_response()
    }
}
impl From<StorageError> for Code {
    fn from(err: StorageError) -> Self {
        if matches!(err, StorageError::Sql(rusqlite::Error::QueryReturnedNoRows)) {
            return Self::NotFound;
        }
        if let StorageError::Sql(rusqlite::Error::SqliteFailure(e, _)) = &err {
            match e.extended_code {
                rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE => return Self::Conflict,
                rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY => return Self::NotFound,
                _ => {}
            }
        }
        tracing::error!(%err,"library request failed");
        Self::Internal
    }
}
impl From<StorageError> for ApiError {
    fn from(err: StorageError) -> Self {
        Code::from(err).into()
    }
}

impl From<FetchError> for ApiError {
    fn from(err: FetchError) -> Self {
        use std::error::Error;
        let mut message = err.to_string();
        // reqwest omits connection diagnostics from Display.
        if let FetchError::Temporary(TemporaryError::Transport(crate::http::HttpError::Request(
            request,
        ))) = &err
            && request.is_connect()
        {
            let mut cause = request.source();
            while let Some(e) = cause {
                if let Some(io) = e.downcast_ref::<std::io::Error>() {
                    message.push_str(&format!(" ({io})"));
                    break;
                }
                cause = e.source();
            }
        }
        let retry_after_seconds = err.retry_after_seconds();
        let mut selector = None;
        let code = match err {
            FetchError::Temporary(TemporaryError::Selector(e)) => {
                selector = e.field;
                Code::BadSelector
            }
            FetchError::NotFeed => Code::NotFeed,
            FetchError::Plugin(e) if e.rate_limit.is_some() => Code::RateLimited,
            FetchError::Plugin(_) | FetchError::Temporary(_) => Code::FetchFailed,
            FetchError::RateLimited { .. } => Code::RateLimited,
            FetchError::Gone(_) => Code::Gone,
        };
        // A plugin's message has its own wording around a rate limit.
        let problem = Some(match code {
            Code::RateLimited => Problem::RateLimited,
            _ => Problem::from_message(&message),
        });
        Self {
            code,
            message,
            problem,
            retry_after_seconds,
            selector,
        }
    }
}
impl From<ImportError> for ApiError {
    fn from(err: ImportError) -> Self {
        match err {
            ImportError::Storage(err) => err.into(),
            ImportError::Structure { .. } => Self {
                message: err.to_string(),
                ..Code::InvalidOpml.into()
            },
        }
    }
}
impl From<AddressError> for ApiError {
    fn from(err: AddressError) -> Self {
        match err {
            AddressError::Unsupported(_) => Code::Unsupported.into(),
            AddressError::NotFeed => Code::NotFeed.into(),
            AddressError::Taken(_) | AddressError::Conflict => Code::Conflict.into(),
            AddressError::Cancelled => Code::Busy.into(),
            AddressError::Fetch(err) => err.into(),
            AddressError::Storage(err) => err.into(),
        }
    }
}
impl From<ConfigError> for ApiError {
    fn from(err: ConfigError) -> Self {
        match err {
            ConfigError::Unsupported(_) => Code::Unsupported.into(),
            ConfigError::Invalid(message) => Self {
                message,
                ..Code::InvalidRequest.into()
            },
            // Another feed's settings, or a change by another client to reload.
            ConfigError::Taken(_) | ConfigError::Conflict => Self {
                message: err.to_string(),
                ..Code::Conflict.into()
            },
            ConfigError::Skipped(skip) => {
                refresh_error(0, Refresh::Skipped(skip)).unwrap_or_else(|| Code::Internal.into())
            }
            ConfigError::Cancelled => Code::Busy.into(),
            ConfigError::Fetch(err) => err.into(),
            ConfigError::Storage(err) => err.into(),
        }
    }
}
impl From<DiscoveryError> for ApiError {
    fn from(err: DiscoveryError) -> Self {
        match err {
            DiscoveryError::Fetch(err) => err.into(),
            DiscoveryError::Storage(err) => err.into(),
        }
    }
}

type Reply<T> = Result<Json<T>, Code>;
type Db = Extension<Storage>;
type Http = Extension<HttpClient>;

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
struct Feed {
    source: String,
    id: i64,
    url: String,
    title: Option<String>,
    custom_title: Option<String>,
    site_url: Option<String>,
    // The site's icon is at /api/icons/{icon}.
    icon: Option<String>,
    folder_id: Option<i64>,
    unread: i64,
    last_error: Option<String>,
    problem: Option<Problem>,
    fetch_interval_seconds: Option<u32>,
    last_success_at: Option<i64>,
    retry_after_until: Option<i64>,
    gone_at: Option<i64>,
    /// The CSS selectors (`CssSelectors`) or plugin options. Null for built-in feeds.
    #[cfg_attr(test, ts(type = "Record<string, unknown> | null"))]
    config: serde_json::Value,
}

async fn feeds(Extension(db): Db) -> Reply<Vec<Feed>> {
    const SQL: &str = "SELECT f.source,f.id,f.url,f.title,f.custom_title,f.site_url,f.folder_id,
        f.last_error,f.fetch_interval_seconds,f.last_success_at,f.retry_after_until,f.gone_at,
        f.config,(SELECT hash FROM feed_icons WHERE feed_id=f.id) AS icon,
        (SELECT count(*) FROM entry_state WHERE feed_id=f.id AND read_at IS NULL) AS unread
        FROM feeds f ORDER BY id";
    let rows = db
        .read(|db| {
            db.prepare(SQL)?
                .query_map([], |r| {
                    let last_error: Option<String> = r.get("last_error")?;
                    let index = r.as_ref().column_index("config")?;
                    let config: String = r.get(index)?;
                    Ok(Feed {
                        // Literal keys, as plugin options may have any name.
                        config: crate::feeds::decode(&config).map_err(|e| {
                            rusqlite::Error::FromSqlConversionFailure(
                                index,
                                rusqlite::types::Type::Text,
                                Box::new(e),
                            )
                        })?,
                        problem: last_error.as_deref().map(Problem::from_message),
                        fetch_interval_seconds: r.get("fetch_interval_seconds")?,
                        source: r.get("source")?,
                        id: r.get("id")?,
                        url: r.get("url")?,
                        title: r.get("title")?,
                        custom_title: r.get("custom_title")?,
                        site_url: r.get("site_url")?,
                        icon: r.get("icon")?,
                        folder_id: r.get("folder_id")?,
                        unread: r.get("unread")?,
                        last_error,
                        last_success_at: r.get("last_success_at")?,
                        retry_after_until: r.get("retry_after_until")?,
                        gone_at: r.get("gone_at")?,
                    })
                })?
                .collect()
        })
        .await?;
    Ok(Json(rows))
}

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
struct Folder {
    id: i64,
    name: String,
    unread: i64,
}

async fn folders(Extension(db): Db) -> Reply<Vec<Folder>> {
    const SQL: &str = "SELECT d.id,d.name,
        (SELECT count(*) FROM feeds f JOIN entry_state s ON s.feed_id=f.id
         WHERE f.folder_id=d.id AND s.read_at IS NULL)
        FROM folders d ORDER BY d.name";
    let rows = db
        .read(|db| {
            db.prepare(SQL)?
                .query_map([], |r| {
                    Ok(Folder {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        unread: r.get(2)?,
                    })
                })?
                .collect()
        })
        .await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
struct AddFeed {
    url: String,
    #[cfg_attr(test,ts(optional=nullable))]
    folder_id: Option<i64>,
    /// Follow this page itself instead of looking for its feeds.
    #[cfg_attr(test,ts(optional=nullable))]
    selectors: Option<CssSelectors>,
    /// Use this source plugin instead of looking for feeds.
    #[cfg_attr(test,ts(optional=nullable))]
    plugin: Option<String>,
    /// The plugin's options. Defaults to `{}`.
    #[cfg_attr(test, ts(optional, type = "Record<string, unknown> | null"))]
    config: Option<Box<serde_json::value::RawValue>>,
}
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
struct Choice {
    url: String,
    title: Option<String>,
    error: Option<ApiError>,
}
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Subscription {
    Subscribed { id: i64, created: bool },
    Choices { choices: Vec<Choice> },
}

async fn check_folder(db: &Storage, folder: Option<i64>) -> Result<(), Code> {
    if let Some(id) = folder
        && !db.folder_exists(id).await?
    {
        return Err(Code::NotFound);
    }
    Ok(())
}

async fn add(
    Extension(db): Db,
    Extension(http): Http,
    Extension(scheduler): Extension<Scheduler>,
    Json(input): Json<AddFeed>,
) -> Result<Json<Subscription>, ApiError> {
    let url = FeedConfig::parse_url(&input.url).map_err(|_| Code::InvalidUrl)?;
    let plugin = input.plugin.is_some();
    if (plugin && input.selectors.is_some()) || (!plugin && input.config.is_some()) {
        return Err(Code::InvalidRequest.into());
    }
    check_folder(&db, input.folder_id).await?;
    if let Some(name) = input.plugin {
        let source = scheduler
            .plugins
            .as_ref()
            .ok_or(StorageError::MissingRuntime)?;
        let options = input.config.as_ref().map_or("{}", |raw| raw.get());
        let (id, created) = tokio::select! {
            biased;
            _ = scheduler.cancelled() => return Err(Code::Busy.into()),
            result = subscribe_plugin(&db, source, url, &name, options, input.folder_id) => result?,
        };
        return Ok(Json(Subscription::Subscribed { id, created }));
    }
    if let Some(selectors) = input.selectors {
        return css::subscribe(db, http, scheduler, selectors.config(url), input.folder_id).await;
    }
    let config = FeedConfig::builtin(url.into());
    let mut candidates = tokio::select! {
        biased;
        _ = scheduler.cancelled() => return Err(Code::Busy.into()),
        result = discover(&db, http, config) => result,
    }?;
    if candidates.is_empty() {
        return Err(Code::NotFeed.into());
    }
    if candidates.len() == 1 {
        let c = candidates.pop().unwrap();
        let (id, created) = tokio::select! {
            biased;
            _ = scheduler.cancelled() => return Err(Code::Busy.into()),
            result = db.subscribe_discovered(
                c.config, c.result?, input.folder_id, scheduler.plugins.as_ref(),
            ) => result?,
        };
        return Ok(Json(Subscription::Subscribed { id, created }));
    }
    choices(&db, candidates).await
}

async fn choices(db: &Storage, candidates: Vec<Candidate>) -> Result<Json<Subscription>, ApiError> {
    let mut choices = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let (title, error) = match candidate.result {
            Ok(Discovery::Fetched(feed)) => (feed.details.and_then(|d| d.title), None),
            Ok(Discovery::Existing { id, .. }) => {
                let title = db
                    .read(move |db| {
                        db.query_row(
                            "SELECT coalesce(custom_title,title) FROM feeds WHERE id=?",
                            [id],
                            |r| r.get(0),
                        )
                    })
                    .await?;
                (title, None)
            }
            Err(err) => (None, Some(err.into())),
        };
        choices.push(Choice {
            url: candidate.config.url,
            title,
            error,
        });
    }
    Ok(Json(Subscription::Choices { choices }))
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
struct FeedUrl {
    url: String,
}

async fn change_url(
    Extension(db): Db,
    Extension(http): Http,
    Extension(scheduler): Extension<Scheduler>,
    Path(id): Path<i64>,
    Json(input): Json<FeedUrl>,
) -> Result<Json<Subscription>, ApiError> {
    let url = FeedConfig::parse_url(&input.url).map_err(|_| Code::InvalidUrl)?;
    let mut found = tokio::select! {
        biased;
        _ = scheduler.cancelled() => return Err(Code::Busy.into()),
        result = find_address(&db, http, id, url) => result?,
    };
    if found.candidates.len() > 1 {
        return choices(&db, found.candidates).await;
    }
    let candidate = found.candidates.pop().unwrap();
    let change = scheduler
        .replace_address(id, &found.from, candidate)
        .await?;
    if let AddressChange::Refreshed(refresh) = change
        && let Some(error) = refresh_error(id, refresh)
    {
        return Err(error);
    }
    Ok(Json(Subscription::Subscribed { id, created: false }))
}

/// The error of a named refresh, with the time left until a retry deadline.
fn refresh_error(id: i64, refresh: Refresh) -> Option<ApiError> {
    let result = outcome(id, refresh);
    let mut error = result.error?;
    if let Some(at) = result.retry_at {
        let now = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
        error.retry_after_seconds = Some((at as u64).saturating_sub(now.as_secs()));
    }
    Some(error)
}

/// Replace a CSS feed's selectors or a plugin feed's options. The core parses
/// the body as `fft source` parses its arguments, for the same messages.
async fn change_config(
    Extension(db): Db,
    Extension(scheduler): Extension<Scheduler>,
    Path(id): Path<i64>,
    body: String,
) -> Result<Status, ApiError> {
    let found = tokio::select! {
        biased;
        _ = scheduler.cancelled() => return Err(Code::Busy.into()),
        result = find_config(&db, scheduler.plugin_files(), id, &body) => result?,
    };
    scheduler.replace_config(id, &found.from, found.to).await?;
    Ok(Status::NO_CONTENT)
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
struct FeedSettings {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    custom_title: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    folder_id: Option<i64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    #[cfg_attr(test, ts(type = "number | null"))]
    fetch_interval_seconds: Option<NonZeroU32>,
}
fn changed(ok: bool) -> Result<Status, Code> {
    ok.then_some(Status::NO_CONTENT).ok_or(Code::NotFound)
}
async fn edit(
    Extension(scheduler): Extension<Scheduler>,
    Path(id): Path<i64>,
    Json(settings): Json<FeedSettings>,
) -> Result<Status, Code> {
    let change = FeedChange {
        custom_title: Some(settings.custom_title),
        folder_id: Some(settings.folder_id),
        fetch_interval_seconds: Some(settings.fetch_interval_seconds),
    };
    scheduler
        .change_feed(id, change)
        .await
        .map_err(|error| match error {
            FeedChangeError::UnknownFeed(_) | FeedChangeError::UnknownFolder(_) => Code::NotFound,
            FeedChangeError::InvalidName => Code::InvalidRequest,
            FeedChangeError::Storage(error) => error.into(),
        })?;
    Ok(Status::NO_CONTENT)
}
async fn remove(Extension(db): Db, Path(id): Path<i64>) -> Result<Status, Code> {
    changed(db.remove_feed(id).await?)
}
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
struct FolderName {
    name: String,
}
fn clean(s: String) -> Result<String, Code> {
    clean_name(&s).ok_or(Code::InvalidRequest)
}
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
struct FolderId {
    id: i64,
}
async fn create(Extension(db): Db, Json(input): Json<FolderName>) -> Reply<FolderId> {
    Ok(Json(FolderId {
        id: db.ensure_folder(clean(input.name)?).await?,
    }))
}
async fn rename(
    Extension(db): Db,
    Path(id): Path<i64>,
    Json(input): Json<FolderName>,
) -> Result<Status, Code> {
    changed(db.rename_folder(id, clean(input.name)?).await?)
}
async fn delete_folder(Extension(db): Db, Path(id): Path<i64>) -> Result<Status, Code> {
    changed(db.delete_folder(id).await?)
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
struct FolderFeeds {
    add: Vec<i64>,
    remove: Vec<i64>,
}
async fn change_folder(
    Extension(db): Db,
    Path(id): Path<i64>,
    Json(input): Json<FolderFeeds>,
) -> Result<Status, Code> {
    changed(db.change_folder_feeds(id, input.add, input.remove).await?)
}

// The browser saves this itself, which also works in an app on the home screen.
async fn export(Extension(db): Db) -> Result<impl IntoResponse, Code> {
    Ok((
        [
            ("content-type", "text/x-opml; charset=utf-8"),
            (
                "content-disposition",
                "attachment; filename=\"food-for-thought.opml\"",
            ),
        ],
        db.export_opml().await?,
    ))
}
async fn import(Extension(db): Db, file: Bytes) -> Result<Json<Report>, ApiError> {
    Ok(Json(db.import_opml(&file).await?))
}

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
struct RefreshResult {
    feed_id: i64,
    added: usize,
    error: Option<ApiError>,
    retry_at: Option<i64>,
}
fn outcome(feed_id: i64, r: Refresh) -> RefreshResult {
    let mut result = RefreshResult {
        feed_id,
        added: 0,
        error: None,
        retry_at: None,
    };
    result.error = match r {
        Refresh::Added(n) => {
            result.added = n;
            None
        }
        Refresh::Failed(e) => Some(e.into()),
        Refresh::Skipped(reason) => Some(
            match reason {
                Skip::Busy | Skip::Cancelled => Code::Busy,
                Skip::Missing => Code::NotFound,
                Skip::Gone => Code::Gone,
                Skip::Disabled => Code::Disabled,
                Skip::RetryAt(t) => {
                    result.retry_at = Some(t);
                    Code::RateLimited
                }
                Skip::Changed => Code::Changed,
                Skip::Unsupported(_) => Code::Unsupported,
            }
            .into(),
        ),
    };
    result
}
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
struct RefreshQuery {
    // Part of a client's refresh-all, which must not probe gone feeds.
    #[serde(default)]
    #[cfg_attr(test, ts(optional, as = "Option<bool>"))]
    batch: bool,
}
async fn refresh(
    Extension(scheduler): Extension<Scheduler>,
    Path(id): Path<i64>,
    Query(query): Query<RefreshQuery>,
) -> Reply<RefreshResult> {
    let r = if query.batch {
        scheduler.refresh_in_batch(id).await?
    } else {
        scheduler.refresh(id).await?
    };
    if matches!(r, Refresh::Skipped(Skip::Missing)) {
        return Err(Code::NotFound);
    }
    Ok(Json(outcome(id, r)))
}
async fn refresh_all(
    Extension(db): Db,
    Extension(scheduler): Extension<Scheduler>,
) -> Reply<Vec<RefreshResult>> {
    batch(db, scheduler, None).await
}
async fn refresh_folder(
    Extension(db): Db,
    Extension(scheduler): Extension<Scheduler>,
    Path(id): Path<i64>,
) -> Reply<Vec<RefreshResult>> {
    batch(db, scheduler, Some(id)).await
}
async fn batch(
    db: Storage,
    scheduler: Scheduler,
    folder: Option<i64>,
) -> Reply<Vec<RefreshResult>> {
    let ids = match folder {
        Some(folder) => db.folder_feed_ids(folder).await?.ok_or(Code::NotFound)?,
        None => db.feed_ids().await?,
    };

    // Refill slots as soon as any feed finishes, even if the first is slow.
    let scheduler = &scheduler;
    let mut results = stream::iter(ids)
        .map(|feed_id| async move {
            match scheduler.refresh_in_batch(feed_id).await {
                Ok(r) => outcome(feed_id, r),
                Err(err) => {
                    tracing::error!(feed_id,%err,"batch refresh failed");
                    RefreshResult {
                        feed_id,
                        added: 0,
                        error: Some(Code::Internal.into()),
                        retry_at: None,
                    }
                }
            }
        })
        .buffer_unordered(8)
        .collect::<Vec<_>>()
        .await;
    results.sort_unstable_by_key(|r| r.feed_id);
    Ok(Json(results))
}
