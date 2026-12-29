//! Transform lists and the plugin inventory, as `fft transforms` and `fft plugin list`.
//! Loading a file runs its top level in the sandbox for the declaration, never a hook.
//! Plugin files themselves are only created, changed and tested locally.
use super::{ApiError, Code, Db, Reply};
use crate::{
    feeds::{Scheduler, Transform, TransformError},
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
