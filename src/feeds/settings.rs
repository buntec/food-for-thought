//! Settings of a subscription that the reader and the CLI both change.
use super::Scheduler;
use crate::storage::{Storage, StorageError};
use rusqlite::{OptionalExtension, params};
use std::num::NonZeroU32;

/// What to change about a subscription. `None` leaves a setting as it is.
#[derive(Debug, Default, Clone)]
pub struct FeedChange {
    /// `Some(None)` goes back to the publisher's title.
    pub custom_title: Option<Option<String>>,
    /// `Some(None)` takes the feed out of its folder.
    pub folder_id: Option<Option<i64>>,
    /// `Some(None)` goes back to the default interval.
    pub fetch_interval_seconds: Option<Option<NonZeroU32>>,
}

/// A feed's settings as the change left them, read in the same transaction.
#[derive(Debug, Clone, PartialEq)]
pub struct FeedSettings {
    pub id: i64,
    pub url: String,
    /// The publisher's title.
    pub title: Option<String>,
    pub custom_title: Option<String>,
    pub folder_id: Option<i64>,
    /// None uses the default interval.
    pub fetch_interval_seconds: Option<u32>,
}

#[derive(Debug, thiserror::Error)]
pub enum FeedChangeError {
    #[error("unknown feed {0}")]
    UnknownFeed(i64),
    #[error("unknown folder {0}")]
    UnknownFolder(i64),
    #[error("names cannot be blank or contain NUL characters")]
    InvalidName,
    #[error(transparent)]
    Storage(#[from] StorageError),
}

/// Trim a name the user gave to a feed or folder. Blank names and NUL are invalid.
pub fn clean_name(name: &str) -> Option<String> {
    let name = name.trim();
    (!name.is_empty() && !name.contains('\0')).then(|| name.to_owned())
}

impl Storage {
    /// Change a feed's settings together, with the scheduler's default interval.
    /// A new interval applies at once to healthy feeds and keeps retry deadlines.
    pub async fn change_feed(
        &self,
        id: i64,
        change: FeedChange,
    ) -> Result<FeedSettings, FeedChangeError> {
        self.change_feed_with(id, change, super::scheduler::DEFAULT_INTERVAL)
            .await
    }

    pub(super) async fn change_feed_with(
        &self,
        id: i64,
        mut change: FeedChange,
        default_interval: u32,
    ) -> Result<FeedSettings, FeedChangeError> {
        if let Some(Some(title)) = &change.custom_title {
            let title = clean_name(title).ok_or(FeedChangeError::InvalidName)?;
            change.custom_title = Some(Some(title));
        }
        self.write(move |db| {
            let tx = db.transaction()?;
            let exists = tx
                .query_row("SELECT 1 FROM feeds WHERE id=?", [id], |_| Ok(()))
                .optional()?
                .is_some();
            if !exists {
                return Ok(Err(FeedChangeError::UnknownFeed(id)));
            }
            if let Some(Some(folder)) = change.folder_id
                && !super::folders::folder_exists(&tx, folder)?
            {
                return Ok(Err(FeedChangeError::UnknownFolder(folder)));
            }
            if let Some(title) = change.custom_title {
                tx.execute(
                    "UPDATE feeds SET custom_title=? WHERE id=?",
                    params![title, id],
                )?;
            }
            if let Some(folder) = change.folder_id {
                tx.execute(
                    "UPDATE feeds SET folder_id=? WHERE id=?",
                    params![folder, id],
                )?;
            }
            if let Some(seconds) = change.fetch_interval_seconds {
                super::store_interval(&tx, id, seconds, default_interval)?;
            }
            let settings = tx.query_row(
                "SELECT url,title,custom_title,folder_id,fetch_interval_seconds
                 FROM feeds WHERE id=?",
                [id],
                |row| {
                    Ok(FeedSettings {
                        id,
                        url: row.get(0)?,
                        title: row.get(1)?,
                        custom_title: row.get(2)?,
                        folder_id: row.get(3)?,
                        fetch_interval_seconds: row.get(4)?,
                    })
                },
            )?;
            tx.commit()?;
            Ok(Ok(settings))
        })
        .await?
    }
}

impl Scheduler {
    /// Like [`Storage::change_feed`], with this scheduler's default interval.
    pub async fn change_feed(
        &self,
        id: i64,
        change: FeedChange,
    ) -> Result<FeedSettings, FeedChangeError> {
        self.db
            .change_feed_with(id, change, self.default_interval())
            .await
    }
}
