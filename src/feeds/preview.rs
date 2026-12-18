//! Read-only inputs for plugin development. Never start a writer or migrate.
use super::{Entry, PluginSource, json};
use crate::{
    http::HttpClient,
    plugins::{Host, Plugins, Trial},
    storage::DATABASE,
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

fn open(dir: &Path) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(dir.join(DATABASE), OpenFlags::SQLITE_OPEN_READ_ONLY)
}

pub struct Assignment {
    pub name: String,
    pub feed: Option<i64>,
    pub url: Option<String>,
    pub source: bool,
    pub config: serde_json::Value,
}

#[derive(Default)]
pub struct Inventory {
    pub assignments: Vec<Assignment>,
    pub errors: Vec<(i64, String)>,
}

pub fn inventory(dir: &Path) -> Result<Inventory, crate::storage::StorageError> {
    if !dir.join(DATABASE).try_exists()? {
        return Ok(Inventory::default());
    }
    let conn = open(dir)?;
    let db = conn.unchecked_transaction()?;
    let errors = db
        .prepare("SELECT id,last_error FROM feeds WHERE last_error IS NOT NULL ORDER BY id")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let assignments = db
        .prepare(
            "SELECT substr(source,8), id, url, 1, config
        FROM feeds WHERE source GLOB 'plugin:*'
        UNION ALL SELECT t.name,t.feed_id,f.url,0,t.config
        FROM transforms t LEFT JOIN feeds f ON t.feed_id=f.id ORDER BY 1,2",
        )?
        .query_map([], |r| {
            Ok(Assignment {
                name: r.get(0)?,
                feed: r.get(1)?,
                url: r.get(2)?,
                source: r.get(3)?,
                config: json(r, "config")?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Inventory {
        assignments,
        errors,
    })
}

pub fn sample(dir: &Path, feed: i64) -> rusqlite::Result<(String, Vec<Entry>)> {
    let db = open(dir)?;
    let tx = db.unchecked_transaction()?;
    let url = tx.query_row("SELECT url FROM feeds WHERE id=?", [feed], |r| r.get(0))?;
    let entries = tx
        .prepare(
            "SELECT e.*,
        (SELECT substr(key,4) FROM entry_keys WHERE entry_id=e.id AND key GLOB 'id:*'
         ORDER BY seen DESC,key LIMIT 1) AS source_id
        FROM entries e WHERE feed_id=? ORDER BY id",
        )?
        .query_map([feed], |r| {
            Ok(Entry {
                source_id: r.get("source_id")?,
                url: r.get("url")?,
                title: r.get("title")?,
                author: r.get("author")?,
                published_at: r.get("published_at")?,
                updated_at: r.get("updated_at")?,
                content: r.get("content")?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok((url, entries))
}
