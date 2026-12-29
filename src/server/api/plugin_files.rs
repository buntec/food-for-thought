//! The CLI and reader confirm the same review. Only the CLI accepts a path.
use super::{ApiError, Code, Db, Http, object};
use crate::{
    feeds::{FetchError, Scheduler, TemporaryError},
    http::HttpError,
    plugins::{Confirmation, Inspection, InstallError, Plugins},
    storage::StorageError,
};
use axum::{Extension, Json, http::StatusCode as Status};
use serde::Deserialize;
use serde_json::value::RawValue;

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub(super) enum InspectRequest {
    Source(String),
    Url(String),
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(super) struct CheckUpdateRequest {
    name: String,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(super) struct InstallRequest {
    candidate: Confirmation,
    #[serde(default)]
    #[cfg_attr(test, ts(optional, as = "Option<bool>"))]
    overwrite: bool,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(super) struct RemoveRequest {
    name: String,
    version: String,
}

fn files(scheduler: &Scheduler) -> Result<&Plugins, StorageError> {
    scheduler.plugin_files().ok_or(StorageError::MissingRuntime)
}

pub(super) async fn inspect(
    Extension(db): Db,
    Extension(scheduler): Extension<Scheduler>,
    Extension(http): Http,
    Json(body): Json<Box<RawValue>>,
) -> Result<Json<Inspection>, ApiError> {
    let plugins = files(&scheduler)?;
    Ok(Json(match object(&body)? {
        InspectRequest::Source(source) => plugins.inspect(&db, source.as_bytes()).await?,
        InspectRequest::Url(url) => plugins.inspect_url(&db, &http, &url).await?,
    }))
}

pub(super) async fn check_update(
    Extension(db): Db,
    Extension(scheduler): Extension<Scheduler>,
    Extension(http): Http,
    Json(body): Json<Box<RawValue>>,
) -> Result<Json<Inspection>, ApiError> {
    let input: CheckUpdateRequest = object(&body)?;
    Ok(Json(
        files(&scheduler)?
            .check_update(&db, &http, &input.name)
            .await?,
    ))
}

pub(super) async fn install(
    Extension(db): Db,
    Extension(scheduler): Extension<Scheduler>,
    Json(body): Json<Box<RawValue>>,
) -> Result<Status, ApiError> {
    let input: InstallRequest = object(&body)?;
    files(&scheduler)?
        .install(&db, input.candidate, input.overwrite)
        .await?;
    Ok(Status::NO_CONTENT)
}

pub(super) async fn remove(
    Extension(db): Db,
    Extension(scheduler): Extension<Scheduler>,
    Json(body): Json<Box<RawValue>>,
) -> Result<Status, ApiError> {
    let input: RemoveRequest = object(&body)?;
    files(&scheduler)?
        .remove(&db, &input.name, &input.version)
        .await?;
    Ok(Status::NO_CONTENT)
}

impl From<InstallError> for ApiError {
    fn from(error: InstallError) -> Self {
        let code = match error {
            InstallError::Stale | InstallError::Blocked(_) | InstallError::InUse { .. } => {
                Code::Conflict
            }
            InstallError::Overwrite => {
                return Self {
                    message: "Confirm replacement of the unmanaged or edited plugin file".into(),
                    ..Code::Conflict.into()
                };
            }
            InstallError::Invalid(_) => Code::InvalidRequest,
            InstallError::Http(HttpError::InvalidUrl) => Code::InvalidUrl,
            InstallError::Http(e) => {
                return FetchError::Temporary(TemporaryError::Transport(e)).into();
            }
            InstallError::Download { status, rate_limit } => {
                return Self {
                    code: Code::FetchFailed,
                    message: error.to_string(),
                    ..FetchError::http_status(status, rate_limit).into()
                };
            }
            InstallError::Storage(e) => return e.into(),
            InstallError::Io(_) | InstallError::Source { .. } => {
                tracing::error!(%error, "plugin file operation failed");
                Code::Internal
            }
        };
        Self {
            message: error.to_string(),
            uses: match error {
                InstallError::InUse { uses, .. } => Some(uses),
                _ => None,
            },
            ..code.into()
        }
    }
}
