//! Transform lists and the plugin inventory, as `fft transforms` and `fft plugin list`.
//! Plugin files themselves are only changed locally.
use super::{ApiError, Code, Db, Reply};
use crate::{
    feeds::{Scheduler, Transform, TransformError},
    plugins::PluginInfo,
    storage::StorageError,
};
use axum::{Extension, Json, extract::Path, http::StatusCode as Status};
use serde_json::value::RawValue;

pub(super) async fn global(Extension(db): Db) -> Reply<Vec<Transform>> {
    Ok(Json(db.transforms(None).await?))
}

pub(super) async fn feed(Extension(db): Db, Path(id): Path<i64>) -> Reply<Vec<Transform>> {
    Ok(Json(db.transforms(Some(id)).await?))
}

pub(super) async fn replace_global(
    db: Db,
    scheduler: Extension<Scheduler>,
    Json(list): Json<Box<RawValue>>,
) -> Result<Status, ApiError> {
    replace(db, scheduler, None, &list).await
}

pub(super) async fn replace_feed(
    db: Db,
    scheduler: Extension<Scheduler>,
    Path(id): Path<i64>,
    Json(list): Json<Box<RawValue>>,
) -> Result<Status, ApiError> {
    replace(db, scheduler, Some(id), &list).await
}

/// The raw body keeps repeated fields, which are errors as in the CLI.
async fn replace(
    Extension(db): Db,
    Extension(scheduler): Extension<Scheduler>,
    feed: Option<i64>,
    list: &RawValue,
) -> Result<Status, ApiError> {
    db.assign_transforms(scheduler.plugin_files(), feed, list.get())
        .await
        .map_err(|error| match error {
            TransformError::Invalid(message) => ApiError {
                message,
                ..Code::InvalidRequest.into()
            },
            TransformError::Storage(error) => error.into(),
        })?;
    Ok(Status::NO_CONTENT)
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
