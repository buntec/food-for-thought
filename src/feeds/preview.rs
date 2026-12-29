//! Read-only inputs for plugin development. Never start a writer or migrate.
use super::{Entry, PluginSource, json};
use crate::{
    http::HttpClient,
    plugins::{Host, Plugins, Trial},
    storage::{DATABASE, Storage, StorageError, require_current_schema},
};
use rusqlite::{Connection, OpenFlags};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

impl PluginSource {
    pub fn trial(plugins: Plugins, http: HttpClient, state: Arc<Mutex<Trial>>) -> Self {
        Self {
            plugins,
            host: Host::trial(http, state),
        }
    }
}

fn open(dir: &Path) -> Result<Connection, StorageError> {
    let path = dir.join(DATABASE);
    if !path.try_exists()? {
        return Err(StorageError::NoLibrary);
    }
    Ok(Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?)
}

/// A source subscription or a transform assignment of one plugin.
#[derive(serde::Serialize)]
pub struct Assignment {
    pub name: String,
    pub feed: Option<i64>,
    pub url: Option<String>,
    pub source: bool,
    pub config: serde_json::Value,
}

#[derive(Default)]
pub struct Inventory {
    /// Ordered by plugin name, then feed, with global transforms first.
    pub assignments: Vec<Assignment>,
    /// Feeds whose last refresh failed, with the error.
    pub errors: Vec<(i64, String)>,
}

/// Read-only, without migrating, so that `fft plugin list` works on any library.
pub fn inventory(dir: &Path) -> Result<Inventory, StorageError> {
    let conn = match open(dir) {
        Err(StorageError::NoLibrary) => return Ok(Inventory::default()),
        result => result?,
    };
    let db = conn.unchecked_transaction()?;
    require_current_schema(&db)?;
    Ok(assignments(&db)?)
}

fn assignments(db: &Connection) -> rusqlite::Result<Inventory> {
    let errors = db
        .prepare("SELECT id,last_error FROM feeds WHERE last_error IS NOT NULL ORDER BY id")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let assignments = plugin_uses(db, None)?;
    Ok(Inventory {
        assignments,
        errors,
    })
}

impl Storage {
    /// Plugin assignments and feed errors, read in one transaction.
    pub async fn plugin_assignments(&self) -> Result<Inventory, StorageError> {
        self.read(|db| {
            let tx = db.unchecked_transaction()?;
            assignments(&tx)
        })
        .await
    }
}

pub fn sample(dir: &Path, feed: i64) -> Result<(String, Vec<Entry>), StorageError> {
    let db = open(dir)?;
    let tx = db.unchecked_transaction()?;
    require_current_schema(&tx)?;
    let url = tx.query_row("SELECT url FROM feeds WHERE id=?", [feed], |r| r.get(0))?;
    let entries = tx
        .prepare(&format!("{STORED} WHERE e.feed_id=? ORDER BY e.id"))?
        .query_map([feed], stored_entry)?
        .collect::<rusqlite::Result<_>>()?;
    Ok((url, entries))
}

/// Only the latest remembered publisher ID is available for a stored article.
pub(super) const STORED: &str = "SELECT e.*,i.publisher_hash,
    (SELECT key FROM entry_keys WHERE entry_id=e.id AND key GLOB 'id:*'
     ORDER BY seen DESC,key LIMIT 1) AS source_key
    FROM entries e JOIN entry_identities i ON i.id=e.id";

pub(super) fn stored_entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    // SQLite's text substr stops at an embedded NUL, which publisher IDs can contain.
    let key: Option<String> = r.get("source_key")?;
    Ok(Entry {
        source_id: key.and_then(|key| key.strip_prefix("id:").map(str::to_owned)),
        url: r.get("url")?,
        title: r.get("title")?,
        author: r.get("author")?,
        published_at: r.get("published_at")?,
        updated_at: r.get("updated_at")?,
        content: r.get("content")?,
        fields: Default::default(),
    })
}

pub(crate) fn plugin_uses(
    db: &Connection,
    name: Option<&str>,
) -> rusqlite::Result<Vec<Assignment>> {
    db
        .prepare(
            "SELECT substr(source,8), id, url, 1, config, 0 position
        FROM feeds WHERE source GLOB 'plugin:*' AND (?1 IS NULL OR source='plugin:'||?1)
        UNION ALL SELECT t.name,t.feed_id,f.url,0,t.config,t.position
        FROM transforms t LEFT JOIN feeds f ON t.feed_id=f.id WHERE ?1 IS NULL OR t.name=?1 ORDER BY 1,2,4,6",
        )?
        .query_map([name], |r| {
            Ok(Assignment {
                name: r.get(0)?,
                feed: r.get(1)?,
                url: r.get(2)?,
                source: r.get(3)?,
                config: json(r, "config")?,
            })
        })?
        .collect()
}
