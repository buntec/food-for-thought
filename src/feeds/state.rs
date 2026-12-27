//! Read and starred flags, shared by the reader API and the CLI.
//!
//! Reading sets `read_at` once, and that time starts the 24 hours that
//! retention waits before an article may expire. Marking an article read
//! again keeps the earlier time.
use crate::storage::{Storage, StorageError};
use rusqlite::{params, params_from_iter};
use serde::Deserialize;

// Plain comments: doc comments would end up in the generated API types.

// Flags for 1–1000 articles by ID. None leaves a flag alone.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(optional_fields))]
#[serde(deny_unknown_fields)]
pub struct StateChange {
    pub ids: Vec<i64>,
    pub read: Option<bool>,
    pub starred: Option<bool>,
}

impl StateChange {
    pub const MAX_IDS: usize = 1000;

    pub fn valid(&self) -> bool {
        (1..=Self::MAX_IDS).contains(&self.ids.len())
            && (self.read.is_some() || self.starred.is_some())
    }
}

// Every unread article up to the snapshot, the highest entry ID when the
// list or command started, so that later arrivals stay unread. Filters
// narrow by intersection, and without them this is the whole library.
#[derive(Deserialize, Default)]
#[cfg_attr(test, derive(ts_rs::TS), ts(optional_fields))]
#[serde(deny_unknown_fields)]
pub struct MarkRead {
    #[serde(default, deserialize_with = "scope_filter")]
    pub tag_id: Option<i64>,
    pub snapshot: i64,
    #[serde(default, deserialize_with = "scope_filter")]
    pub feed_id: Option<i64>,
    #[serde(default, deserialize_with = "scope_filter")]
    pub folder_id: Option<i64>,
    #[serde(default, deserialize_with = "scope_filter")]
    pub starred: Option<bool>,
}

// Only omission clears a filter. Treating an explicit null as absent could
// silently extend a scoped write to every subscription.
pub(crate) fn scope_filter<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(input).map(Some)
}

/// Which articles a list, a search or bulk marking covers. Each filter
/// narrows the others, and without any this is the whole library.
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct EntryFilter {
    pub feed_id: Option<i64>,
    pub folder_id: Option<i64>,
    pub tag_id: Option<i64>,
    /// Some(true) for unread articles only, Some(false) for read ones.
    pub unread: Option<bool>,
    pub starred: Option<bool>,
}

impl MarkRead {
    pub(crate) fn filter(&self) -> EntryFilter {
        EntryFilter {
            feed_id: self.feed_id,
            folder_id: self.folder_id,
            tag_id: self.tag_id,
            unread: None,
            starred: self.starred,
        }
    }
}

impl EntryFilter {
    /// Narrow a query on `entry_state AS s`. Only append static predicates:
    /// the partial indexes need literal NULL tests.
    pub(crate) fn narrow<A: From<i64>>(&self, sql: &mut String, args: &mut Vec<A>) {
        if let Some(id) = self.feed_id {
            sql.push_str(" AND s.feed_id=?");
            args.push(id.into())
        }
        if let Some(id) = self.folder_id {
            sql.push_str(" AND s.feed_id IN (SELECT id FROM feeds WHERE folder_id=?)");
            args.push(id.into())
        }
        if let Some(id) = self.tag_id {
            sql.push_str(" AND s.entry_id IN (SELECT entry_id FROM entry_tags WHERE tag_id=?)");
            args.push(id.into())
        }
        if let Some(unread) = self.unread {
            sql.push_str(if unread {
                " AND s.read_at IS NULL"
            } else {
                " AND s.read_at IS NOT NULL"
            })
        }
        if let Some(starred) = self.starred {
            sql.push_str(if starred {
                " AND s.starred_at IS NOT NULL"
            } else {
                " AND s.starred_at IS NULL"
            })
        }
    }
}

/// The highest entry ID so far. Later arrivals get higher IDs. Pass the
/// transaction that reads the page, so that both see the same library.
pub(crate) fn snapshot(db: &rusqlite::Connection) -> rusqlite::Result<i64> {
    db.query_row("SELECT coalesce(max(id),0) FROM entries", [], |r| r.get(0))
}

pub(super) const MARK_READ: &str =
    "UPDATE entry_state AS s SET read_at=unixepoch() WHERE s.read_at IS NULL AND s.entry_id<=?";

impl Storage {
    /// The highest entry ID so far, as a bound for [`Storage::mark_read`].
    pub async fn entry_snapshot(&self) -> Result<i64, StorageError> {
        self.read(snapshot).await
    }

    /// None leaves the corresponding flag alone.
    pub async fn set_entry_state(
        &self,
        id: i64,
        read: Option<bool>,
        starred: Option<bool>,
    ) -> Result<(), StorageError> {
        let change = StateChange {
            ids: vec![id],
            read,
            starred,
        };
        if self.change_entry_state(change).await? == 0 {
            return Err(rusqlite::Error::QueryReturnedNoRows.into());
        }
        Ok(())
    }

    /// Change the flags of the given articles in one transaction. Missing IDs
    /// are skipped. Returns the number of distinct existing IDs, including
    /// those that already had the requested state.
    pub async fn change_entry_state(&self, change: StateChange) -> Result<usize, StorageError> {
        const UPDATE: &str = "UPDATE entry_state SET
                read_at=CASE ?1 WHEN 1 THEN coalesce(read_at,unixepoch()) WHEN 0 THEN NULL ELSE read_at END,
                starred_at=CASE ?2 WHEN 1 THEN coalesce(starred_at,unixepoch()) WHEN 0 THEN NULL ELSE starred_at END
                WHERE entry_id=?3";
        if !change.valid() {
            return Err(rusqlite::Error::InvalidQuery.into());
        }
        let StateChange {
            mut ids,
            read,
            starred,
        } = change;
        ids.sort_unstable();
        ids.dedup();
        self.write(move |db| {
            let tx = db.transaction()?;
            let mut updated = 0;
            {
                let mut stmt = tx.prepare_cached(UPDATE)?;
                for id in &ids {
                    updated += stmt.execute(params![read, starred, id])?;
                }
            }
            tx.commit()?;
            Ok(updated)
        })
        .await
    }

    /// Mark unread articles read through the snapshot. Returns how many
    /// were newly read.
    pub async fn mark_read(&self, scope: MarkRead) -> Result<usize, StorageError> {
        if scope.snapshot < 0 {
            return Err(rusqlite::Error::InvalidQuery.into());
        }
        let mut sql = String::from(MARK_READ);
        let mut args = vec![scope.snapshot];
        scope.filter().narrow(&mut sql, &mut args);
        self.write(move |db| db.execute(&sql, params_from_iter(args)))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn library() -> (tempfile::TempDir, Storage) {
        let dir = tempfile::tempdir().unwrap();
        let db = Storage::open(dir.path()).await.unwrap();
        // Feeds 1 and 2 are in folder 1, feed 3 in none. Entry 6 is starred, 2 and 5 tagged.
        db.write(|db| {
            db.execute_batch(
                "INSERT INTO folders(id,name) VALUES(1,'News');
                 INSERT INTO feeds(id,url,source,config,folder_id) VALUES
                    (1,'https://a/','feed','null',1),(2,'https://b/','feed','null',1),
                    (3,'https://c/','feed','null',NULL);
                 WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<6)
                 INSERT INTO entry_identities(id,feed_id) SELECT i,1+(i-1)/2 FROM n;
                 INSERT INTO entries(id,feed_id,title) SELECT id,feed_id,'t' FROM entry_identities;
                 INSERT INTO entry_state(entry_id,feed_id,starred_at)
                    SELECT id,feed_id,iif(id=6,1,NULL) FROM entries;
                 INSERT INTO tags(id,name) VALUES(1,'Local');
                 INSERT INTO entry_tags(entry_id,tag_id) VALUES(2,1),(5,1);",
            )
        })
        .await
        .unwrap();
        (dir, db)
    }

    async fn read_ids(db: &Storage) -> Vec<i64> {
        db.read(|db| {
            db.prepare("SELECT entry_id FROM entry_state WHERE read_at IS NOT NULL ORDER BY 1")?
                .query_map([], |r| r.get(0))?
                .collect()
        })
        .await
        .unwrap()
    }

    async fn flag_changes(db: &Storage) -> i64 {
        db.read(|db| db.query_row("SELECT flags FROM library_changes", [], |r| r.get(0)))
            .await
            .unwrap()
    }

    fn change(ids: &[i64], read: Option<bool>, starred: Option<bool>) -> StateChange {
        StateChange {
            ids: ids.into(),
            read,
            starred,
        }
    }

    #[tokio::test]
    async fn changes_count_distinct_existing_ids_and_keep_the_first_read_time() {
        let (_dir, db) = library().await;
        assert!(!change(&[], Some(true), None).valid());
        assert!(!change(&[1], None, None).valid());
        assert!(!change(&[1; 1001], Some(true), None).valid());
        assert!(change(&[1; 1000], Some(true), None).valid());
        assert!(
            db.change_entry_state(change(&[1], None, None))
                .await
                .is_err()
        );

        let flags = flag_changes(&db).await;
        let ids = [3, 1, 3, 99];
        assert_eq!(
            db.change_entry_state(change(&ids, Some(true), None))
                .await
                .unwrap(),
            2
        );
        assert_eq!(read_ids(&db).await, [1, 3]);
        // Open readers learn about the change through the counters.
        assert!(flag_changes(&db).await > flags);

        // Reading again keeps the time that retention waits from.
        db.write(|db| db.execute("UPDATE entry_state SET read_at=5 WHERE entry_id=1", []))
            .await
            .unwrap();
        assert_eq!(
            db.change_entry_state(change(&[1], Some(true), Some(true)))
                .await
                .unwrap(),
            1
        );
        let (read_at, starred): (i64, bool) = db
            .read(|db| {
                db.query_row(
                    "SELECT read_at,starred_at IS NOT NULL FROM entry_state WHERE entry_id=1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
            })
            .await
            .unwrap();
        assert_eq!((read_at, starred), (5, true));

        assert_eq!(
            db.change_entry_state(change(&[1, 3], Some(false), None))
                .await
                .unwrap(),
            2
        );
        assert!(read_ids(&db).await.is_empty());
        assert_eq!(
            db.change_entry_state(change(&[98, 99], None, Some(false)))
                .await
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn mark_read_stops_at_the_snapshot_and_intersects_filters() {
        let (_dir, db) = library().await;
        let all = |snapshot| MarkRead {
            snapshot,
            ..Default::default()
        };
        assert!(db.mark_read(all(-1)).await.is_err());
        let scoped = [
            (
                MarkRead {
                    tag_id: Some(1),
                    ..all(6)
                },
                vec![2, 5],
            ),
            (
                MarkRead {
                    feed_id: Some(3),
                    ..all(6)
                },
                vec![5, 6],
            ),
            (
                MarkRead {
                    folder_id: Some(1),
                    ..all(6)
                },
                vec![1, 2, 3, 4],
            ),
            (
                MarkRead {
                    starred: Some(true),
                    ..all(6)
                },
                vec![6],
            ),
            (
                MarkRead {
                    starred: Some(false),
                    feed_id: Some(3),
                    ..all(6)
                },
                vec![5],
            ),
            (
                MarkRead {
                    folder_id: Some(1),
                    tag_id: Some(1),
                    ..all(6)
                },
                vec![2],
            ),
            (
                MarkRead {
                    feed_id: Some(99),
                    ..all(6)
                },
                vec![],
            ),
        ];
        for (scope, expected) in scoped {
            db.write(|db| db.execute("UPDATE entry_state SET read_at=NULL", []))
                .await
                .unwrap();
            assert_eq!(db.mark_read(scope).await.unwrap(), expected.len());
            assert_eq!(read_ids(&db).await, expected);
        }

        db.write(|db| db.execute("UPDATE entry_state SET read_at=NULL", []))
            .await
            .unwrap();
        assert_eq!(db.entry_snapshot().await.unwrap(), 6);
        // Entries 5 and 6 arrived after the snapshot was taken.
        assert_eq!(db.mark_read(all(4)).await.unwrap(), 4);
        assert_eq!(read_ids(&db).await, [1, 2, 3, 4]);
        // Only newly read entries count.
        assert_eq!(db.mark_read(all(6)).await.unwrap(), 2);
        assert_eq!(db.mark_read(all(6)).await.unwrap(), 0);
    }
}
