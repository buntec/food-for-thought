//! Manual edits and transform contributions share one visible tag per entry.
use crate::storage::{Storage, StorageError};
use rusqlite::{OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Tag {
    pub id: i64,
    pub name: String,
    pub count: i64,
}

#[derive(Deserialize, clap::Subcommand)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum TagChange {
    /// Add a tag by name to one or more entry IDs
    Add {
        name: String,
        #[arg(required = true)]
        ids: Vec<i64>,
    },
    /// Remove a tag by name from one or more entry IDs
    Remove {
        name: String,
        #[arg(required = true)]
        ids: Vec<i64>,
    },
    /// Rename a tag by ID
    Rename { id: i64, name: String },
    /// Merge a tag into another tag by ID
    Merge { id: i64, into: i64 },
    /// Delete a tag by ID from the library
    Delete { id: i64 },
}

impl TagChange {
    pub fn valid(&self) -> bool {
        let valid_name = |s: &str| !s.trim().is_empty() && !s.contains('\0');
        match self {
            Self::Add { name, ids } | Self::Remove { name, ids } => {
                valid_name(name) && (1..=1000).contains(&ids.len())
            }
            Self::Rename { name, .. } => valid_name(name),
            Self::Merge { id, into } => id != into,
            Self::Delete { .. } => true,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TagError {
    #[error("unknown tag {0}")]
    UnknownTag(String),
    #[error("unknown entry {0}")]
    UnknownEntry(i64),
    #[error("a tag named {0} already exists")]
    Duplicate(String),
    #[error(transparent)]
    Storage(#[from] StorageError),
}

impl From<rusqlite::Error> for TagError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Storage(StorageError::Sql(error))
    }
}

impl Storage {
    pub async fn tags(&self) -> Result<Vec<Tag>, StorageError> {
        self.read(|db| {
            db.prepare(
                "SELECT t.id,t.name,count(DISTINCT et.entry_id)
            FROM tags t LEFT JOIN entry_tags et ON t.id=et.tag_id GROUP BY t.id ORDER BY t.name",
            )?
            .query_map([], |r| {
                Ok(Tag {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    count: r.get(2)?,
                })
            })?
            .collect()
        })
        .await
    }

    pub async fn change_tags(&self, change: TagChange) -> Result<(), TagError> {
        self.write(move |db| {
            if !change.valid() {
                return Err(rusqlite::Error::InvalidQuery);
            }
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let result = apply(&tx, change);
            if result.is_ok() {
                tx.commit()?;
            }
            Ok(result)
        })
        .await?
    }
}

fn apply(tx: &rusqlite::Transaction<'_>, change: TagChange) -> Result<(), TagError> {
    use TagChange::*;
    let add = matches!(change, Add { .. });
    match change {
        Add { name, ids } | Remove { name, ids } => {
            let name = name.trim();
            if add {
                tx.execute(
                    "INSERT INTO tags(name) VALUES(?) ON CONFLICT DO NOTHING",
                    [name],
                )?;
            }
            let tag: i64 = tx
                .query_row("SELECT id FROM tags WHERE name=?", [name], |r| r.get(0))
                .optional()?
                .ok_or_else(|| TagError::UnknownTag(name.into()))?;
            for entry in ids {
                if !tx
                    .prepare_cached("SELECT 1 FROM entries WHERE id=?")?
                    .exists([entry])?
                {
                    return Err(TagError::UnknownEntry(entry));
                }
                if add {
                    tx.prepare_cached("DELETE FROM removed_tags WHERE entry_id=? AND tag_id=?")?
                        .execute((entry, tag))?;
                    tx.prepare_cached(
                        "INSERT INTO entry_tags(entry_id,tag_id) VALUES(?,?) ON CONFLICT DO NOTHING"
                    )?.execute((entry, tag))?;
                } else {
                    tx.prepare_cached("DELETE FROM entry_tags WHERE entry_id=? AND tag_id=?")?
                        .execute((entry, tag))?;
                    tx.prepare_cached(
                        "INSERT INTO removed_tags VALUES(?,?) ON CONFLICT DO NOTHING",
                    )?
                    .execute((entry, tag))?;
                }
            }
        }
        Rename { id, name } => {
            match tx.execute("UPDATE tags SET name=? WHERE id=?", (name.trim(), id)) {
                Ok(0) => return Err(TagError::UnknownTag(id.to_string())),
                Err(rusqlite::Error::SqliteFailure(e, _))
                    if e.extended_code.get() == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
                {
                    return Err(TagError::Duplicate(name.trim().into()));
                }
                Err(error) => return Err(error.into()),
                Ok(_) => {}
            }
        }
        Merge { id, into } => {
            if !tx
                .prepare("SELECT 1 FROM tags WHERE id=?")?
                .exists([into])?
            {
                return Err(TagError::UnknownTag(into.to_string()));
            }
            tx.execute(
                "UPDATE transform_tag_names SET tag_id=? WHERE tag_id=?",
                (into, id),
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO entry_tags
                 SELECT entry_id,?,origin FROM entry_tags WHERE tag_id=?",
                (into, id),
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO removed_tags
                 SELECT entry_id,? FROM removed_tags WHERE tag_id=?",
                (into, id),
            )?;
            // Manual addition wins over removal, which wins over transforms.
            tx.execute(
                "DELETE FROM removed_tags WHERE tag_id=?1 AND entry_id IN
                        (SELECT entry_id FROM entry_tags WHERE tag_id=?1 AND origin='manual')",
                [into],
            )?;
            tx.execute(
                "DELETE FROM entry_tags WHERE tag_id=?1 AND entry_id IN
                        (SELECT entry_id FROM removed_tags WHERE tag_id=?1)",
                [into],
            )?;
            delete(tx, id)?;
        }
        Delete { id } => delete(tx, id)?,
    }
    Ok(())
}

fn delete(tx: &rusqlite::Transaction<'_>, id: i64) -> Result<(), TagError> {
    if tx.execute("DELETE FROM tags WHERE id=?", [id])? == 0 {
        return Err(TagError::UnknownTag(id.to_string()));
    }
    Ok(())
}
