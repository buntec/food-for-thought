use super::{Entry, FetchError, FetchResult, MAX_ENTRIES, PluginSource, identity, plugin};
use crate::storage::{Storage, StorageError};
use rusqlite::params;
use serde_json::Value;

#[derive(serde::Deserialize, serde::Serialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Transform {
    pub name: String,
    #[serde(default = "empty_config", deserialize_with = "parse_config")]
    pub config: Value,
}

fn parse_config<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Value, D::Error> {
    let raw: &serde_json::value::RawValue = serde::Deserialize::deserialize(de)?;
    PluginSource::parse_config(raw.get()).map_err(serde::de::Error::custom)
}

/// The only field that transforms add to those of a source entry.
pub(crate) const TAGS: &str = "tags";

fn empty_config() -> Value {
    serde_json::json!({})
}

pub(crate) fn output(
    mut value: Value,
    previous: &Entry,
) -> Result<Option<(Entry, Vec<String>)>, String> {
    if value.is_null() {
        return Ok(None);
    }
    let tags = match value.as_object_mut().and_then(|v| v.remove(TAGS)) {
        None => vec![],
        Some(Value::Object(map)) if map.is_empty() => vec![],
        Some(Value::Array(tags)) => tags
            .into_iter()
            .map(|tag| {
                tag.as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.contains('\0'))
                    .map(str::to_owned)
                    .ok_or_else(|| "tags must contain nonblank strings".to_string())
            })
            .collect::<Result<_, _>>()?,
        _ => return Err("tags must be a dense array".into()),
    };
    Ok(Some((plugin::entry(value, Some(previous))?, tags)))
}

impl PluginSource {
    pub async fn apply_transform(
        &self,
        name: &str,
        config: &Value,
        current: &Entry,
    ) -> Result<Option<(Entry, Vec<String>)>, crate::plugins::PluginError> {
        let mut input = serde_json::to_value(current).expect("serializable entry");
        let fields = input.as_object_mut().unwrap();
        fields.retain(|_, v| !v.is_null());
        if let Some(id) = fields.remove("source_id") {
            fields.insert("id".into(), id);
        }
        let mut result = self
            .plugins
            .transform(&self.host, name, config, &input, |value| {
                output(value, current)
            })
            .await?;
        if let Some((entry, _)) = &mut result {
            entry.source_id = current.source_id.clone();
        }
        Ok(result)
    }
}

pub(super) struct Batch {
    pub result: FetchResult,
    pub plan: identity::Plan,
    warning: Option<String>,
    retry: Option<i64>,
}

impl Batch {
    pub fn record(&self, tx: &rusqlite::Transaction<'_>, feed: i64) -> rusqlite::Result<()> {
        if let Some(message) = &self.warning {
            tx.execute(
                "UPDATE feeds SET last_error=?1,
                retry_after_until=last_success_at+?2,
                next_fetch_at=max(next_fetch_at,last_success_at+coalesce(?2,0)) WHERE id=?3",
                params![message, self.retry, feed],
            )?;
        }
        Ok(())
    }
}

pub(super) async fn prepare(
    db: &Storage,
    feed: Option<i64>,
    url: &str,
    mut result: FetchResult,
    plugins: Option<&PluginSource>,
) -> Result<Batch, StorageError> {
    if result.entries.len() > MAX_ENTRIES {
        result.entries.truncate(MAX_ENTRIES);
        result.truncated = true;
    }
    if result.truncated {
        tracing::warn!(feed, "using only the first {MAX_ENTRIES} entries of a feed");
    }
    let (mut batch, chain) = db
        .read(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let plan = identity::plan(&tx, feed.unwrap_or(0), &result.entries)?;
            let mut chain = assignments(&tx, None)?;
            if feed.is_some() {
                chain.extend(assignments(&tx, feed)?);
            }
            Ok((
                Batch {
                    result,
                    plan,
                    warning: None,
                    retry: None,
                },
                chain,
            ))
        })
        .await?;
    if chain.is_empty() {
        return Ok(batch);
    }
    let Some(source) = plugins else {
        return Err(StorageError::MissingRuntime);
    };
    let mut limited = std::collections::HashSet::new();
    'entries: for item in &mut batch.plan.items {
        if !item.changed {
            continue;
        }
        let original = &mut batch.result.entries[item.index];
        let mut current = original.clone();
        let mut contributions = Vec::new();
        for step in &chain {
            if limited.contains(&step.name) {
                continue 'entries;
            }
            let mut config = step.config.clone();
            config["url"] = url.into();
            match source.apply_transform(&step.name, &config, &current).await {
                Ok(Some((edited, tags))) => {
                    current = edited;
                    for tag in tags {
                        contributions.push((tag, format!("transform:{}", step.name)));
                    }
                }
                Ok(None) => {
                    item.drop_entry = true;
                    continue 'entries;
                }
                Err(error) => {
                    if error.rate_limit.is_some() {
                        limited.insert(&step.name);
                    }
                    let entry = item.index + 1;
                    // The text belongs to the plugin, which knows the feed's address and
                    // its own options. Keep it in the library.
                    tracing::warn!(
                        feed,
                        plugin = step.name,
                        entry,
                        line = error.line(),
                        "transform failed, see the feed's last error"
                    );
                    let error = FetchError::Plugin(error);
                    let message = format!("entry {entry}: {error}");
                    batch.warning.get_or_insert(message);
                    batch.retry = batch.retry.max(error.retry_delay());
                    continue 'entries;
                }
            }
        }
        item.tags = contributions;
        *original = current;
    }
    Ok(batch)
}

impl Storage {
    pub async fn transforms(&self, feed: Option<i64>) -> Result<Vec<Transform>, StorageError> {
        self.read(move |db| {
            let tx = db.unchecked_transaction()?;
            check_feed(&tx, feed)?;
            assignments(&tx, feed)
        })
        .await
    }

    pub async fn set_transforms(
        &self,
        feed: Option<i64>,
        steps: Vec<Transform>,
    ) -> Result<(), StorageError> {
        self.write(move |db| {
            let tx = db.transaction()?;
            check_feed(&tx, feed)?;
            tx.execute("DELETE FROM transforms WHERE feed_id IS ?", [feed])?;
            for (position, step) in steps.into_iter().enumerate() {
                tx.execute(
                    "INSERT INTO transforms(feed_id,position,name,config) VALUES(?,?,?,?)",
                    params![feed, position as i64, step.name, step.config.to_string()],
                )?;
            }
            tx.commit()
        })
        .await
    }
}

fn check_feed(db: &rusqlite::Connection, feed: Option<i64>) -> rusqlite::Result<()> {
    if let Some(id) = feed {
        db.query_row("SELECT id FROM feeds WHERE id=?", [id], |_| Ok(()))?;
    }
    Ok(())
}

fn assignments(db: &rusqlite::Connection, feed: Option<i64>) -> rusqlite::Result<Vec<Transform>> {
    db.prepare("SELECT name,config FROM transforms WHERE feed_id IS ? ORDER BY position")?
        .query_map([feed], |row| {
            let config: String = row.get(1)?;
            Ok(Transform {
                name: row.get(0)?,
                config: serde_json::from_str(&config).map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        1,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?,
            })
        })?
        .collect()
}
