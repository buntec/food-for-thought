use super::{Entry, FetchError, FetchResult, PluginSource, identity, plugin};
use crate::storage::{Storage, StorageError};
use rusqlite::params;
use serde_json::Value;

#[derive(serde::Deserialize, serde::Serialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Transform {
    pub name: String,
    #[serde(default = "empty_config")]
    pub config: Value,
}

fn empty_config() -> Value {
    serde_json::json!({})
}

fn output(mut value: Value) -> Result<Option<(Entry, Vec<String>)>, String> {
    if value.is_null() {
        return Ok(None);
    }
    let tags = match value.as_object_mut().and_then(|v| v.remove("tags")) {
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
    Ok(Some((plugin::entry(value)?, tags)))
}

pub(super) struct Batch {
    pub result: FetchResult,
    pub plan: identity::Plan,
    warning: Option<String>,
    retry: Option<u64>,
}

impl Batch {
    pub fn record(&self, tx: &rusqlite::Transaction<'_>, feed: i64) -> rusqlite::Result<()> {
        if let Some(message) = &self.warning {
            tx.execute(
                "UPDATE feeds SET last_error=?1,
                retry_after_until=last_success_at+?2,
                next_fetch_at=max(next_fetch_at,last_success_at+coalesce(?2,0)) WHERE id=?3",
                params![message, self.retry.map(|s| s as i64 + 1), feed],
            )?;
        }
        Ok(())
    }
}

pub(super) async fn prepare(
    db: &Storage,
    feed: Option<i64>,
    url: &str,
    result: FetchResult,
    plugins: Option<&PluginSource>,
) -> Result<Batch, StorageError> {
    let (mut batch, chain) = db
        .read(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let plan = identity::plan(&tx, feed.unwrap_or(0), &result.entries)?;
            let chain = assignments(&tx, feed)?;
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
    for item in &mut batch.plan.items {
        if !item.changed {
            continue;
        }
        let original = &mut batch.result.entries[item.index];
        let mut current = original.clone();
        for step in &chain {
            let mut config = step.config.clone();
            config["url"] = url.into();
            let mut input = serde_json::to_value(&current).expect("serializable entry");
            let fields = input.as_object_mut().unwrap();
            fields.retain(|_, v| !v.is_null());
            if let Some(id) = fields.remove("source_id") {
                fields.insert("id".into(), id);
            }
            match source
                .plugins
                .transform(&source.host, &step.name, &config, &input, output)
                .await
            {
                Ok(Some((mut edited, tags))) => {
                    edited.source_id = original.source_id.clone();
                    current = edited;
                    for tag in tags {
                        item.tags.push((tag, format!("transform:{}", step.name)));
                    }
                }
                Ok(None) => {
                    item.drop_entry = true;
                    break;
                }
                Err(error) => {
                    let error = FetchError::Plugin(error);
                    let message = format!("entry {}: {error}", item.index + 1);
                    tracing::warn!(?feed, "{message}");
                    batch.warning.get_or_insert(message);
                    batch.retry = batch.retry.max(error.retry_after_seconds());
                    item.tags.clear();
                    current = original.clone();
                    break;
                }
            }
        }
        *original = current;
    }
    Ok(batch)
}

impl Storage {
    pub async fn set_transforms(
        &self,
        feed: Option<i64>,
        steps: Vec<Transform>,
    ) -> Result<(), StorageError> {
        self.write(move |db| {
            let tx = db.transaction()?;
            if let Some(id) = feed {
                tx.query_row("SELECT id FROM feeds WHERE id=?", [id], |_| Ok(()))?;
            }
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

fn assignments(db: &rusqlite::Connection, feed: Option<i64>) -> rusqlite::Result<Vec<Transform>> {
    db.prepare("SELECT name,config FROM transforms WHERE feed_id IS NULL OR feed_id=? ORDER BY feed_id NULLS FIRST,position")?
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
