//! Preview and cleanup share the same per-feed selection on a WAL reader.
use crate::storage::{Storage, StorageError};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[derive(clap::Args, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct Retention {
    #[arg(help = "forever, days:N, count:N, or inherit (feeds only). Omit to inspect.")]
    pub policy: Option<String>,
    #[arg(long, help = "Override a feed instead of changing the default")]
    pub feed: Option<i64>,
    #[arg(
        long,
        requires = "policy",
        help = "Save using the token from a preview of the same change"
    )]
    pub confirm: Option<String>,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Preview {
    pub current: String,
    pub default_policy: String,
    pub count: i64,
    pub examples: Vec<String>,
    pub token: String,
    pub saved: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("expected forever, days:N, count:N or inherit (feeds only), with N a positive integer")]
    Invalid,
    #[error("unknown feed")]
    Missing,
    #[error("preview changed, preview again before saving")]
    Changed,
    #[error(transparent)]
    Storage(#[from] StorageError),
}

#[derive(Clone, Copy, PartialEq)]
enum Rule {
    Forever,
    Days(u32),
    Count(u32),
}
fn parse(policy: &str) -> Option<Rule> {
    if policy == "forever" {
        return Some(Rule::Forever);
    }
    let (kind, n) = policy.split_once(':')?;
    if n.starts_with(['0', '+']) {
        return None;
    }
    let n = n.parse::<u32>().ok().filter(|n| *n > 0)?;
    match kind {
        "days" => Some(Rule::Days(n)),
        "count" => Some(Rule::Count(n)),
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct Cursor {
    rule: Rule,
    fetched_at: i64,
    id: i64,
}

fn candidates(
    db: &Connection,
    feed: i64,
    rule: Rule,
    after: Option<Cursor>,
    limit: i64,
    mut visit: impl FnMut(i64) -> rusqlite::Result<()>,
) -> rusqlite::Result<Option<Cursor>> {
    // Drive age queries from the covering range index. CROSS JOIN keeps
    // SQLite from scanning all read entries when nothing has aged out.
    let (sql, bound) = match rule {
        Rule::Forever => return Ok(None),
        Rule::Days(n) => (AGE_QUERY, i64::from(n)),
        Rule::Count(n) => {
            let boundary = db
                .query_row(
                    "SELECT entry_id FROM entry_state WHERE feed_id=?
                 ORDER BY entry_id DESC LIMIT 1 OFFSET ?",
                    (feed, n - 1),
                    |r| r.get::<_, i64>(0),
                )
                .optional()?;
            let Some(boundary) = boundary else {
                return Ok(None);
            };
            (COUNT_QUERY, boundary)
        }
    };
    let start = after.filter(|c| c.rule == rule).unwrap_or(Cursor {
        rule,
        fetched_at: i64::MIN,
        id: 0,
    });
    let mut stmt = db.prepare_cached(sql)?;
    let mut rows = stmt.query((feed, bound, limit, start.fetched_at, start.id))?;
    let mut last = None;
    while let Some(row) = rows.next()? {
        let id = row.get(0)?;
        visit(id)?;
        last = Some(Cursor {
            rule,
            fetched_at: row.get(1)?,
            id,
        });
    }
    Ok(last)
}

const AGE_QUERY: &str = "SELECT e.id,e.fetched_at FROM entries e INDEXED BY entries_by_age
    CROSS JOIN entry_state s ON s.entry_id=e.id
    WHERE e.feed_id=?1 AND (e.fetched_at,e.id)>(?4,?5) AND e.fetched_at<=unixepoch()-86400*?2
    AND s.read_at<=unixepoch()-86400 AND s.starred_at IS NULL
    AND NOT EXISTS(SELECT 1 FROM entry_tags t WHERE t.entry_id=e.id)
    ORDER BY e.fetched_at,e.id LIMIT ?3";

const COUNT_QUERY: &str = "SELECT s.entry_id,0 FROM entry_state s INDEXED BY expirable
    WHERE s.feed_id=?1 AND s.entry_id>?5 AND s.entry_id<?2
    AND s.read_at<=unixepoch()-86400 AND s.starred_at IS NULL
    AND NOT EXISTS(SELECT 1 FROM entry_tags t WHERE t.entry_id=s.entry_id)
    ORDER BY s.entry_id LIMIT ?3";

fn preview(
    db: &Connection,
    feed: Option<i64>,
    proposal: Option<&str>,
) -> rusqlite::Result<Option<Preview>> {
    use std::fmt::Write;
    let (default_policy, revision): (String, i64) =
        db.query_row("SELECT policy,revision FROM retention", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    let current = if let Some(id) = feed {
        let policy = db
            .query_row(
                "SELECT coalesce(retention_policy,'inherit') FROM feeds WHERE id=?",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(value) = policy else { return Ok(None) };
        value
    } else {
        default_policy.clone()
    };
    let mut result = Preview {
        current,
        default_policy,
        count: 0,
        examples: vec![],
        token: String::new(),
        saved: false,
    };
    if let Some(p) = proposal {
        let effective = if p == "inherit" {
            &result.default_policy
        } else {
            p
        };
        let rule = parse(effective).ok_or(rusqlite::Error::InvalidQuery)?;
        let mut hash = Sha256::new();
        hash.update(format!("{revision}/{feed:?}/{p}/"));
        let sql = if feed.is_some() {
            "SELECT id FROM feeds WHERE id=?1"
        } else {
            "SELECT id FROM feeds WHERE ?1 IS NULL AND retention_policy IS NULL ORDER BY id"
        };
        let mut stmt = db.prepare(sql)?;
        for id in stmt.query_map([feed], |r| r.get::<_, i64>(0))? {
            candidates(db, id?, rule, None, -1, |entry| {
                hash.update(entry.to_le_bytes());
                result.count += 1;
                if result.examples.len() < 5 {
                    let title: String = db.query_row(
                        "SELECT substr(coalesce(title,url,'Untitled'),1,100) FROM entries WHERE id=?",
                        [entry], |r| r.get(0),
                    )?;
                    result.examples.push(format!("{entry} · {title}"));
                }
                Ok(())
            })?;
        }
        for byte in &hash.finalize()[..12] {
            write!(result.token, "{byte:02x}").unwrap();
        }
    }
    Ok(Some(result))
}

#[derive(Default)]
struct Maintenance {
    // During a backlog, continue only feeds with another batch to delete.
    pending: BTreeMap<i64, Option<Cursor>>,
    last_scan: Option<Instant>,
    checkpoint_pending: bool,
}

impl Storage {
    pub async fn retention(&self, request: Retention) -> Result<Preview, Error> {
        let Retention {
            feed,
            policy,
            confirm,
        } = request;
        if policy
            .as_deref()
            .is_some_and(|p| parse(p).is_none() && !(feed.is_some() && p == "inherit"))
            || (confirm.is_some() && policy.is_none())
        {
            return Err(Error::Invalid);
        }
        let proposal = policy.clone();
        let (snapshot, changes) = self
            .read(move |db| {
                let tx = db.unchecked_transaction()?;
                Ok((preview(&tx, feed, proposal.as_deref())?, version(&tx)?))
            })
            .await?;
        let mut preview = snapshot.ok_or(Error::Missing)?;
        if let Some(token) = confirm {
            if token != preview.token {
                return Err(Error::Changed);
            }
            let p = policy.unwrap();
            preview.saved = self
                .write(move |db| {
                    let tx = db.transaction()?;
                    if version(&tx)? != changes {
                        return Ok(false);
                    }
                    tx.execute("UPDATE retention SET revision=revision+1", [])?;
                    if let Some(id) = feed {
                        if tx.execute(
                            "UPDATE feeds SET retention_policy=nullif(?,'inherit') WHERE id=?",
                            (p, id),
                        )? == 0
                        {
                            return Ok(false);
                        }
                    } else {
                        tx.execute("UPDATE retention SET policy=?", [p])?;
                    }
                    tx.commit()?;
                    Ok(true)
                })
                .await?;
            if !preview.saved {
                return Err(Error::Changed);
            }
        }
        Ok(preview)
    }

    #[cfg(test)]
    pub(crate) async fn cleanup_batch(&self, feed: i64) -> Result<usize, StorageError> {
        Ok(self.cleanup_page(feed, None).await?.0)
    }

    async fn cleanup_page(
        &self,
        feed: i64,
        after: Option<Cursor>,
    ) -> Result<(usize, Option<Cursor>), StorageError> {
        const BATCH: usize = 32;
        let (snapshot, ids, last) = self
            .read(move |db| {
                let tx = db.unchecked_transaction()?;
                let version = version(&tx)?;
                let mut ids = vec![];
                let last = if let Some(policy) = tx
                    .query_row(
                        "SELECT coalesce(retention_policy,policy) FROM feeds,retention WHERE id=?",
                        [feed],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()?
                    && let Some(rule) = parse(&policy)
                {
                    candidates(&tx, feed, rule, after, BATCH as i64, |id| {
                        ids.push(id);
                        Ok(())
                    })?
                } else {
                    None
                };
                Ok((version, ids, last))
            })
            .await?;
        if ids.is_empty() {
            return Ok((0, None));
        }
        self.write(move |db| {
            let tx = db.transaction()?;
            // Recheck the snapshot under the writer lock, including stars, tags,
            // policy edits and removals that could shift the count boundary.
            if snapshot != version(&tx)? {
                return Ok((0, None));
            }
            for id in &ids {
                tx.execute("DELETE FROM entries WHERE id=?", [id])?;
            }
            tx.commit()?;
            Ok((ids.len(), if ids.len() == BATCH { last } else { None }))
        })
        .await
    }

    async fn sweep(&self, work: &mut Maintenance) -> Result<bool, StorageError> {
        if work
            .last_scan
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(60))
        {
            let feeds = self
                .read(|db| {
                    let mut stmt = db.prepare(
                        "SELECT id FROM feeds,retention
                     WHERE coalesce(retention_policy,policy)!='forever'",
                    )?;
                    stmt.query_map([], |r| r.get::<_, i64>(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()
                })
                .await?;
            for feed in feeds {
                work.pending.entry(feed).or_default();
            }
            work.last_scan = Some(Instant::now());
        }
        for (feed, after) in std::mem::take(&mut work.pending) {
            // A failed transaction leaves this feed for the next scan. Keep
            // servicing the rest, including reclaiming pages after a disk error.
            let (count, next) = match self.cleanup_page(feed, after).await {
                Ok(batch) => batch,
                Err(error) => {
                    tracing::warn!(feed, %error, "Retention failed for feed");
                    continue;
                }
            };
            if let Some(cursor) = next {
                work.pending.insert(feed, Some(cursor));
            }
            if count > 0 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        let pending = work.checkpoint_pending;
        let (vacuum_more, checkpoint_pending) = self
            .write(move |db| {
                let free: i64 = db.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
                let vacuum = free > 0
                    && db.query_row("PRAGMA auto_vacuum", [], |r| r.get::<_, i64>(0))? == 2;
                if vacuum {
                    let mut vacuum = db.prepare("PRAGMA incremental_vacuum(128)")?;
                    let mut pages = vacuum.query([])?;
                    while pages.next()?.is_some() {}
                    if free > 128 {
                        return Ok((true, true));
                    }
                }
                // Small vacuums may never reach SQLite's automatic checkpoint.
                // Do not hold up writes behind an active reader. Retry next sweep.
                if vacuum || pending {
                    return Ok((false, crate::storage::checkpoint_busy(db)?));
                }
                Ok((false, false))
            })
            .await?;
        work.checkpoint_pending = checkpoint_pending;
        Ok(!work.pending.is_empty() || vacuum_more)
    }

    pub(crate) async fn run_retention(&self) {
        let mut work = Maintenance::default();
        loop {
            let busy = self.sweep(&mut work).await.unwrap_or_else(|error| {
                tracing::warn!(%error,"retention failed");
                false
            });
            tokio::time::sleep(if busy {
                Duration::from_millis(200)
            } else {
                Duration::from_secs(60)
            })
            .await;
        }
    }
}

fn version(db: &Connection) -> rusqlite::Result<(i64, i64, i64, i64)> {
    db.query_row(
        "SELECT revision,edited,flags,added FROM retention,library_changes",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn grace_period_covers_preview_and_sweep_for_both_rules() {
        for policy in ["days:7", "count:1"] {
            let dir = tempfile::tempdir().unwrap();
            let db = Storage::open(dir.path()).await.unwrap();
            db.write(|db| {
                db.execute_batch(
                    "INSERT INTO feeds(id,url,source,config) VALUES(1,'https://a','feed','null');
                 INSERT INTO entry_identities(id,feed_id) VALUES(1,1),(2,1),(3,1);
                 INSERT INTO entries(id,feed_id,fetched_at)
                    SELECT id,1,unixepoch()-30*86400 FROM entry_identities;
                 INSERT INTO entry_state VALUES(1,1,unixepoch()-86401,NULL),
                    (2,1,NULL,NULL),(3,1,NULL,NULL);",
                )
            })
            .await
            .unwrap();
            db.set_entry_state(2, Some(true), None).await.unwrap();
            let request = |confirm| Retention {
                feed: None,
                policy: Some(policy.into()),
                confirm,
            };
            let preview = db.retention(request(None)).await.unwrap();
            assert_eq!(preview.count, 1);
            db.retention(request(Some(preview.token))).await.unwrap();
            db.sweep(&mut Maintenance::default()).await.unwrap();
            let live = db.entries(1).await.unwrap();
            assert_eq!(live.iter().map(|e| e.id).collect::<Vec<_>>(), [2, 3]);
        }
    }

    #[tokio::test]
    async fn failed_feed_rolls_back_and_does_not_starve_other_feeds() {
        let dir = tempfile::tempdir().unwrap();
        let db = Storage::open(dir.path()).await.unwrap();
        db.write(|db| db.execute_batch(
            "INSERT INTO feeds(id,url,source,config) VALUES(1,'https://a','feed','null'),(2,'https://b','feed','null');
             INSERT INTO entry_identities(id,feed_id) VALUES(1,1),(2,1),(3,2);
             INSERT INTO entries(id,feed_id,fetched_at) SELECT id,feed_id,1 FROM entry_identities;
             INSERT INTO entry_state SELECT id,feed_id,1,NULL FROM entries;
             UPDATE retention SET policy='days:1';
             CREATE TRIGGER fail BEFORE DELETE ON entries WHEN OLD.id=2
             BEGIN SELECT raise(ABORT,'cannot delete'); END;"
        )).await.unwrap();
        let mut work = Maintenance::default();
        let result = db.sweep(&mut work).await;
        assert_eq!(db.entries(1).await.unwrap().len(), 2);
        assert!(db.entries(2).await.unwrap().is_empty());
        result.unwrap();
        db.write(|db| db.execute_batch("DROP TRIGGER fail"))
            .await
            .unwrap();
        work.last_scan = None;
        db.sweep(&mut work).await.unwrap();
        assert!(db.entries(1).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn backlog_resumes_past_protected_entries_and_revisits_them_next_pass() {
        for policy in ["days:1", "count:1"] {
            let dir = tempfile::tempdir().unwrap();
            let db = Storage::open(dir.path()).await.unwrap();
            db.write(move |db| {
                db.execute_batch(
                    "INSERT INTO feeds(id,url,source,config) VALUES(1,'https://a','feed','null');
                     WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<35)
                     INSERT INTO entry_identities(id,feed_id) SELECT i,1 FROM ids;
                     INSERT INTO entries(id,feed_id,fetched_at) SELECT id,1,1 FROM entry_identities;
                     INSERT INTO entry_state SELECT id,1,1,NULL FROM entries;
                     UPDATE entry_state SET starred_at=1 WHERE entry_id IN (1,35);",
                )?;
                db.execute("UPDATE retention SET policy=?", [policy])?;
                Ok(())
            })
            .await
            .unwrap();
            let mut work = Maintenance::default();
            assert!(db.sweep(&mut work).await.unwrap());
            assert_eq!(work.pending[&1].unwrap().id, 33);
            db.set_entry_state(1, None, Some(false)).await.unwrap();
            db.sweep(&mut work).await.unwrap();
            let live = db.entries(1).await.unwrap();
            assert_eq!(live.iter().map(|e| e.id).collect::<Vec<_>>(), [1, 35]);
            assert!(work.pending.is_empty());
            work.last_scan = None;
            db.sweep(&mut work).await.unwrap();
            assert_eq!(db.entries(1).await.unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn age_query_seeks_a_covering_index() {
        let dir = tempfile::tempdir().unwrap();
        let db = Storage::open(dir.path()).await.unwrap();
        db.read(|db| {
            let mut stmt = db.prepare(&format!("EXPLAIN QUERY PLAN {AGE_QUERY}"))?;
            let plan = stmt
                .query_map([1, 7, 32, i64::MIN, 0], |r| r.get::<_, String>(3))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            assert!(
                plan[0].contains("SEARCH e USING COVERING INDEX entries_by_age"),
                "{plan:?}"
            );
            assert!(plan[0].contains("fetched_at<?"), "{plan:?}");
            Ok(())
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn small_vacuum_shrinks_the_open_file_after_a_reader_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(crate::storage::DATABASE);
        let db = Storage::open(dir.path()).await.unwrap();
        db.write(|db| {
            db.execute_batch(
                "CREATE TABLE scratch(data BLOB);
             INSERT INTO scratch VALUES(zeroblob(320000));
             PRAGMA wal_checkpoint(TRUNCATE);",
            )
        })
        .await
        .unwrap();
        let size = || std::fs::metadata(&path).unwrap().len();
        let before = size();
        let reader = Connection::open(&path).unwrap();
        reader
            .execute_batch("BEGIN; SELECT * FROM scratch;")
            .unwrap();
        db.write(|db| db.execute_batch("DELETE FROM scratch"))
            .await
            .unwrap();
        let mut work = Maintenance::default();
        db.sweep(&mut work).await.unwrap();
        assert!(work.checkpoint_pending);
        assert_eq!(size(), before);
        reader.execute_batch("COMMIT").unwrap();
        db.sweep(&mut work).await.unwrap();
        assert!(!work.checkpoint_pending);
        assert!(size() < before);
    }

    #[tokio::test]
    async fn sweep_bounds_deletions_and_returns_free_pages() {
        let dir = tempfile::tempdir().unwrap();
        let db = Storage::open(dir.path()).await.unwrap();
        db.write(|db| {
            db.execute_batch(
                "INSERT INTO feeds(id,url,source,config) VALUES(1,'https://a','feed','null');
             WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<40)
             INSERT INTO entry_identities(id,feed_id) SELECT i,1 FROM ids;
             INSERT INTO entries(id,feed_id,title,content,fetched_at)
                 SELECT id,1,'Test',printf('%32768s',''),0 FROM entry_identities;
             INSERT INTO entry_state SELECT id,1,1,NULL FROM entries;
             UPDATE retention SET policy='days:1';",
            )
        })
        .await
        .unwrap();
        let pages = || db.read(|db| db.query_row("PRAGMA page_count", [], |r| r.get::<_, i64>(0)));
        let before = pages().await.unwrap();
        let mut work = Maintenance::default();
        assert!(db.sweep(&mut work).await.unwrap());
        assert_eq!(db.entries(1).await.unwrap().len(), 8);
        let after = pages().await.unwrap();
        assert!(after < before && before - after <= 129);
        db.sweep(&mut work).await.unwrap();
        assert!(db.entries(1).await.unwrap().is_empty());
    }
}
