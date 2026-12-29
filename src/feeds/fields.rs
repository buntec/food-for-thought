//! Article fields contributed by plugin hooks. Keys in the host include the plugin name.
pub(crate) mod extract;
use crate::storage::{Storage, StorageError};
use rusqlite::{Connection, Result, ToSql, Transaction, params, params_from_iter};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    Number,
    Text,
    Boolean,
    Timestamp,
}

impl FieldType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Number => "number",
            Self::Text => "text",
            Self::Boolean => "boolean",
            Self::Timestamp => "timestamp",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct FieldDefinition {
    #[serde(rename = "type")]
    pub kind: FieldType,
    pub label: String,
}

/// Values serialize as scalars. Use the declaration to distinguish seconds from numbers.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(untagged)]
pub enum FieldValue {
    Number(f64),
    Text(String),
    Boolean(bool),
    // Unix seconds already share the TypeScript number variant.
    #[cfg_attr(test, ts(skip))]
    Timestamp(i64),
}

type Definitions = BTreeMap<String, FieldDefinition>;
type Values = BTreeMap<i64, BTreeMap<String, FieldValue>>;

impl FieldType {
    fn read(row: &rusqlite::Row<'_>, column: usize) -> Result<Self> {
        match row.get::<_, String>(column)?.as_str() {
            "number" => Ok(Self::Number),
            "text" => Ok(Self::Text),
            "boolean" => Ok(Self::Boolean),
            "timestamp" => Ok(Self::Timestamp),
            _ => Err(rusqlite::Error::InvalidQuery),
        }
    }
}

impl FieldValue {
    fn sql(&self) -> (FieldType, &dyn ToSql) {
        match self {
            Self::Number(n) => (FieldType::Number, n),
            Self::Text(text) => (FieldType::Text, text),
            Self::Boolean(b) => (FieldType::Boolean, b),
            Self::Timestamp(t) => (FieldType::Timestamp, t),
        }
    }
}

impl Storage {
    /// The catalog includes keys without observations.
    pub async fn field_definitions(&self, feed: i64) -> Result<Definitions, StorageError> {
        self.read(move |db| {
            let tx = db.unchecked_transaction()?;
            tx.query_row("SELECT 1 FROM feeds WHERE id=?", [feed], |_| Ok(()))?;
            definitions(&tx, feed)
        })
        .await
    }

    /// One query for a whole page. Entries without values are absent.
    pub async fn entry_fields(&self, ids: Vec<i64>) -> Result<Values, StorageError> {
        self.read(move |db| values(db, &ids)).await
    }
}

pub(crate) fn definitions(db: &Connection, feed: i64) -> Result<Definitions> {
    db.prepare_cached("SELECT key,kind,label FROM feed_fields WHERE feed_id=?")?
        .query_map([feed], |row| {
            Ok((
                row.get(0)?,
                FieldDefinition {
                    kind: FieldType::read(row, 1)?,
                    label: row.get(2)?,
                },
            ))
        })?
        .collect()
}

pub(crate) fn values(db: &Connection, ids: &[i64]) -> Result<Values> {
    let mut query = db.prepare_cached(
        "SELECT entry_id,key,kind,value FROM entry_fields
         WHERE entry_id IN (SELECT value FROM json_each(?))",
    )?;
    read_values(query.query([serde_json::to_string(ids).expect("integer IDs")])?)
}

fn read_values(mut rows: rusqlite::Rows<'_>) -> Result<Values> {
    let mut fields = Values::new();
    while let Some(row) = rows.next()? {
        let value = match FieldType::read(row, 2)? {
            FieldType::Number => FieldValue::Number(row.get(3)?),
            FieldType::Text => FieldValue::Text(row.get(3)?),
            FieldType::Boolean => FieldValue::Boolean(row.get(3)?),
            FieldType::Timestamp => FieldValue::Timestamp(row.get(3)?),
        };
        fields
            .entry(row.get(0)?)
            .or_default()
            .insert(row.get(1)?, value);
    }
    Ok(fields)
}

fn owner(key: &str) -> &str {
    key.split_once('.').map_or("", |(plugin, _)| plugin)
}

/// Reconcile only manifests we actually saw. A missing file is not a
/// declaration of zero fields. A type change cascades before the new insert.
pub(super) fn reconcile(
    tx: &Transaction<'_>,
    feed: i64,
    observed: &BTreeSet<String>,
    incoming: &Definitions,
    snapshot: Option<&Definitions>,
) -> Result<()> {
    let active = active(tx, feed)?;
    let previous = definitions(tx, feed)?;
    // A reassignment can publish a different manifest under the same name
    // while hooks run. Keep that plugin's whole catalog together, including
    // deletions. Merging individual keys could also exceed the 16-key limit.
    let mut concurrent = BTreeSet::new();
    if let Some(before) = snapshot {
        for key in before.keys().chain(previous.keys()) {
            if before.get(key) != previous.get(key) {
                concurrent.insert(owner(key));
            }
        }
    }
    for (key, old) in &previous {
        if !active.contains(owner(key))
            || (observed.contains(owner(key))
                && !concurrent.contains(owner(key))
                && incoming.get(key).is_none_or(|new| new.kind != old.kind))
        {
            tx.prepare_cached("DELETE FROM feed_fields WHERE feed_id=? AND key=?")?
                .execute((feed, key))?;
        }
    }
    for (key, def) in incoming {
        if active.contains(owner(key))
            && !concurrent.contains(owner(key))
            && previous.get(key) != Some(def)
        {
            tx.prepare_cached(
                "INSERT INTO feed_fields(feed_id,key,kind,label) VALUES(?,?,?,?)
                 ON CONFLICT(feed_id,key) DO UPDATE SET label=excluded.label",
            )?
            .execute(params![feed, key, def.kind.as_str(), def.label])?;
        }
    }
    Ok(())
}

/// Assignment changes and fetches can overlap. Check ownership again in the
/// writer so an old batch cannot reinstall a removed transform's fields.
fn active(tx: &Transaction<'_>, feed: i64) -> Result<BTreeSet<String>> {
    tx.prepare_cached(
        "SELECT name FROM transforms WHERE feed_id IS NULL OR feed_id=?1
         UNION SELECT substr(source,8) FROM feeds WHERE id=?1 AND source LIKE 'plugin:%'",
    )?
    .query_map([feed], |r| r.get(0))?
    .collect()
}

pub(super) fn replace(
    tx: &Transaction<'_>,
    feed: i64,
    changed: &[(i64, &super::Entry)],
) -> Result<()> {
    if changed.is_empty() {
        return Ok(());
    }
    let ids: Vec<_> = changed.iter().map(|(id, _)| *id).collect();
    tx.execute(
        "DELETE FROM entry_fields WHERE entry_id IN (SELECT value FROM json_each(?))",
        [serde_json::to_string(&ids).expect("integer IDs")],
    )?;
    // Retention may have removed the payload while hooks ran. An assignment
    // may also have removed or retyped a field. Only write compatible values.
    // Bind native values in bounded batches to preserve exact f64 values
    // and avoid a separate statement for every article.
    let mut pending = changed.iter().flat_map(|(id, entry)| {
        entry.fields.iter().map(move |(key, field)| {
            let (kind, value) = field.sql();
            (*id, key, kind.as_str(), value)
        })
    });
    loop {
        let rows: Vec<_> = pending.by_ref().take(128).collect();
        if rows.is_empty() {
            break;
        }
        let placeholders = vec!["(?,?,?,?)"; rows.len()].join(",");
        let sql = format!(
            "WITH incoming(id,key,kind,value) AS (VALUES {placeholders})
             INSERT INTO entry_fields(entry_id,feed_id,key,kind,value)
             SELECT i.id,e.feed_id,i.key,i.kind,i.value FROM incoming i
             JOIN entries e ON e.id=i.id
             JOIN feed_fields f ON f.feed_id=e.feed_id AND f.key=i.key AND f.kind=i.kind
             WHERE e.feed_id=?"
        );
        let args = rows
            .iter()
            .flat_map(|(id, key, kind, value)| [id as &dyn ToSql, *key, kind, *value]);
        tx.prepare_cached(&sql)?
            .execute(params_from_iter(args.chain([&feed as &dyn ToSql])))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
