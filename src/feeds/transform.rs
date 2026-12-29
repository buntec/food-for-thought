use super::{
    Entry, FetchError, FetchResult, FieldDefinition, MAX_ENTRIES, PluginSource, fields, identity,
    plugin,
};
use crate::{
    plugins::{Manifest, Plugins},
    storage::{Storage, StorageError},
};
use rusqlite::params;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// One assignment in an ordered global or per-feed list.
#[derive(serde::Deserialize, serde::Serialize, Clone, Debug)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct Transform {
    pub name: String,
    /// The options for this assignment, checked against the plugin's declaration.
    #[serde(default = "empty_config", deserialize_with = "parse_config")]
    #[cfg_attr(test, ts(optional, type = "Record<string, unknown>"))]
    pub config: Value,
}

/// Why a transform list was not stored. The CLI and the API show the message.
#[derive(Debug, thiserror::Error)]
pub enum TransformError {
    /// The list, an assignment or its options are invalid. Names the position
    /// of the assignment at fault, if one is. Control characters are spaces.
    #[error("{0}")]
    Invalid(String),
    #[error("plugin files or assignments changed, try again")]
    Conflict,
    #[error(transparent)]
    Storage(#[from] StorageError),
}

/// Messages quote field names and plugin errors, which can hold anything.
fn invalid(message: String) -> TransformError {
    TransformError::Invalid(
        message
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect(),
    )
}

impl Transform {
    /// Parse a JSON array of assignments, rejecting repeated fields.
    pub fn parse_list(text: &str) -> Result<Vec<Self>, TransformError> {
        // Serde also accepts positional arrays for structs. Require named
        // fields and keep each raw object intact for duplicate-key checks.
        let raw: Vec<&serde_json::value::RawValue> = serde_json::from_str(text)
            .map_err(|e| invalid(format!("invalid transform list: {e}")))?;
        raw.into_iter()
            .enumerate()
            .map(|(index, assignment)| {
                let position = index + 1;
                if !assignment.get().starts_with('{') {
                    return Err(invalid(format!("transform {position} must be an object")));
                }
                serde_json::from_str(assignment.get())
                    .map_err(|e| invalid(format!("invalid transform {position}: {e}")))
            })
            .collect()
    }

    /// Check each assignment against the manifest of its current file.
    /// Evaluates each file once in the sandbox for its declaration, without
    /// calling a hook, so that a long list costs no more than its plugins.
    pub async fn check_list(plugins: &Plugins, steps: &[Self]) -> Result<(), TransformError> {
        Self::manifests(plugins, steps).await.map(|_| ())
    }

    async fn manifests(plugins: &Plugins, steps: &[Self]) -> Result<Vec<Manifest>, TransformError> {
        let mut manifests = std::collections::HashMap::new();
        for (index, step) in steps.iter().enumerate() {
            let at = |problem: String| invalid(format!("transform {}: {problem}", index + 1));
            let manifest = match manifests.entry(step.name.as_str()) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => entry.insert(
                    plugins
                        .load(&step.name)
                        .await
                        .map_err(|e| at(e.to_string()))?,
                ),
            };
            if !manifest.transform {
                return Err(at(format!("{} has no transform hook", step.name)));
            }
            if step.config.get("url").is_some() {
                return Err(at("config.url is supplied by fft".into()));
            }
            manifest
                .check_config(&step.config)
                .map_err(|e| at(format!("{}: {e}", step.name)))?;
        }
        Ok(manifests.into_values().collect())
    }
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
    manifest: &Manifest,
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
    Ok(Some((
        plugin::entry(value, Some(previous), manifest)?,
        tags,
    )))
}

pub(super) fn input(entry: &Entry) -> Value {
    debug_assert!(entry.fields.is_empty());
    let mut input = serde_json::to_value(entry).expect("serializable entry");
    let fields = input.as_object_mut().unwrap();
    fields.retain(|_, v| !v.is_null());
    if let Some(id) = fields.remove("source_id") {
        fields.insert("id".into(), id);
    }
    input
}

impl PluginSource {
    /// Merge the hook's declarations into the same map for the whole fetch,
    /// starting with the source's definitions. Only explicit values overwrite.
    pub async fn apply_transform(
        &self,
        name: &str,
        config: &Value,
        mut current: Entry,
        definitions: &mut std::collections::BTreeMap<String, FieldDefinition>,
    ) -> Result<Option<(Entry, Vec<String>)>, crate::plugins::PluginError> {
        // Keep earlier contributions outside Luau, even for another use of this plugin.
        let mut contributions = std::mem::take(&mut current.fields);
        let input = input(&current);
        self.plugins
            .transform(Some(&self.host), name, config, &input, |value, manifest| {
                let Some((mut entry, tags)) = output(value, &current, &manifest)? else {
                    return Ok(None);
                };
                manifest.merge_fields(definitions)?;
                entry.source_id = current.source_id;
                // Last explicit value wins. Omission leaves earlier values intact.
                contributions.extend(entry.fields);
                entry.fields = contributions;
                Ok(Some((entry, tags)))
            })
            .await
    }
}

pub(super) struct Batch {
    pub result: FetchResult,
    pub plan: identity::Plan,
    catalog: Option<BTreeMap<String, FieldDefinition>>,
    observed: BTreeSet<String>,
    warning: Option<String>,
    retry: Option<i64>,
}

fn has_payload(result: &FetchResult) -> bool {
    result.details.is_some() || !result.entries.is_empty() || !result.field_definitions.is_empty()
}

impl Batch {
    pub fn store(mut self, tx: &rusqlite::Transaction<'_>, feed: i64) -> rusqlite::Result<usize> {
        if has_payload(&self.result) {
            let source: String =
                tx.query_row("SELECT source FROM feeds WHERE id=?", [feed], |r| r.get(0))?;
            if let Some(name) = source.strip_prefix("plugin:") {
                self.observed.insert(name.to_owned());
            }
        }
        if !self.observed.is_empty() {
            fields::reconcile(
                tx,
                feed,
                &self.observed,
                &self.result.field_definitions,
                self.catalog.as_ref(),
            )?;
        }
        if let Some(message) = &self.warning {
            tx.execute(
                "UPDATE feeds SET last_error=?1,
                retry_after_until=last_success_at+?2,
                next_fetch_at=max(next_fetch_at,last_success_at+coalesce(?2,0)) WHERE id=?3",
                params![message, self.retry, feed],
            )?;
        }
        identity::store(tx, feed, &self.result.entries, self.plan)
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
            let mut chain = Vec::new();
            let mut catalog = None;
            // A 304 cannot change the catalog or run the chain.
            if feed.is_none() || has_payload(&result) {
                chain = assignments(&tx, None)?;
                if let Some(id) = feed {
                    chain.extend(assignments(&tx, feed)?);
                    catalog = Some(fields::definitions(&tx, id)?);
                }
            }
            Ok((
                Batch {
                    catalog,
                    result,
                    plan,
                    observed: BTreeSet::new(),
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
            match source
                .apply_transform(
                    &step.name,
                    &config,
                    current,
                    &mut batch.result.field_definitions,
                )
                .await
            {
                Ok(Some((edited, tags))) => {
                    batch.observed.insert(step.name.clone());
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
    // Empty feeds, unchanged articles, drops and failures may leave us
    // without a hook manifest. Inspect each such file once, outside SQLite.
    let names: BTreeSet<_> = chain.into_iter().map(|step| step.name).collect();
    for name in names {
        if !batch.observed.contains(&name)
            && let Ok(manifest) = source.plugins.load(&name).await
            && manifest.transform
            && manifest
                .merge_fields(&mut batch.result.field_definitions)
                .is_ok()
        {
            // Include successful declarations of zero fields.
            batch.observed.insert(name);
        }
    }
    Ok(batch)
}

impl Storage {
    pub async fn transforms(&self, feed: Option<i64>) -> Result<Vec<Transform>, StorageError> {
        self.transforms_with_revision(feed)
            .await
            .map(|(steps, _)| steps)
    }

    /// Keep the editor's precondition and ordered list on one SQLite snapshot.
    pub(crate) async fn transforms_with_revision(
        &self,
        feed: Option<i64>,
    ) -> Result<(Vec<Transform>, i64), StorageError> {
        self.read(move |db| {
            let tx = db.unchecked_transaction()?;
            check_feed(&tx, feed)?;
            Ok((assignments(&tx, feed)?, plugin_revision(&tx)?))
        })
        .await
    }

    /// Replace the global list (no feed) or a feed's list after checking a
    /// JSON array of assignments as `fft transforms --set` and the API do.
    /// Without a plugin runtime only an empty list passes. Returns the count.
    pub async fn assign_transforms(
        &self,
        plugins: Option<&Plugins>,
        feed: Option<i64>,
        list: &str,
    ) -> Result<usize, TransformError> {
        self.assign_transforms_at(plugins, feed, list, None).await
    }

    pub(crate) async fn assign_transforms_at(
        &self,
        plugins: Option<&Plugins>,
        feed: Option<i64>,
        list: &str,
        expected: Option<i64>,
    ) -> Result<usize, TransformError> {
        let steps = Transform::parse_list(list)?;
        // A stale client learns that the feed is gone before plugin errors.
        let revision = self
            .read(move |db| {
                check_feed(db, feed)?;
                plugin_revision(db)
            })
            .await?;
        // Report an outdated edit before checking it against newer plugin files.
        // replace_transforms checks this same revision again under BEGIN IMMEDIATE.
        if expected.is_some_and(|before| before != revision) {
            return Err(TransformError::Conflict);
        }
        let manifests = if steps.is_empty() {
            vec![]
        } else {
            let plugins = plugins.ok_or(StorageError::MissingRuntime)?;
            let checked = Transform::manifests(plugins, &steps).await;
            // A concurrent file removal or replacement can itself make the
            // declaration check fail, before we reach the write transaction.
            if checked.is_err() && self.read(plugin_revision).await? != revision {
                return Err(TransformError::Conflict);
            }
            checked?
        };
        let count = steps.len();
        if !self
            .replace_transforms(feed, steps, manifests, Some(revision))
            .await?
        {
            return Err(TransformError::Conflict);
        }
        Ok(count)
    }

    /// Replace a list without checking it against the plugin files.
    pub async fn set_transforms(
        &self,
        feed: Option<i64>,
        steps: Vec<Transform>,
    ) -> Result<(), StorageError> {
        self.replace_transforms(feed, steps, vec![], None)
            .await
            .map(|_| ())
    }

    async fn replace_transforms(
        &self,
        feed: Option<i64>,
        steps: Vec<Transform>,
        manifests: Vec<Manifest>,
        revision: Option<i64>,
    ) -> Result<bool, StorageError> {
        let mut observed = BTreeSet::new();
        let mut incoming = BTreeMap::new();
        for manifest in manifests {
            observed.insert(manifest.name);
            incoming.extend(manifest.fields);
        }
        self.write(move |db| {
            let tx = db.transaction()?;
            check_feed(&tx, feed)?;
            // Never save declarations validated before another process replaced
            // or removed the file, even if that process won by just one commit.
            if let Some(before) = revision
                && before != plugin_revision(&tx)?
            {
                return Ok(false);
            }
            tx.execute("DELETE FROM transforms WHERE feed_id IS ?", [feed])?;
            for (position, step) in steps.into_iter().enumerate() {
                tx.execute(
                    "INSERT INTO transforms(feed_id,position,name,config) VALUES(?,?,?,?)",
                    params![feed, position as i64, step.name, step.config.to_string()],
                )?;
            }
            match feed {
                Some(id) => fields::reconcile(&tx, id, &observed, &incoming, None)?,
                None => {
                    let mut feeds = tx.prepare("SELECT id FROM feeds")?;
                    for id in feeds.query_map([], |r| r.get(0))? {
                        fields::reconcile(&tx, id?, &observed, &incoming, None)?;
                    }
                }
            }
            tx.commit()?;
            Ok(true)
        })
        .await
    }
}

pub(super) fn plugin_revision(db: &rusqlite::Connection) -> rusqlite::Result<i64> {
    db.query_row("SELECT transforms FROM library_changes", [], |r| r.get(0))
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
