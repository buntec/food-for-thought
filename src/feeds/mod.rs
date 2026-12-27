//! Feed ingestion. All dates are Unix seconds.
mod css;
pub use css::{CssSelectors, SelectorError, SelectorField};
pub(crate) mod fields;
pub use fields::extract::{ExtractFields, Extraction, ExtractionReport};
pub use fields::{FieldDefinition, FieldType, FieldValue};
mod folders;
use folders::ensure_folder;
pub use folders::{Folder, FolderSummary};
pub mod opml;
mod subscriptions;
pub use subscriptions::{EntrySummary, FeedSummary, FeedUrlError};
mod discovery;
pub use discovery::{Candidate, Discovery, DiscoveryError, discover};
mod address;
pub use address::{AddressChange, AddressError, Addresses, find_address};
mod source_config;
pub use source_config::{
    ConfigChange, ConfigError, Configs, SourceSettings, find_config, subscribe_plugin,
};
pub(crate) mod transform;
pub use transform::{Transform, TransformError};
pub(crate) mod plugin;
pub mod preview;
pub use plugin::PluginSource;
mod builtin;
pub use builtin::{FeedSource, FetchError, TemporaryError};
mod identity;
pub(crate) use identity::digest_hex;
mod problem;
pub use problem::Problem;
pub mod query;
mod scheduler;
pub(crate) mod state;
pub(crate) use scheduler::store_interval;
pub use scheduler::{DEFAULT_INTERVAL, Refresh, Scheduler, Skip};
mod settings;
pub use settings::{FeedChange, FeedChangeError, FeedSettings, clean_name};
pub use state::{EntryFilter, MarkRead, StateChange};
#[cfg(test)]
mod tests;

use crate::storage::{Storage, StorageError};
use rusqlite::{Row, params};
use serde_json::Value;
use std::collections::BTreeMap;
use std::pin::Pin;

/// How many entries of one response to use, in the publisher's order, which usually
/// starts with the newest. Storing them keeps everything else waiting.
pub(crate) const MAX_ENTRIES: usize = 5_000;

#[derive(Debug, Clone, PartialEq)]
pub struct FeedConfig {
    pub url: String,
    pub source: String,
    pub config: Value,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct FetchState {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub source_state: Value,
}

#[derive(Debug, Default, Clone, PartialEq, serde::Serialize)]
pub struct FeedDetails {
    pub title: Option<String>,
    pub site_url: Option<String>,
    /// Images the feed names for itself, best first. Not part of exports or digests.
    #[serde(skip)]
    pub icon_urls: Vec<String>,
}

#[derive(Debug)]
pub struct Feed {
    pub id: i64,
    pub config: FeedConfig,
    pub folder_id: Option<i64>,
    pub details: FeedDetails,
    pub state: FetchState,
    pub fetch_interval_seconds: Option<u32>,
    pub retry_after_until: Option<i64>,
    pub gone_at: Option<i64>,
    pub next_fetch_at: Option<i64>,
    pub last_success_at: Option<i64>,
    pub error_count: i64,
    pub last_error: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq, serde::Serialize)]
pub struct Entry {
    /// Only an explicit publisher ID. Leave missing IDs to the host.
    pub source_id: Option<String>,
    pub url: Option<String>,
    pub title: Option<String>,
    pub author: Option<String>,
    pub published_at: Option<i64>,
    pub updated_at: Option<i64>,
    /// Original, potentially unsafe HTML.
    pub content: Option<String>,
    /// Validated contributions by plugin-qualified key. Preserve old publisher hashes when empty.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, FieldValue>,
}

#[derive(Debug, Default)]
pub struct FetchResult {
    /// Qualified declarations, including fields omitted by every entry.
    pub field_definitions: BTreeMap<String, FieldDefinition>,
    pub entries: Vec<Entry>,
    /// None preserves the previous details (e.g. HTTP 304).
    pub details: Option<FeedDetails>,
    pub permanent_url: Option<String>,
    /// Complete replacement, including any validators to retain.
    pub state: FetchState,
    /// The source had more entries than fft uses. Absence from it means nothing.
    pub truncated: bool,
}

pub type FetchFuture<'a, E> = Pin<Box<dyn Future<Output = Result<FetchResult, E>> + Send + 'a>>;

/// Host adapters own their HTTP client or plugin runtime. Fetch outside the writer.
pub trait Source: Send + Sync {
    type Error;
    fn fetch<'a>(
        &'a self,
        config: &'a FeedConfig,
        state: &'a FetchState,
    ) -> FetchFuture<'a, Self::Error>;
}

/// Decode stored JSON. Keeps every object key literal, including serde_json's
/// private number marker, which a plugin's options may contain as an ordinary key.
pub(crate) fn decode(text: &str) -> serde_json::Result<Value> {
    serde_json::from_str::<crate::plugins::json::Data>(text).map(|data| data.0)
}

fn json(row: &Row<'_>, name: &str) -> rusqlite::Result<Value> {
    let index = row.as_ref().column_index(name)?;
    decode(&row.get::<_, String>(index)?).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(e))
    })
}

pub(crate) fn strings(row: &Row<'_>, name: &str) -> rusqlite::Result<Vec<String>> {
    let Value::Array(values) = json(row, name)? else {
        return Ok(Vec::new());
    };
    Ok(values
        .iter()
        .filter_map(|value| value.as_str().map(String::from))
        .collect())
}

fn feed(row: &Row<'_>) -> rusqlite::Result<Feed> {
    Ok(Feed {
        id: row.get("id")?,
        folder_id: row.get("folder_id")?,
        config: FeedConfig {
            url: row.get("url")?,
            source: row.get("source")?,
            config: json(row, "config")?,
        },
        details: FeedDetails {
            title: row.get("title")?,
            site_url: row.get("site_url")?,
            icon_urls: strings(row, "icon_urls")?,
        },
        state: FetchState {
            etag: row.get("etag")?,
            last_modified: row.get("last_modified")?,
            source_state: json(row, "source_state")?,
        },
        fetch_interval_seconds: row.get("fetch_interval_seconds")?,
        retry_after_until: row.get("retry_after_until")?,
        gone_at: row.get("gone_at")?,
        next_fetch_at: row.get("next_fetch_at")?,
        last_success_at: row.get("last_success_at")?,
        error_count: row.get("error_count")?,
        last_error: row.get("last_error")?,
    })
}

#[derive(Debug, PartialEq)]
pub struct StoredEntry {
    pub fields: BTreeMap<String, FieldValue>,
    pub id: i64,
    pub url: Option<String>,
    pub title: Option<String>,
    pub author: Option<String>,
    pub published_at: Option<i64>,
    pub updated_at: Option<i64>,
    pub content: Option<String>,
    pub fetched_at: i64,
    pub read_at: Option<i64>,
    pub starred_at: Option<i64>,
}

impl Storage {
    pub async fn entries(&self, feed_id: i64) -> Result<Vec<StoredEntry>, StorageError> {
        self.read(move |db| {
            let tx = db.unchecked_transaction()?;
            let mut entries = tx
                .prepare(
                    "SELECT e.*,s.read_at,s.starred_at FROM entries e
            JOIN entry_state s ON s.entry_id=e.id WHERE e.feed_id=? ORDER BY e.id",
                )?
                .query_map([feed_id], |row| {
                    Ok(StoredEntry {
                        fields: BTreeMap::new(),
                        id: row.get("id")?,
                        url: row.get("url")?,
                        title: row.get("title")?,
                        author: row.get("author")?,
                        published_at: row.get("published_at")?,
                        updated_at: row.get("updated_at")?,
                        content: row.get("content")?,
                        fetched_at: row.get("fetched_at")?,
                        read_at: row.get("read_at")?,
                        starred_at: row.get("starred_at")?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let ids = entries.iter().map(|e| e.id).collect::<Vec<_>>();
            let mut fields = fields::values(&tx, &ids)?;
            for entry in &mut entries {
                entry.fields = fields.remove(&entry.id).unwrap_or_default();
            }
            Ok(entries)
        })
        .await
    }

    pub async fn add_feed(
        &self,
        config: FeedConfig,
        folder: Option<i64>,
    ) -> Result<i64, StorageError> {
        self.write(move |db| {
            db.query_row(
                "INSERT INTO feeds(url,source,config,folder_id) VALUES(?,?,?,?) RETURNING id",
                params![config.url, config.source, config.config.to_string(), folder],
                |row| row.get(0),
            )
        })
        .await
    }

    /// Enumerate a batch without decoding source state before taking each lock.
    pub async fn feed_ids(&self) -> Result<Vec<i64>, StorageError> {
        self.read(|db| {
            db.prepare("SELECT id FROM feeds ORDER BY id")?
                .query_map([], |row| row.get(0))?
                .collect()
        })
        .await
    }

    pub async fn feeds(&self) -> Result<Vec<Feed>, StorageError> {
        self.read(|db| {
            db.prepare("SELECT * FROM feeds ORDER BY id")?
                .query_map([], feed)?
                .collect()
        })
        .await
    }

    pub async fn feed(&self, id: i64) -> Result<Feed, StorageError> {
        self.read(move |db| db.query_row("SELECT * FROM feeds WHERE id=?", [id], feed))
            .await
    }

    pub async fn remove_feed(&self, id: i64) -> Result<bool, StorageError> {
        self.write(move |db| Ok(db.execute("DELETE FROM feeds WHERE id=?", [id])? != 0))
            .await
    }

    #[cfg(test)]
    pub(crate) async fn store_fetch(
        &self,
        id: i64,
        result: FetchResult,
    ) -> Result<usize, StorageError> {
        let result = transform::prepare(self, Some(id), "", result, None).await?;
        self.write(move |db| {
            let tx = db.transaction()?;
            let now = tx.query_row("SELECT unixepoch()", [], |row| row.get(0))?;
            let added = store_success(&tx, id, result, now, scheduler::DEFAULT_INTERVAL)?;
            tx.commit()?;
            Ok(added)
        })
        .await
    }
}

fn store_success(
    tx: &rusqlite::Transaction<'_>,
    id: i64,
    batch: transform::Batch,
    now: i64,
    default_interval: u32,
) -> rusqlite::Result<usize> {
    let result = &batch.result;
    let state = &result.state;
    let n = tx.execute(
        "UPDATE feeds SET etag=?, last_modified=?, source_state=?,
                last_success_at=?4, error_count=0, last_error=NULL, gone_at=NULL, retry_after_until=NULL,
                next_fetch_at=?4 + coalesce(fetch_interval_seconds, ?5) WHERE id=?6",
        params![
            state.etag,
            state.last_modified,
            state.source_state.to_string(),
            now,
            default_interval,
            id
        ],
    )?;
    if n == 0 {
        return Err(rusqlite::Error::QueryReturnedNoRows);
    }
    if let Some(url) = &result.permanent_url {
        // Keep both subscriptions when the redirect target is already taken.
        tx.execute(
            "UPDATE feeds SET url=?1 WHERE id=?2 AND NOT EXISTS (
                    SELECT 1 FROM feeds other WHERE other.url=?1 AND other.source=feeds.source
                    AND other.config=feeds.config)",
            (url, id),
        )?;
    }
    if let Some(details) = &result.details {
        tx.execute(
            "UPDATE feeds SET title=?,site_url=?,icon_urls=?,generation=generation+? WHERE id=?",
            params![
                details.title,
                details.site_url,
                Value::from(details.icon_urls.clone()).to_string(),
                !result.entries.is_empty() && !result.truncated,
                id
            ],
        )?;
    }
    let truncated = result.truncated;
    let added = batch.store(tx, id)?;
    // Keep this under the refresh lock so a prune cannot invalidate an
    // in-flight transform plan. A 304 can drain a backlog but never ages it.
    if truncated {
        return Ok(added);
    }
    tx.execute(
        "DELETE FROM entry_identities WHERE id IN (
            SELECT id FROM entry_identities WHERE feed_id=?1
            AND last_seen_at <= unixepoch()-30*86400
            AND last_seen <= (SELECT generation-2 FROM feeds WHERE id=?1)
            LIMIT 64)",
        [id],
    )?;
    Ok(added)
}
