//! Transform assignments, plugin inventory and explicit stored article extraction.
use super::{ApiError, Code, Db, Reply};
use crate::{
    feeds::{
        ExtractFields, Scheduler, Transform, TransformError,
        fields::extract::{ExtractionError, ExtractionPage},
    },
    plugins::PluginInfo,
    storage::StorageError,
};
use axum::{Extension, Json, extract::Path, http::StatusCode as Status};

pub(super) async fn global(Extension(db): Db) -> Reply<Vec<Transform>> {
    Ok(Json(db.transforms(None).await?))
}

pub(super) async fn feed(Extension(db): Db, Path(id): Path<i64>) -> Reply<Vec<Transform>> {
    Ok(Json(db.transforms(Some(id)).await?))
}

pub(super) async fn replace_global(
    db: Db,
    scheduler: Extension<Scheduler>,
    list: String,
) -> Result<Status, ApiError> {
    replace(db, scheduler, None, &list).await
}

pub(super) async fn replace_feed(
    db: Db,
    scheduler: Extension<Scheduler>,
    Path(id): Path<i64>,
    list: String,
) -> Result<Status, ApiError> {
    replace(db, scheduler, Some(id), &list).await
}

/// The core parses the body as the CLI's `--set`, so that malformed JSON and
/// repeated fields get the same messages.
async fn replace(
    Extension(db): Db,
    Extension(scheduler): Extension<Scheduler>,
    feed: Option<i64>,
    list: &str,
) -> Result<Status, ApiError> {
    db.assign_transforms(scheduler.plugin_files(), feed, list)
        .await?;
    Ok(Status::NO_CONTENT)
}

impl From<TransformError> for ApiError {
    fn from(error: TransformError) -> Self {
        match error {
            TransformError::Conflict => ApiError {
                message: error.to_string(),
                ..Code::Conflict.into()
            },
            TransformError::Invalid(message) => ApiError {
                message,
                ..Code::InvalidRequest.into()
            },
            TransformError::Storage(error) => error.into(),
        }
    }
}

pub(super) async fn list(
    Extension(db): Db,
    Extension(scheduler): Extension<Scheduler>,
) -> Reply<Vec<PluginInfo>> {
    let plugins = scheduler
        .plugin_files()
        .ok_or(StorageError::MissingRuntime)?;
    let library = db.plugin_assignments().await?;
    plugins.inventory(library).await.map(Json).map_err(|error| {
        tracing::error!(%error, "cannot read the plugin directory");
        Code::Internal
    })
}

#[derive(serde::Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(super) struct ExtractionRequest {
    plugin: String,
    #[cfg_attr(test, ts(optional))]
    limit: Option<u32>,
    #[cfg_attr(test, ts(optional))]
    before: Option<i64>,
    #[serde(default)]
    #[cfg_attr(test, ts(optional, as = "Option<bool>"))]
    apply: bool,
    #[cfg_attr(test, ts(optional))]
    token: Option<String>,
}

impl From<ExtractionError> for ApiError {
    fn from(error: ExtractionError) -> Self {
        let code = match error {
            ExtractionError::Storage(e) => return e.into(),
            ExtractionError::Invalid(_) => Code::InvalidRequest,
            ExtractionError::Changed => Code::Conflict,
            ExtractionError::WorkerUnavailable => Code::Busy,
        };
        Self {
            message: error.to_string(),
            ..code.into()
        }
    }
}

pub(super) static EXTRACTION: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

pub(super) async fn extract(
    Extension(db): Db,
    Extension(scheduler): Extension<Scheduler>,
    Path(feed_id): Path<i64>,
    Json(body): Json<Box<serde_json::value::RawValue>>,
) -> Result<Json<ExtractionPage>, ApiError> {
    // Serde also accepts positional arrays for structs. Only a named
    // "apply": true in an object may authorize a write.
    if !body.get().starts_with('{') {
        return Err(Code::InvalidRequest.into());
    }
    let input: ExtractionRequest =
        serde_json::from_str(body.get()).map_err(|_| Code::InvalidRequest)?;
    let request = ExtractFields {
        feed_id,
        plugin: input.plugin,
        limit: input.limit.unwrap_or(5),
        apply: input.apply,
        before: input.before,
    };
    if !(1..=10).contains(&request.limit) || request.before.is_some_and(|id| id <= 0) {
        return Err(ExtractionError::Invalid(
            "expected a limit of 1–10 and a positive cursor".into(),
        )
        .into());
    }
    let plugins = scheduler
        .plugin_files()
        .ok_or(StorageError::MissingRuntime)?;
    // At most one extraction worker across listeners. Keep the worker future
    // in the handler so cancellation drops the child and any queued permit.
    let evaluation = tokio::time::timeout(std::time::Duration::from_secs(25), async {
        let _permit = EXTRACTION.acquire().await.unwrap();
        request.review(&db, plugins, input.token.as_deref()).await
    });
    let pending = tokio::select! {
        biased;
        _ = scheduler.cancelled() => return Err(ApiError {
            message: "Server shutting down. Retry this page.".into(),
            ..Code::Busy.into()
        }),
        result = evaluation => result.map_err(|_| ApiError {
            message: "Field extraction timed out. Retry this page.".into(),
            ..Code::Busy.into()
        })??,
    };
    Ok(Json(pending.finish(&db).await?))
}
