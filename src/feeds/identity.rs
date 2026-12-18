use super::Entry;
use rusqlite::{Result, Transaction, params};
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
    let digest = Sha256::digest(data.to_string());
    use std::fmt::Write;
    let mut key = String::from("hash:");
    for byte in digest {
        write!(key, "{byte:02x}").unwrap();
    }
    key
}

fn matches(tx: &Transaction<'_>, feed: i64, key: &str) -> Result<Vec<i64>> {
    tx.prepare_cached("SELECT entry_id FROM entry_keys WHERE feed_id=? AND key=?")?
        .query_map((feed, key), |row| row.get(0))?
        .collect()
}

fn unique(ids: &[i64]) -> Option<i64> {
    match ids {
        [id] => Some(*id),
        _ => None,
    }
}

// Detect collisions across the whole response before the first upsert.
// Exact repeats of the same pair are harmless.
pub(super) fn store(tx: &Transaction<'_>, feed: i64, entries: &[Entry]) -> Result<usize> {
    let keys: Vec<_> = entries
        .iter()
        .map(|e| {
            (
                nonempty(&e.source_id).map(|id| format!("id:{id}")),
                fallback(e),
            )
        })
        .collect();
    let mut partners = HashMap::new();
    let mut repeated = HashSet::new();
    for (id, alt) in &keys {
        if let Some(id) = id {
            for (key, other) in [(id, alt), (alt, id)] {
                if partners
                    .insert(key, other)
                    .is_some_and(|previous| previous != other)
                {
                    repeated.insert(key);
                }
            }
        }
    }

    let mut added = 0;
    for (entry, (id, alt)) in entries.iter().zip(&keys) {
        let by_alt = matches(tx, feed, alt)?;
        let existing = if let Some(id) = id {
            let by_id = matches(tx, feed, id)?;
            // A repeated ID is useful only together with its fallback.
            by_id
                .iter()
                .find(|n| by_alt.contains(n))
                .copied()
                .or_else(|| {
                    if repeated.contains(id) {
                        None
                    } else {
                        unique(&by_id)
                    }
                })
                .or_else(|| {
                    if repeated.contains(alt) {
                        None
                    } else {
                        unique(&by_alt)
                    }
                })
        } else {
            by_alt.into_iter().min()
        };
        let key = match existing {
            Some(key) => key,
            None => {
                added += 1;
                tx.query_row(
                    "INSERT INTO entry_identities(feed_id) VALUES(?) RETURNING id",
                    [feed],
                    |r| r.get(0),
                )?
            }
        };
        for alias in id.iter().chain([alt]) {
            tx.prepare_cached(
                "INSERT INTO entry_keys(feed_id,key,entry_id) VALUES(?,?,?) ON CONFLICT DO NOTHING",
            )?
            .execute(params![feed, alias, key])?;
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
            tx.prepare_cached(
                "INSERT INTO entries(id,feed_id,url,title,author,published_at,updated_at,content)
                VALUES(?,?,?,?,?,?,?,?)",
            )?
            .execute(fields)?;
            tx.prepare_cached("INSERT INTO entry_state(entry_id) VALUES(?)")?
                .execute([key])?;
        } else {
            // UPDATE only. A missing payload is a tombstone.
            tx.prepare_cached("UPDATE entries SET url=?3,title=?4,author=?5,published_at=?6,updated_at=?7,content=?8
                WHERE id=?1 AND feed_id=?2 AND (url,title,author,published_at,updated_at,content)
                IS NOT (?3,?4,?5,?6,?7,?8)")?.execute(fields)?;
        }
    }
    Ok(added)
}
