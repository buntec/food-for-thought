use crate::{
    feeds::{FeedConfig, FeedSource, FetchError, Refresh, Scheduler, Skip, discover},
    http::HttpClient,
    storage::{Storage, StorageError},
};
use axum::{
    Extension, Json, Router,
    extract::Path,
    http::StatusCode as Status,
    response::{IntoResponse, Response},
    routing::{get, patch, post, put},
};
use rusqlite::params;
use serde::{Deserialize, Serialize};

mod entries;
#[cfg(test)]
mod tests;

pub(super) fn routes() -> Router {
    Router::new()
        .route("/feeds", get(feeds).post(add))
        .route("/feeds/{id}", put(edit).delete(remove))
        .route("/feeds/{id}/refresh", post(refresh))
        .route("/feeds/refresh", post(refresh_all))
        .route("/folders", get(folders).post(create))
        .route("/folders/{id}", put(rename).delete(delete_folder))
        .route("/folders/{id}/refresh", post(refresh_folder))
        .route("/entries", get(entries::list))
        .route("/entries/state", patch(entries::update))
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
        return (
            status,
            Json(ApiError {
                code: Code::InvalidRequest,
            }),
        )
            .into_response();
    }
    response
}

#[derive(Serialize, Clone, Copy, Debug)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
enum Code {
    InvalidRequest,
    InvalidUrl,
    NotFound,
    MethodNotAllowed,
    Conflict,
    NotFeed,
    FetchFailed,
    RateLimited,
    Gone,
    Busy,
    Changed,
    Disabled,
    Unsupported,
    Internal,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
struct ApiError {
    code: Code,
}

impl IntoResponse for Code {
    fn into_response(self) -> Response {
        let status = match self {
            Self::InvalidRequest | Self::InvalidUrl => Status::BAD_REQUEST,
            Self::NotFound => Status::NOT_FOUND,
            Self::MethodNotAllowed => Status::METHOD_NOT_ALLOWED,
            Self::Conflict | Self::Busy | Self::Changed | Self::Disabled => Status::CONFLICT,
            Self::NotFeed | Self::Unsupported => Status::UNPROCESSABLE_ENTITY,
            Self::Gone => Status::GONE,
            Self::RateLimited => Status::TOO_MANY_REQUESTS,
            Self::FetchFailed => Status::BAD_GATEWAY,
            Self::Internal => Status::INTERNAL_SERVER_ERROR,
        };
        (status, Json(ApiError { code: self })).into_response()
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
impl From<FetchError> for Code {
    fn from(err: FetchError) -> Self {
        match err {
            FetchError::NotFeed => Self::NotFeed,
            FetchError::Temporary(_) => Self::FetchFailed,
            FetchError::RateLimited { .. } => Self::RateLimited,
            FetchError::Gone(_) => Self::Gone,
        }
    }
}
type Reply<T> = Result<Json<T>, Code>;
type Db = Extension<Storage>;
type Http = Extension<HttpClient>;

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
struct Feed {
    id: i64,
    url: String,
    title: Option<String>,
    custom_title: Option<String>,
    site_url: Option<String>,
    folder_id: Option<i64>,
    unread: i64,
    last_error: Option<String>,
    last_success_at: Option<i64>,
    retry_after_until: Option<i64>,
    gone_at: Option<i64>,
}

async fn feeds(Extension(db): Db) -> Reply<Vec<Feed>> {
    const SQL: &str = "SELECT f.id,f.url,f.title,f.custom_title,f.site_url,f.folder_id,
        f.last_error,f.last_success_at,f.retry_after_until,f.gone_at,
        (SELECT count(*) FROM entry_state WHERE feed_id=f.id AND read_at IS NULL) AS unread
        FROM feeds f ORDER BY id";
    let rows = db
        .read(|db| {
            db.prepare(SQL)?
                .query_map([], |r| {
                    Ok(Feed {
                        id: r.get("id")?,
                        url: r.get("url")?,
                        title: r.get("title")?,
                        custom_title: r.get("custom_title")?,
                        site_url: r.get("site_url")?,
                        folder_id: r.get("folder_id")?,
                        unread: r.get("unread")?,
                        last_error: r.get("last_error")?,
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
}
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
struct Choice {
    url: String,
    title: Option<String>,
    error: Option<Code>,
}
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Subscription {
    Subscribed { id: i64, created: bool },
    Choices { choices: Vec<Choice> },
}

async fn add(
    Extension(db): Db,
    Extension(http): Http,
    Json(input): Json<AddFeed>,
) -> Reply<Subscription> {
    let input_url = input.url.trim();
    let mut url = if input_url.contains("://") {
        reqwest::Url::parse(input_url)
    } else {
        reqwest::Url::parse(&format!("https://{input_url}"))
    }
    .map_err(|_| Code::InvalidUrl)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(Code::InvalidUrl);
    }
    url.set_fragment(None);
    let config = FeedConfig::builtin(url.into());
    if let Some(id) = db.subscription_id(config.clone()).await? {
        return Ok(Json(Subscription::Subscribed { id, created: false }));
    }
    let mut candidates = discover(http, config).await?;
    if candidates.is_empty() {
        return Err(Code::NotFeed);
    }
    if candidates.len() == 1 {
        let c = candidates.pop().unwrap();
        let (id, created) = db
            .subscribe_in(c.config, c.result?, input.folder_id)
            .await?;
        return Ok(Json(Subscription::Subscribed { id, created }));
    }
    let choices = candidates
        .into_iter()
        .map(|c| Choice {
            url: c.config.url,
            title: c
                .result
                .as_ref()
                .ok()
                .and_then(|f| f.details.as_ref()?.title.clone()),
            error: c.result.err().map(Code::from),
        })
        .collect();
    Ok(Json(Subscription::Choices { choices }))
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
struct FeedSettings {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    custom_title: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    folder_id: Option<i64>,
}
fn changed(ok: bool) -> Result<Status, Code> {
    ok.then_some(Status::NO_CONTENT).ok_or(Code::NotFound)
}
async fn edit(
    Extension(db): Db,
    Path(id): Path<i64>,
    Json(settings): Json<FeedSettings>,
) -> Result<Status, Code> {
    let title = settings.custom_title.map(clean).transpose()?;
    changed(
        db.write(move |db| {
            db.execute(
                "UPDATE feeds SET custom_title=?,folder_id=? WHERE id=?",
                params![title, settings.folder_id, id],
            )
        })
        .await?
            > 0,
    )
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
    let s = s.trim();
    if s.is_empty() || s.contains('\0') {
        return Err(Code::InvalidRequest);
    }
    Ok(s.to_owned())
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
    let name = clean(input.name)?;
    changed(
        db.write(move |db| db.execute("UPDATE folders SET name=? WHERE id=?", params![name, id]))
            .await?
            > 0,
    )
}
async fn delete_folder(Extension(db): Db, Path(id): Path<i64>) -> Result<Status, Code> {
    changed(
        db.write(move |db| db.execute("DELETE FROM folders WHERE id=?", [id]))
            .await?
            > 0,
    )
}

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
struct RefreshResult {
    feed_id: i64,
    added: usize,
    error: Option<Code>,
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
        Refresh::Skipped(reason) => Some(match reason {
            Skip::Busy | Skip::Cancelled => Code::Busy,
            Skip::Missing => Code::NotFound,
            Skip::Gone => Code::Gone,
            Skip::Disabled => Code::Disabled,
            Skip::RetryAt(t) => {
                result.retry_at = Some(t);
                Code::RateLimited
            }
            Skip::Changed => Code::Changed,
            Skip::Unsupported => Code::Unsupported,
        }),
    };
    result
}
async fn refresh(
    Extension(db): Db,
    Extension(http): Http,
    Path(id): Path<i64>,
) -> Reply<RefreshResult> {
    let r = Scheduler::new(db, FeedSource::new(http))
        .refresh(id)
        .await?;
    if matches!(r, Refresh::Skipped(Skip::Missing)) {
        return Err(Code::NotFound);
    }
    Ok(Json(outcome(id, r)))
}
async fn refresh_all(Extension(db): Db, Extension(http): Http) -> Reply<Vec<RefreshResult>> {
    batch(db, http, None).await
}
async fn refresh_folder(
    Extension(db): Db,
    Extension(http): Http,
    Path(id): Path<i64>,
) -> Reply<Vec<RefreshResult>> {
    batch(db, http, Some(id)).await
}
async fn batch(db: Storage, http: HttpClient, folder: Option<i64>) -> Reply<Vec<RefreshResult>> {
    if let Some(id) = folder
        && !db.folders().await?.iter().any(|f| f.id == id)
    {
        return Err(Code::NotFound);
    }
    let feeds = db.feeds().await?;
    let scheduler = Scheduler::new(db, FeedSource::new(http));
    let mut results = Vec::new();
    for f in feeds {
        if folder.is_none() || folder == f.folder_id {
            results.push(outcome(f.id, scheduler.refresh_in_batch(f.id).await?))
        }
    }
    Ok(Json(results))
}
