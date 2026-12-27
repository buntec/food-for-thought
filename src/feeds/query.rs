//! Single-feed article field queries. Ordinary lists and FTS keep their existing plans.
use super::{EntryFilter, FieldDefinition, FieldType, FieldValue, fields, plugin, state};
use crate::storage::{Storage, StorageError};
use rusqlite::{Error::InvalidQuery, Result, Transaction, params_from_iter, types::Value};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct FieldSort {
    pub key: String,
    #[serde(rename = "type", deserialize_with = "sort_type")]
    pub kind: FieldType,
    pub descending: bool,
}

// A sort names its type with a string. Serde's default enum decoder
// would also accept an object such as {"number":null}.
fn sort_type<'de, D: serde::Deserializer<'de>>(input: D) -> Result<FieldType, D::Error> {
    use serde::{Deserialize, de::IntoDeserializer};
    FieldType::deserialize(String::deserialize(input)?.into_deserializer())
}

#[derive(Clone, Debug)]
pub enum FieldTest {
    Equal(FieldValue),
    NotEqual(f64),
    Less(f64),
    AtMost(f64),
    Greater(f64),
    AtLeast(f64),
    Between(f64, f64),
    Before(i64),
    After(i64),
    During(i64, i64),
    Contains(String),
    Prefix(String),
}

#[derive(Clone, Debug, Default)]
pub struct FieldQuery {
    pub filter: EntryFilter,
    pub predicates: Vec<(String, FieldTest)>,
    pub sort: Option<FieldSort>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FieldCursor {
    pub feed_id: i64,
    pub sort: Option<FieldSort>,
    /// None for a missing observation or ordinary arrival order.
    pub value: Option<FieldValue>,
    pub id: i64,
}

#[derive(Debug)]
pub struct FieldPage {
    pub snapshot: i64,
    pub next: Option<FieldCursor>,
    pub ids: Vec<i64>,
    pub definitions: BTreeMap<String, FieldDefinition>,
    /// Entries with no observations are absent.
    pub values: BTreeMap<i64, BTreeMap<String, FieldValue>>,
}

fn text(s: &str) -> Result<Value> {
    if s.len() > plugin::TEXT_LIMIT || s.contains('\0') || s.trim().is_empty() {
        return Err(InvalidQuery);
    }
    Ok(s.to_owned().into())
}

fn number(n: f64) -> Result<Value> {
    n.is_finite().then_some(n.into()).ok_or(InvalidQuery)
}

fn timestamp(t: i64) -> Result<Value> {
    plugin::DATES
        .contains(&t)
        .then_some(t.into())
        .ok_or(InvalidQuery)
}

fn scalar(value: &FieldValue) -> Result<(FieldType, Value)> {
    Ok(match value {
        FieldValue::Number(n) => (FieldType::Number, number(*n)?),
        FieldValue::Timestamp(t) => (FieldType::Timestamp, timestamp(*t)?),
        FieldValue::Text(s) => (FieldType::Text, text(s)?),
        FieldValue::Boolean(b) => (FieldType::Boolean, i64::from(*b).into()),
    })
}

impl FieldTest {
    // The only SQL fragments contributed by a predicate. instr() takes a
    // literal substring, so wildcard and escape characters have no syntax.
    fn compile(&self, seek: bool) -> Result<(FieldType, &'static str, Vec<Value>)> {
        use FieldType::*;
        // Keep the tuple cursor as the first range term on the ordered index.
        // SQLite can prefer BETWEEN or equality over that seek and rescan
        // the entire range or tie group on every continuation.
        const RANGE: &str = "value>=? AND value<=?";
        Ok(match self {
            Self::Equal(v) => {
                let (kind, value) = scalar(v)?;
                if seek {
                    (kind, RANGE, vec![value.clone(), value])
                } else {
                    (kind, "value=?", vec![value])
                }
            }
            Self::NotEqual(n) => (Number, "value<>?", vec![number(*n)?]),
            Self::Less(n) => (Number, "value<?", vec![number(*n)?]),
            Self::AtMost(n) => (Number, "value<=?", vec![number(*n)?]),
            Self::Greater(n) => (Number, "value>?", vec![number(*n)?]),
            Self::AtLeast(n) => (Number, "value>=?", vec![number(*n)?]),
            Self::Between(a, b) if a <= b => (Number, RANGE, vec![number(*a)?, number(*b)?]),
            Self::Before(t) => (Timestamp, "value<?", vec![timestamp(*t)?]),
            Self::After(t) => (Timestamp, "value>?", vec![timestamp(*t)?]),
            Self::During(a, b) if a <= b => {
                (Timestamp, RANGE, vec![timestamp(*a)?, timestamp(*b)?])
            }
            Self::Contains(s) => (Text, "instr(value,?)>0", vec![text(s)?]),
            Self::Prefix(s) => (Text, "instr(value,?)=1", vec![text(s)?]),
            _ => return Err(InvalidQuery),
        })
    }
}

struct Scope<'a> {
    feed: i64,
    filter: &'a EntryFilter,
    after: Option<&'a FieldCursor>,
    predicates: Vec<Predicate<'a>>,
}

struct Predicate<'a> {
    key: &'a str,
    comparison: &'static str,
    operands: Vec<Value>,
}

impl FieldQuery {
    pub const MAX_PREDICATES: usize = 16;

    fn scope<'a>(
        &'a self,
        tx: &Transaction<'_>,
        after: Option<&'a FieldCursor>,
    ) -> Result<(Scope<'a>, BTreeMap<String, FieldDefinition>)> {
        let feed = self.filter.feed_id.ok_or(InvalidQuery)?;
        if self.predicates.len() > Self::MAX_PREDICATES
            || (self.predicates.is_empty() && self.sort.is_none())
        {
            return Err(InvalidQuery);
        }
        let definitions = fields::definitions(tx, feed)?;
        let check = |key: &str, kind| {
            if key.split_once('.').is_some_and(|(plugin, name)| {
                crate::plugins::valid_name(plugin) && crate::plugins::valid_name(name)
            }) && definitions.get(key).is_some_and(|d| d.kind == kind)
            {
                Ok(())
            } else {
                Err(InvalidQuery)
            }
        };
        if let Some(sort) = &self.sort {
            check(&sort.key, sort.kind)?;
        }
        let mut predicates = Vec::new();
        for (key, test) in &self.predicates {
            let seek = after.is_some() && self.sort.as_ref().is_some_and(|sort| sort.key == *key);
            let (kind, comparison, operands) = test.compile(seek)?;
            check(key, kind)?;
            predicates.push(Predicate {
                key,
                comparison,
                operands,
            });
        }
        Ok((
            Scope {
                feed,
                filter: &self.filter,
                after,
                predicates,
            },
            definitions,
        ))
    }

    /// Read the page and its values with the same snapshot as the caller's
    /// article metadata. Repeat the first snapshot and query on continuation.
    /// A boundary is the saved tuple, even if the article has changed or gone.
    pub fn page(
        &self,
        tx: &Transaction<'_>,
        snapshot: Option<i64>,
        after: Option<&FieldCursor>,
        limit: u16,
    ) -> Result<FieldPage> {
        if !(1..=200).contains(&limit) || snapshot.is_some_and(|s| s < 0) {
            return Err(InvalidQuery);
        }
        let (scope, definitions) = self.scope(tx, after)?;
        let sort_key = self.sort.as_ref().map(|sort| sort.key.as_str());
        let requires_value = scope.predicates.iter().any(|p| Some(p.key) == sort_key);
        if let Some(cursor) = after
            && (cursor.feed_id != scope.feed
                || cursor.sort != self.sort
                || cursor.id <= 0
                || snapshot.is_none_or(|s| cursor.id > s)
                || (self.sort.is_none() && cursor.value.is_some())
                || (requires_value && cursor.value.is_none()))
        {
            return Err(InvalidQuery);
        }
        let latest = state::snapshot(tx)?;
        let snapshot = snapshot.unwrap_or(latest).min(latest);
        let size = usize::from(limit) + 1;
        let mut ids = Vec::with_capacity(size);
        // Seek the observation index first. Only pay for the missing tail
        // when the ordered scan runs out. A missing cursor skips that scan.
        if let Some(sort) = &self.sort
            && after.is_none_or(|c| c.value.is_some())
        {
            read_ids(tx, scope.ordered(sort, snapshot, size)?, &mut ids)?;
        }
        if ids.len() < size && !requires_value {
            read_ids(
                tx,
                scope.arrivals(sort_key, snapshot, size - ids.len()),
                &mut ids,
            )?;
        }
        let more = ids.len() == size;
        ids.truncate(limit.into());
        let values = fields::values(tx, &ids)?;
        let next = ids.last().filter(|_| more).map(|&id| FieldCursor {
            feed_id: scope.feed,
            sort: self.sort.clone(),
            value: sort_key.and_then(|key| values.get(&id)?.get(key)).cloned(),
            id,
        });
        Ok(FieldPage {
            snapshot,
            next,
            ids,
            definitions,
            values,
        })
    }
}

fn read_ids(
    tx: &Transaction<'_>,
    (sql, args): (String, Vec<Value>),
    ids: &mut Vec<i64>,
) -> Result<()> {
    let mut stmt = tx.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(args))?;
    while let Some(row) = rows.next()? {
        ids.push(row.get(0)?);
    }
    Ok(())
}

impl Scope<'_> {
    fn narrow(&self, sql: &mut String, args: &mut Vec<Value>, ordered: Option<&str>) {
        // The feed is fixed. Probe its folder once and check tag membership
        // by entry ID. The general IN subqueries can build library-wide lists
        // on every page and displace the ordered field scan.
        let mut filter = *self.filter;
        if let Some(folder) = filter.folder_id.take() {
            sql.push_str(" AND (SELECT folder_id FROM feeds WHERE id=?)=?");
            args.extend([self.feed.into(), folder.into()]);
        }
        if let Some(tag) = filter.tag_id.take() {
            sql.push_str(
                " AND EXISTS (SELECT 1 FROM entry_tags WHERE entry_id=s.entry_id AND tag_id=?)",
            );
            args.push(tag.into());
        }
        filter.narrow(sql, args);
        for p in &self.predicates {
            // On the ordered scan the observation is already in scope, so a
            // range on the sort key can use the same covering index.
            if ordered == Some(p.key) {
                sql.push_str(" AND ");
                sql.push_str(p.comparison);
            } else {
                sql.push_str(
                    " AND EXISTS (SELECT 1 FROM entry_fields
                    WHERE entry_id=s.entry_id AND feed_id=s.feed_id AND key=? AND ",
                );
                args.push(p.key.to_owned().into());
                sql.push_str(p.comparison);
                sql.push(')');
            }
            args.extend_from_slice(&p.operands);
        }
    }

    fn ordered(
        &self,
        sort: &FieldSort,
        snapshot: i64,
        limit: usize,
    ) -> Result<(String, Vec<Value>)> {
        let mut sql = String::from(
            "SELECT f.entry_id FROM entry_fields f CROSS JOIN entry_state s ON s.entry_id=f.entry_id
             WHERE f.feed_id=? AND f.key=? AND f.entry_id<=?");
        let mut args = vec![self.feed.into(), sort.key.clone().into(), snapshot.into()];
        if let Some(c) = self.after {
            let (kind, value) = scalar(c.value.as_ref().ok_or(InvalidQuery)?)?;
            if kind != sort.kind {
                return Err(InvalidQuery);
            }
            sql.push_str(if sort.descending {
                " AND (f.value,f.entry_id)<(?,?)"
            } else {
                " AND (f.value,f.entry_id)>(?,?)"
            });
            args.extend([value, c.id.into()]);
        }
        self.narrow(&mut sql, &mut args, Some(&sort.key));
        sql.push_str(if sort.descending {
            " ORDER BY f.value DESC,f.entry_id DESC LIMIT ?"
        } else {
            " ORDER BY f.value,f.entry_id LIMIT ?"
        });
        args.push((limit as i64).into());
        Ok((sql, args))
    }

    fn arrivals(&self, missing: Option<&str>, snapshot: i64, limit: usize) -> (String, Vec<Value>) {
        let mut sql = String::from("SELECT s.entry_id FROM entry_state s WHERE s.entry_id<=?");
        let before = self.after.filter(|c| c.value.is_none()).map(|c| c.id);
        let mut args = vec![before.map_or(snapshot, |id| snapshot.min(id - 1)).into()];
        if let Some(key) = missing {
            sql.push_str(
                " AND NOT EXISTS (SELECT 1 FROM entry_fields
                WHERE entry_id=s.entry_id AND feed_id=s.feed_id AND key=?)",
            );
            args.push(key.to_owned().into());
        }
        self.narrow(&mut sql, &mut args, None);
        sql.push_str(" ORDER BY s.entry_id DESC LIMIT ?");
        args.push((limit as i64).into());
        (sql, args)
    }
}

impl Storage {
    /// Recheck the catalog and predicates under the writer lock. Require at
    /// least one predicate here. Use mark_read for unfiltered scopes.
    pub async fn mark_fields_read(
        &self,
        query: FieldQuery,
        snapshot: i64,
    ) -> Result<usize, StorageError> {
        if snapshot < 0 || query.predicates.is_empty() {
            return Err(InvalidQuery.into());
        }
        self.write(move |db| {
            let tx = db.transaction()?;
            let (scope, _) = query.scope(&tx, None)?;
            let mut sql = String::from(state::MARK_READ);
            let mut args = vec![snapshot.into()];
            scope.narrow(&mut sql, &mut args, None);
            let count = tx.execute(&sql, params_from_iter(args))?;
            tx.commit()?;
            Ok(count)
        })
        .await
    }
}
