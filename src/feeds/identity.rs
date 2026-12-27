use super::Entry;
use rusqlite::{OptionalExtension, Result, Transaction, params};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

fn nonempty(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn fallback(entry: &Entry) -> String {
    if let Some(url) = nonempty(&entry.url) {
        return format!("url:{url}");
    }
    let title = nonempty(&entry.title);
    let content = if title.is_none() {
        nonempty(&entry.content)
    } else {
        None
    };
    let data = serde_json::json!([title, entry.published_at, content]);
    format!("hash:{}", digest_hex(data.to_string()))
}

pub(crate) fn digest_hex(data: impl AsRef<[u8]>) -> String {
    use std::fmt::Write;
    let digest = Sha256::digest(data);
    let mut key = String::with_capacity(64);
    for byte in digest {
        write!(key, "{byte:02x}").unwrap();
    }
    key
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
struct Keys {
    id: Option<String>,
    fallback: String,
    title_date: Option<[u8; 32]>,
    body: Option<[u8; 32]>,
}

impl Keys {
    fn new(entry: &Entry) -> Self {
        let title = nonempty(&entry.title);
        Self {
            id: nonempty(&entry.source_id).map(|id| format!("id:{id}")),
            fallback: fallback(entry),
            title_date: (title.is_some() || entry.published_at.is_some()).then(|| {
                Sha256::digest(serde_json::json!([title, entry.published_at]).to_string()).into()
            }),
            body: nonempty(&entry.content).map(|body| Sha256::digest(body).into()),
        }
    }
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Strength {
    Fallback,
    PublisherId,
    Both,
}

struct Candidate {
    key: i64,
    strength: Strength,
    title_date: bool,
    body: bool,
    live: bool,
}

enum Match {
    Found(Candidate),
    Ambiguous,
    Missing,
}

/// How many entries that share an ID or link to compare with. A feed that repeats
/// one thousands of times would otherwise take the square of that. With more than
/// this, only an unchanged title, date and content identify an entry. Choosing the
/// best of just some could give an article the state of another one.
const MAX_SHARED: i64 = 500;

fn is_crowded(tx: &Transaction<'_>, feed: i64, key: Option<&str>) -> Result<bool> {
    let Some(key) = key else { return Ok(false) };
    tx.prepare_cached("SELECT 1 FROM entry_keys WHERE feed_id=? AND key=? LIMIT 1 OFFSET ?")?
        .exists(params![feed, key, MAX_SHARED])
}

fn best_match(
    tx: &Transaction<'_>,
    feed: i64,
    keys: &Keys,
    repeated_id: bool,
    claimed: &HashSet<i64>,
) -> Result<Match> {
    let crowded_id = is_crowded(tx, feed, keys.id.as_deref())?;
    let crowded_fallback = is_crowded(tx, feed, Some(&keys.fallback))?;
    let mut query = tx.prepare_cached(
        "WITH found(id) AS (
            SELECT entry_id FROM entry_keys WHERE ?6 AND feed_id=?1 AND key=?2
            UNION SELECT entry_id FROM entry_keys WHERE ?7 AND feed_id=?1 AND key=?3
            UNION SELECT * FROM (
                SELECT id FROM entry_identities
                WHERE NOT (?6 AND ?7) AND feed_id=?1 AND title_date IS ?4 AND body IS ?5
                ORDER BY id DESC LIMIT ?8)),
         keyed AS (
            SELECT id, EXISTS (SELECT 1 FROM entry_keys
                               WHERE feed_id=?1 AND key=?2 AND entry_id=found.id) AS by_id,
                   EXISTS (SELECT 1 FROM entry_keys
                           WHERE feed_id=?1 AND key=?3 AND entry_id=found.id) AS by_fallback
            FROM found)
         SELECT i.id, by_id, by_fallback,
                i.title_date IS ?4, i.body IS ?5, e.id IS NOT NULL
         FROM keyed JOIN entry_identities i USING(id)
         LEFT JOIN entries e ON e.id=i.id
         WHERE by_id OR by_fallback",
    )?;
    let mut candidates = query
        .query_map(
            params![
                feed,
                keys.id,
                keys.fallback,
                keys.title_date,
                keys.body,
                !crowded_id,
                !crowded_fallback,
                MAX_SHARED
            ],
            |row| {
                let (id, alt) = (row.get(1)?, row.get(2)?);
                Ok(Candidate {
                    key: row.get(0)?,
                    strength: match (id, alt) {
                        (true, true) => Strength::Both,
                        (true, false) => Strength::PublisherId,
                        _ => Strength::Fallback,
                    },
                    title_date: row.get(3)?,
                    body: row.get(4)?,
                    live: row.get(5)?,
                })
            },
        )?
        .collect::<Result<Vec<_>>>()?;

    // A known repeated GUID alone must never absorb a new article.
    let ambiguous_id = repeated_id
        || crowded_id
        || candidates
            .iter()
            .filter(|c| c.strength != Strength::Fallback)
            .count()
            > 1;
    // Count GUID collisions before excluding reserved rows. A repeated
    // publisher ID remains ambiguous even if only one row is left.
    candidates.retain(|c| {
        !claimed.contains(&c.key)
            && match c.strength {
                Strength::Both => true,
                Strength::PublisherId => !ambiguous_id,
                Strength::Fallback => {
                    c.live
                        || (keys.title_date.is_some() && c.title_date)
                        || (keys.body.is_some() && c.body)
                        || (keys.id.is_none() && c.title_date && c.body)
                }
            }
    });
    // A previous alias can remain on two identities after they split.
    // Prefer the newer allocation on an otherwise identical double match.
    candidates.sort_by_key(|c| (c.strength, c.title_date, c.body, c.key));
    let Some(best) = candidates.pop() else {
        return Ok(Match::Missing);
    };
    if best.strength == Strength::Fallback
        && keys.id.is_some()
        && candidates
            .last()
            .is_some_and(|other| (other.title_date, other.body) == (best.title_date, best.body))
    {
        return Ok(Match::Ambiguous);
    }
    Ok(Match::Found(best))
}

fn remember(tx: &Transaction<'_>, feed: i64, key: i64, keys: &Keys) -> Result<()> {
    tx.prepare_cached(
        "UPDATE entry_identities SET title_date=?1,body=?2
        WHERE id=?3 AND (title_date,body) IS NOT (?1,?2)",
    )?
    .execute(params![keys.title_date, keys.body, key])?;
    let fallback_kind = if keys.fallback.starts_with("url:") {
        "url:*"
    } else {
        "hash:*"
    };
    let aliases = keys
        .id
        .iter()
        .map(|id| (id, "id:*"))
        .chain([(&keys.fallback, fallback_kind)]);
    for (alias, pattern) in aliases {
        // Each kind has its own recency order. Seeing the newest key
        // again changes neither that order nor the eviction decision.
        let changed = tx
            .prepare_cached(
                "INSERT INTO entry_keys(feed_id,key,entry_id,seen)
            VALUES(?1,?2,?3,(SELECT coalesce(max(seen),0)+1 FROM entry_keys
                             WHERE entry_id=?3 AND key GLOB ?4))
            ON CONFLICT DO UPDATE SET seen=excluded.seen
            WHERE seen=0 OR seen < excluded.seen-1",
            )?
            .execute(params![feed, alias, key, pattern])?;
        if changed == 0 {
            continue;
        }
        tx.prepare_cached(
            "DELETE FROM entry_keys WHERE entry_id=?1 AND key IN (
            SELECT key FROM entry_keys WHERE entry_id=?1 AND key GLOB ?2
            ORDER BY seen DESC,key LIMIT -1 OFFSET 4)",
        )?
        .execute((key, pattern))?;
    }
    Ok(())
}

pub(super) struct Plan {
    pub items: Vec<Item>,
    stale_ids: Vec<(i64, String)>,
}

impl Plan {
    pub(super) fn still_matches(
        &self,
        tx: &Transaction<'_>,
        feed: i64,
        publisher: &[Entry],
    ) -> Result<bool> {
        let latest = plan(tx, feed, publisher)?;
        let target = |item: &Item| (item.index, item.existing, item.changed);
        Ok(self.stale_ids == latest.stale_ids
            && self
                .items
                .iter()
                .map(target)
                .eq(latest.items.iter().map(target)))
    }
}

pub(super) struct Item {
    keys: Keys,
    existing: Option<i64>,
    hash: [u8; 32],
    pub index: usize,
    pub changed: bool,
    pub drop_entry: bool,
    pub tags: Vec<(String, String)>,
}

// Older databases contain only publisher payloads. Compare those directly
// until the first post-migration observation seeds the fingerprint. Any
// source fields are new because the legacy payload could not include them.
fn changed(tx: &Transaction<'_>, id: i64, entry: &Entry, hash: &[u8; 32]) -> Result<bool> {
    Ok(tx.prepare_cached("SELECT CASE WHEN publisher_hash IS NULL THEN ?10 OR
        (url,title,author,published_at,updated_at,content,
          (SELECT key FROM entry_keys WHERE entry_id=?1 AND key GLOB 'id:*' ORDER BY seen DESC LIMIT 1))
        IS NOT (?2,?3,?4,?5,?6,?7,?8)
        ELSE publisher_hash IS NOT ?9 END
        FROM entry_identities JOIN entries USING(id) WHERE id=?1")?
        .query_row(params![id,entry.url,entry.title,entry.author,entry.published_at,
            entry.updated_at,entry.content,nonempty(&entry.source_id).map(|s|format!("id:{s}")),hash,
            !entry.fields.is_empty()],
            |r|r.get(0)).optional()?.unwrap_or(false))
}

pub(super) fn plan(tx: &Transaction<'_>, feed: i64, entries: &[Entry]) -> Result<Plan> {
    // Collapse only exact identity repeats, keeping the last payload.
    let mut distinct = HashMap::new();
    for (index, entry) in entries.iter().enumerate() {
        distinct.insert(Keys::new(entry), index);
    }
    let mut ids = HashSet::new();
    let mut repeated = HashSet::new();
    for id in distinct.keys().filter_map(|k| k.id.as_ref()) {
        if !ids.insert(id) {
            repeated.insert(id);
        }
    }

    // Resolve against one snapshot. Reserve stronger matches before weaker
    // ones, with a deterministic tie break independent of response order.
    let mut claimed = HashSet::new();
    let mut matches = Vec::new();
    for (keys, &index) in &distinct {
        let repeated_id = keys.id.as_ref().is_some_and(|id| repeated.contains(id));
        let candidate = best_match(tx, feed, keys, repeated_id, &claimed)?;
        matches.push((keys, index, candidate));
    }
    matches.sort_by_key(|(keys, _, candidate)| {
        let rank = match candidate {
            Match::Found(c) => Some((c.strength, c.title_date, c.body)),
            _ => None,
        };
        (std::cmp::Reverse(rank), *keys)
    });
    let mut plan = Vec::new();
    let mut retry = Vec::new();
    let mut stale_ids = Vec::new();
    for (keys, index, candidate) in matches {
        match candidate {
            Match::Found(c) if claimed.insert(c.key) => plan.push((index, keys, Some(c.key))),
            Match::Found(c) => {
                // Split former aliases so a later link move follows the right ID.
                if c.strength != Strength::Fallback
                    && let Some(id) = &keys.id
                    && !repeated.contains(id)
                {
                    stale_ids.push((c.key, id.clone()));
                }
                retry.push((index, keys));
            }
            Match::Ambiguous => retry.push((index, keys)),
            Match::Missing => plan.push((index, keys, None)),
        }
    }
    // Reserve all first choices before considering alternatives. Re-query
    // only collisions so a shared link doesn't require a matrix of matches.
    for (index, keys) in retry {
        let repeated_id = keys.id.as_ref().is_some_and(|id| repeated.contains(id));
        let existing = match best_match(tx, feed, keys, repeated_id, &claimed)? {
            Match::Found(c) => {
                claimed.insert(c.key);
                Some(c.key)
            }
            Match::Ambiguous | Match::Missing => None,
        };
        plan.push((index, keys, existing));
    }
    plan.sort_by_key(|(index, _, _)| *index);
    let mut items = Vec::with_capacity(plan.len());
    for (index, keys, existing) in plan {
        let entry = &entries[index];
        let hash = Sha256::digest(serde_json::to_vec(entry).expect("serializable entry")).into();
        let changed = match existing {
            Some(id) => changed(tx, id, entry, &hash)?,
            None => true,
        };
        items.push(Item {
            keys: keys.clone(),
            existing,
            index,
            hash,
            changed,
            drop_entry: false,
            tags: vec![],
        });
    }
    Ok(Plan { items, stale_ids })
}

/// IDs stand for the order of arrival, and lists show the highest first. So that
/// the newest of several new articles comes first too, store it last. Without a date
/// for each, go by the response, as publishers list the newest first.
fn sort_by_arrival(items: &mut [Item], entries: &[Entry]) {
    let date = |item: &Item| {
        entries[item.index]
            .published_at
            .or(entries[item.index].updated_at)
    };
    let is_dated = items
        .iter()
        .filter(|item| item.existing.is_none())
        .all(|item| date(item).is_some());
    items.sort_by_key(|item| {
        (
            date(item).filter(|_| is_dated),
            std::cmp::Reverse(item.index),
        )
    });
}

pub(super) fn store(
    tx: &Transaction<'_>,
    feed: i64,
    entries: &[Entry],
    plan: Plan,
) -> Result<usize> {
    for (key, id) in plan.stale_ids {
        tx.execute(
            "DELETE FROM entry_keys WHERE entry_id=? AND key=?",
            (key, id),
        )?;
    }
    let mut added = 0;
    let mut changed = Vec::new();
    let mut items = plan.items;
    sort_by_arrival(&mut items, entries);
    for item in items {
        let existing = item.existing;
        let entry = &entries[item.index];
        let key = match existing {
            Some(key) => key,
            None => tx.query_row(
                "INSERT INTO entry_identities(feed_id) VALUES(?) RETURNING id",
                [feed],
                |r| r.get(0),
            )?,
        };
        remember(tx, feed, key, &item.keys)?;
        tx.prepare_cached(
            "UPDATE entry_identities SET publisher_hash=?1 WHERE id=?2 AND publisher_hash IS NOT ?1",
        )?.execute((item.hash,key))?;
        if item.drop_entry || existing.is_some() {
            tx.prepare_cached(
                "UPDATE entry_identities SET last_seen_at=unixepoch(), last_seen=(SELECT generation FROM feeds WHERE id=?1)
                WHERE id=?2 AND NOT EXISTS (SELECT 1 FROM entries WHERE id=?2)",
            )?
            .execute([feed, key])?;
        }
        if !item.changed {
            continue;
        }
        if item.drop_entry {
            // Check the star at commit time, even if it changed while Luau ran.
            tx.execute(
                "DELETE FROM entries WHERE id=?1 AND EXISTS
                    (SELECT 1 FROM entry_state WHERE entry_id=?1 AND starred_at IS NULL)",
                [key],
            )?;
            continue;
        }
        let fields = params![
            key,
            feed,
            entry.url,
            entry.title,
            entry.author,
            entry.published_at,
            entry.updated_at,
            entry.content
        ];
        if existing.is_none() {
            added += 1;
            tx.prepare_cached(
                "INSERT INTO entries(id,feed_id,url,title,author,published_at,updated_at,content)
                VALUES(?,?,?,?,?,?,?,?)",
            )?
            .execute(fields)?;
            tx.prepare_cached("INSERT INTO entry_state(entry_id,feed_id) VALUES(?,?)")?
                .execute([key, feed])?;
        } else {
            // UPDATE only. A missing payload is a tombstone.
            tx.prepare_cached("UPDATE entries SET url=?3,title=?4,author=?5,published_at=?6,updated_at=?7,content=?8
                WHERE id=?1 AND feed_id=?2 AND (url,title,author,published_at,updated_at,content)
                IS NOT (?3,?4,?5,?6,?7,?8)")?.execute(fields)?;
        }
        changed.push((key, entry));
        tx.execute(
            "DELETE FROM entry_tags WHERE entry_id=? AND origin!='manual'",
            [key],
        )?;
        for (name, origin) in item.tags {
            tx.prepare_cached("INSERT INTO tags(name) SELECT ?1 WHERE NOT EXISTS (SELECT 1 FROM transform_tag_names WHERE name=?1)")?
                .execute([&name])?;
            tx.prepare_cached(
                "INSERT INTO entry_tags(entry_id,tag_id,origin)
                SELECT e.id,t.tag_id,? FROM entries e,transform_tag_names t
                WHERE e.id=? AND t.name=? AND t.tag_id IS NOT NULL
                AND NOT EXISTS (SELECT 1 FROM removed_tags WHERE entry_id=e.id AND tag_id=t.tag_id)
                ON CONFLICT DO NOTHING",
            )?
            .execute((origin, key, name))?;
        }
    }
    super::fields::replace(tx, feed, &changed)?;
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{feeds::FeedConfig, storage::Storage};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[tokio::test]
    async fn source_fields_change_the_publisher_fingerprint_but_keep_the_identity() {
        use crate::feeds::FieldValue;

        let dir = tempfile::tempdir().unwrap();
        let db = Storage::open(dir.path()).await.unwrap();
        let config = FeedConfig::builtin("https://example.org/".into());
        let feed = db.add_feed(config, None).await.unwrap();
        db.write(move |db| {
            let tx = db.transaction()?;
            let mut entry = Entry {
                title: Some("Story".into()),
                ..Default::default()
            };
            let observe = |entry: &Entry| plan(&tx, feed, std::slice::from_ref(entry));
            let first = observe(&entry)?;
            // The pre-fields publisher fingerprint must still match on upgrade.
            let previous = concat!(
                r#"{"source_id":null,"url":null,"title":"Story","author":null,"#,
                r#""published_at":null,"updated_at":null,"content":null}"#,
            );
            let hash: [u8; 32] = Sha256::digest(previous).into();
            assert_eq!(first.items[0].hash, hash);
            assert_eq!(store(&tx, feed, std::slice::from_ref(&entry), first)?, 1);
            let original = observe(&entry)?;
            let id = original.items[0].existing.unwrap();
            assert!(!original.items[0].changed);

            tx.execute(
                "UPDATE entry_identities SET publisher_hash=NULL WHERE id=?1",
                [id],
            )?;
            assert!(!observe(&entry)?.items[0].changed);
            // First observation on a legacy row, then a value-only update and removal.
            for points in [Some(0.0), Some(42.0), None] {
                entry.fields.clear();
                if let Some(n) = points {
                    entry
                        .fields
                        .insert("scores.points".into(), FieldValue::Number(n));
                }
                let update = observe(&entry)?;
                assert_eq!(update.items[0].existing, Some(id));
                assert!(update.items[0].changed, "{points:?}");
                assert_eq!(store(&tx, feed, std::slice::from_ref(&entry), update)?, 0);
                assert!(!observe(&entry)?.items[0].changed);
            }
            Ok(())
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn work_per_entry_stays_bounded_as_shared_history_grows() {
        let dir = tempfile::tempdir().unwrap();
        let db = Storage::open(dir.path()).await.unwrap();
        let config = FeedConfig::builtin("https://example.org/".into());
        let feed = db.add_feed(config, None).await.unwrap();
        let entry = |id: &str, title: usize| Entry {
            source_id: Some(id.into()),
            url: Some("home".into()),
            title: Some(title.to_string()),
            ..Default::default()
        };
        let mut steps = Vec::new();
        for round in 0..3 {
            let work = db
                .write(move |db| {
                    let tx = db.transaction()?;
                    // Also one GUID for all, the other way to share a key.
                    let history: Vec<_> = (0..2_000)
                        .map(|i| entry("same", round * 2_000 + i))
                        .collect();
                    let planned = plan(&tx, feed, &history)?;
                    store(&tx, feed, &history, planned)?;
                    tx.commit()?;
                    let count = Arc::new(AtomicUsize::new(0));
                    let seen = count.clone();
                    let step = move || {
                        seen.fetch_add(1, Ordering::Relaxed);
                        false
                    };
                    db.progress_handler(10, Some(step))?;
                    let tx = db.transaction()?;
                    let known = plan(&tx, feed, &[entry("same", 1)])?;
                    let new = plan(&tx, feed, &[entry("other", 999_999)])?;
                    drop(tx);
                    db.progress_handler(0, None::<fn() -> bool>)?;
                    assert_eq!(known.items[0].existing, Some(1_999));
                    assert_eq!(new.items[0].existing, None);
                    Ok(count.load(Ordering::Relaxed))
                })
                .await
                .unwrap();
            steps.push(work);
        }
        assert!(steps[0] > 0 && steps[2] <= steps[0] * 11 / 10, "{steps:?}");
    }
}
