use crate::storage::{Storage, StorageError};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;

#[derive(Debug, PartialEq)]
pub struct Folder {
    pub id: i64,
    pub name: String,
}

#[derive(Serialize)]
pub struct FolderSummary {
    pub id: i64,
    pub name: String,
    pub feeds: i64,
    pub unread: i64,
}

pub(super) fn ensure_folder(db: &Connection, name: &str) -> rusqlite::Result<i64> {
    db.query_row(
        "INSERT INTO folders(name) VALUES(?)
         ON CONFLICT(name) DO UPDATE SET name=excluded.name RETURNING id",
        [name.trim()],
        |row| row.get(0),
    )
}

pub(super) fn folder_exists(db: &Connection, id: i64) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM folders WHERE id=?)",
        [id],
        |row| row.get(0),
    )
}

pub(super) fn folders(db: &Connection) -> rusqlite::Result<Vec<Folder>> {
    let folder = |row: &Row<'_>| {
        Ok(Folder {
            id: row.get(0)?,
            name: row.get(1)?,
        })
    };
    db.prepare("SELECT id,name FROM folders ORDER BY name")?
        .query_map([], folder)?
        .collect()
}

impl Storage {
    pub async fn folders(&self) -> Result<Vec<Folder>, StorageError> {
        self.read(folders).await
    }

    pub async fn folder_summaries(&self) -> Result<Vec<FolderSummary>, StorageError> {
        self.read(|db| {
            db.prepare(
                "SELECT d.id,d.name,(SELECT count(*) FROM feeds WHERE folder_id=d.id),
                (SELECT count(*) FROM feeds f JOIN entry_state s ON s.feed_id=f.id
                 WHERE f.folder_id=d.id AND s.read_at IS NULL)
                FROM folders d ORDER BY d.name",
            )?
            .query_map([], |row| {
                Ok(FolderSummary {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    feeds: row.get(2)?,
                    unread: row.get(3)?,
                })
            })?
            .collect()
        })
        .await
    }

    pub async fn folder_exists(&self, id: i64) -> Result<bool, StorageError> {
        self.read(move |db| folder_exists(db, id)).await
    }

    /// The feeds in a folder, or None for an unknown folder.
    pub async fn folder_feed_ids(&self, id: i64) -> Result<Option<Vec<i64>>, StorageError> {
        self.read(move |db| {
            if !folder_exists(db, id)? {
                return Ok(None);
            }
            db.prepare("SELECT id FROM feeds WHERE folder_id=? ORDER BY id")?
                .query_map([id], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()
                .map(Some)
        })
        .await
    }

    pub async fn ensure_folder(&self, name: String) -> Result<i64, StorageError> {
        self.write(move |db| ensure_folder(db, &name)).await
    }

    /// Like `ensure_folder`, also telling whether the folder is new.
    pub async fn create_folder(&self, name: String) -> Result<(i64, bool), StorageError> {
        self.write(move |db| {
            let tx = db.transaction()?;
            let found = tx
                .query_row(
                    "SELECT id FROM folders WHERE name=?",
                    [name.trim()],
                    |row| row.get(0),
                )
                .optional()?;
            let id = match found {
                Some(id) => id,
                None => ensure_folder(&tx, &name)?,
            };
            tx.commit()?;
            Ok((id, found.is_none()))
        })
        .await
    }

    /// Returns false for an unknown folder. Another folder's name violates a unique constraint.
    pub async fn rename_folder(&self, id: i64, name: String) -> Result<bool, StorageError> {
        self.write(move |db| {
            let changed = db.execute(
                "UPDATE folders SET name=? WHERE id=?",
                params![name.trim(), id],
            )?;
            Ok(changed > 0)
        })
        .await
    }

    /// Leaves the folder's feeds without one. Returns false for an unknown folder.
    pub async fn delete_folder(&self, id: i64) -> Result<bool, StorageError> {
        self.write(move |db| Ok(db.execute("DELETE FROM folders WHERE id=?", [id])? > 0))
            .await
    }

    /// Move all feeds or, if any of them are unknown, none. Returns the unknown ones.
    /// An unknown folder violates a foreign key constraint.
    pub async fn move_feeds(
        &self,
        ids: Vec<i64>,
        folder: Option<i64>,
    ) -> Result<Vec<i64>, StorageError> {
        self.write(move |db| {
            let tx = db.transaction()?;
            let mut unknown = Vec::new();
            {
                let mut update = tx.prepare("UPDATE feeds SET folder_id=? WHERE id=?")?;
                for id in ids {
                    if update.execute(params![folder, id])? == 0 {
                        unknown.push(id);
                    }
                }
            }
            if unknown.is_empty() {
                tx.commit()?;
            }
            Ok(unknown)
        })
        .await
    }

    /// Change which feeds are in a folder. Feeds that have since been removed, or moved
    /// out of this folder by someone else, stay as they are. Returns false for an unknown folder.
    pub async fn change_folder_feeds(
        &self,
        id: i64,
        add: Vec<i64>,
        remove: Vec<i64>,
    ) -> Result<bool, StorageError> {
        self.write(move |db| {
            let tx = db.transaction()?;
            if !folder_exists(&tx, id)? {
                return Ok(false);
            }
            for feed in remove {
                tx.execute(
                    "UPDATE feeds SET folder_id=NULL WHERE id=? AND folder_id=?",
                    [feed, id],
                )?;
            }
            for feed in add {
                tx.execute("UPDATE feeds SET folder_id=? WHERE id=?", [id, feed])?;
            }
            tx.commit()?;
            Ok(true)
        })
        .await
    }
}
