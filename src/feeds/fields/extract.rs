//! Explicit, offline extraction. No fetch, transform chain or payload writes.
use super::{Definitions, Values, definitions, owner, read_values};
use crate::{
    feeds::{self, Entry, FeedConfig, FieldValue, TransformError, plugin, preview, transform},
    plugins::{Diagnostic, Plugins, Snapshot, valid_name},
    storage::{Storage, StorageError},
};
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, sync::LazyLock};

pub struct ExtractFields {
    pub feed_id: i64,
    pub plugin: String,
    pub before: Option<i64>,
    pub limit: u32,
    pub apply: bool,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ExtractionReport<T = Extraction> {
    pub feed_id: i64,
    pub plugin: String,
    pub preview: bool,
    pub updated: usize,
    pub skipped: usize,
    pub failed: usize,
    pub next_before: Option<i64>,
    pub entries: Vec<T>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum Extraction {
    Updated {
        id: i64,
        fields: BTreeMap<String, FieldValue>,
    },
    Skipped {
        id: i64,
        reason: &'static str,
    },
    Failed {
        id: i64,
        error: String,
    },
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub(crate) enum ExtractionCode {
    Updated,
    Unchanged,
    NoValues,
    DropIgnored,
    PluginError,
    PageConflict,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(crate) struct ExtractionEntry {
    title: String,
    code: ExtractionCode,
    #[serde(flatten)]
    result: Extraction,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(crate) struct ExtractionPage {
    token: String,
    retryable: bool,
    #[serde(flatten)]
    report: ExtractionReport<ExtractionEntry>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ExtractionError {
    #[error("{0}")]
    Invalid(String),
    #[error("The plugin or assignment changed. Preview again before continuing.")]
    Changed,
    #[error("Could not check the plugin declaration. Retry this page.")]
    WorkerUnavailable,
    #[error(transparent)]
    Storage(#[from] StorageError),
}

#[derive(PartialEq, Debug)]
enum Commit {
    Saved,
    Changed,
    Retry,
    Missing,
}

pub(crate) struct Pending {
    reader: bool,
    request: ExtractFields,
    target: Target,
    page: Page,
    snapshot: Snapshot,
    response: ExtractionPage,
}

#[derive(PartialEq)]
struct Target {
    feed: FeedConfig,
    // Also catches removing and reassigning the same plugin with identical options.
    revision: i64,
    options: Vec<Value>,
    catalog: Definitions,
}

#[derive(PartialEq)]
struct Article {
    id: i64,
    hash: Option<Vec<u8>>,
    entry: Entry,
}

#[derive(PartialEq)]
struct Page {
    articles: Vec<Article>,
    previous: Values,
}

impl ExtractFields {
    pub const MAX_LIMIT: u32 = 100;

    fn target(&self, db: &Connection) -> Result<Target> {
        let feed = db
            .query_row(
                "SELECT * FROM feeds WHERE id=?",
                [self.feed_id],
                feeds::feed,
            )?
            .config;
        let revision = db.query_row("SELECT transforms FROM library_changes", [], |r| r.get(0))?;
        let options = db.prepare(
            "SELECT config FROM transforms WHERE (feed_id IS NULL OR feed_id=?) AND name=? LIMIT 2",
        )?.query_map((self.feed_id, &self.plugin), |r| feeds::json(r,"config"))?
            .collect::<Result<_>>()?;
        let mut catalog = definitions(db, self.feed_id)?;
        catalog.retain(|key, _| owner(key) == self.plugin);
        Ok(Target {
            feed,
            revision,
            options,
            catalog,
        })
    }

    fn binding(&self, target: &Target, snapshot: &Snapshot) -> Result<String, StorageError> {
        // A token is valid only in this server process. The revision changes
        // on every insert, update and delete in either scope, so even identical
        // reassignments invalidate it without including any option values.
        static NONCE: LazyLock<Result<[u8; 32], getrandom::Error>> = LazyLock::new(|| {
            let mut bytes = [0; 32];
            getrandom::fill(&mut bytes)?;
            Ok(bytes)
        });
        let nonce = NONCE
            .as_ref()
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(feeds::digest_hex(
            serde_json::to_vec(&(
                nonce,
                self.feed_id,
                &target.feed.url,
                &self.plugin,
                snapshot.hash(),
                target.revision,
                &target.catalog,
            ))
            .expect("extraction binding"),
        ))
    }

    fn page(&self, db: &Connection, upper: i64) -> Result<(Page, Option<i64>)> {
        let mut query = db.prepare(&format!(
            "{} WHERE e.feed_id=? AND e.id<=? ORDER BY e.id DESC LIMIT ?",
            preview::STORED
        ))?;
        let mut rows = query.query((self.feed_id, upper, self.limit + 1))?;
        let mut articles = Vec::new();
        let mut ids = Vec::new();
        let mut next = None;
        // Keep at most one large article beyond the page budget. Even an
        // article too large for a worker is reported and advances the cursor.
        let mut bytes = 0;
        while let Some(row) = rows.next()? {
            if articles.len() == self.limit as usize || bytes >= 8 * 1024 * 1024 {
                next = ids.last().copied();
                break;
            }
            let id = row.get("id")?;
            let entry = preview::stored_entry(row)?;
            bytes += [
                &entry.source_id,
                &entry.url,
                &entry.title,
                &entry.author,
                &entry.content,
            ]
            .into_iter()
            .flatten()
            .map(String::len)
            .sum::<usize>();
            ids.push(id);
            articles.push(Article {
                id,
                hash: row.get("publisher_hash")?,
                entry,
            });
        }
        // Valid plugin names contain no GLOB metacharacters. The dot separates
        // exact owners, including names differing only in case or underscores.
        let mut query = db.prepare(
            "SELECT entry_id,key,kind,value FROM entry_fields
             WHERE entry_id IN (SELECT value FROM json_each(?)) AND key GLOB ?",
        )?;
        let previous = read_values(query.query((
            serde_json::to_string(&ids).expect("integer IDs"),
            format!("{}.*", self.plugin),
        ))?)?;
        Ok((Page { articles, previous }, next))
    }

    async fn extract(
        &self,
        snapshot: &Snapshot,
        target: &Target,
        page: &Page,
        reader: bool,
    ) -> Vec<ExtractionEntry> {
        let mut config = target.options[0].clone();
        config["url"] = target.feed.url.clone().into();
        let mut results = Vec::new();
        for article in &page.articles {
            let id = article.id;
            let input = transform::input(&article.entry);
            let result = snapshot
                .transform(None, &config, &input, |value, manifest| {
                    if manifest.fields != target.catalog {
                        return Err("field declarations differ from the assigned catalog".into());
                    }
                    if value.is_null() {
                        return Ok(None);
                    }
                    let Value::Object(mut returned) = value else {
                        return Err("expected an entry table or nil".into());
                    };
                    plugin::article_fields(returned.remove("fields"), &manifest, reader).map(Some)
                })
                .await;
            let (code, result) = match result {
                Err(error) => {
                    // Hook diagnostics can echo arbitrary config values.
                    let mut error = if reader {
                        match &error.detail {
                            Diagnostic::Worker(text) | Diagnostic::Validation(text) => text.clone(),
                            Diagnostic::Other(_) => match error.line() {
                                Some(line) => format!("Plugin failed at line {line}"),
                                None => "Plugin failed".into(),
                            },
                        }
                    } else {
                        error.to_string()
                    };
                    error.truncate(error.floor_char_boundary(1024));
                    (
                        ExtractionCode::PluginError,
                        Extraction::Failed { id, error },
                    )
                }
                Ok(None) => (
                    ExtractionCode::DropIgnored,
                    Extraction::Skipped {
                        id,
                        reason: "drop ignored",
                    },
                ),
                Ok(Some(fields)) if fields.is_empty() => (
                    ExtractionCode::NoValues,
                    Extraction::Skipped {
                        id,
                        reason: "no values",
                    },
                ),
                Ok(Some(mut fields)) => {
                    fields.retain(|key, v| {
                        page.previous.get(&id).and_then(|old| old.get(key)) != Some(v)
                    });
                    if fields.is_empty() {
                        (
                            ExtractionCode::Unchanged,
                            Extraction::Skipped {
                                id,
                                reason: "unchanged",
                            },
                        )
                    } else {
                        (ExtractionCode::Updated, Extraction::Updated { id, fields })
                    }
                }
            };
            results.push(ExtractionEntry {
                title: article
                    .entry
                    .title
                    .as_deref()
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or("Untitled")
                    .into(),
                code,
                result,
            });
        }
        results
    }

    fn commit(
        &self,
        db: &mut Connection,
        target: &Target,
        page: &Page,
        results: &[ExtractionEntry],
        snapshot: &Snapshot,
    ) -> Result<Commit> {
        let tx = db.transaction()?;
        let Some(current) = self.target(&tx).optional()? else {
            return Ok(Commit::Missing);
        };
        if current != *target {
            return Ok(Commit::Changed);
        }
        // Anchor at the first ID so that later arrivals cannot shift the page.
        // Compare the actual input too: a stored edit can differ from the publisher.
        if let Some(first) = page.articles.first()
            && self.page(&tx, first.id)?.0 != *page
        {
            return Ok(if snapshot.is_current() {
                Commit::Retry
            } else {
                Commit::Changed
            });
        }
        for entry in results {
            let Extraction::Updated { id, fields } = &entry.result else {
                continue;
            };
            for (key, field) in fields {
                let (kind, value) = field.sql();
                tx.prepare_cached(
                    "INSERT INTO entry_fields(entry_id,feed_id,key,kind,value) VALUES(?,?,?,?,?)
                     ON CONFLICT(entry_id,key) DO UPDATE SET value=excluded.value",
                )?
                .execute(params![id, self.feed_id, key, kind.as_str(), value])?;
            }
        }
        // Check the file after staging all writes. A stale source rolls back
        // the whole page, even if the file changed during the final hook.
        if !snapshot.is_current() {
            return Ok(Commit::Changed);
        }
        tx.commit()?;
        Ok(Commit::Saved)
    }

    /// Preview or apply one page. Only explicit observations may replace old values.
    pub async fn run(
        self,
        db: &Storage,
        plugins: &Plugins,
    ) -> Result<ExtractionReport, TransformError> {
        let cli_error = |error: ExtractionError| match error {
            ExtractionError::Storage(e) => TransformError::Storage(e),
            _ => TransformError::Invalid(error.to_string()),
        };
        let pending = self
            .prepare(db, plugins, None, false)
            .await
            .map_err(cli_error)?;
        let report = pending.finish(db).await.map_err(cli_error)?.report;
        Ok(ExtractionReport {
            entries: report.entries.into_iter().map(|e| e.result).collect(),
            feed_id: report.feed_id,
            plugin: report.plugin,
            preview: report.preview,
            updated: report.updated,
            failed: report.failed,
            skipped: report.skipped,
            next_before: report.next_before,
        })
    }

    pub(crate) async fn review(
        self,
        db: &Storage,
        plugins: &Plugins,
        token: Option<&str>,
    ) -> Result<Pending, ExtractionError> {
        if (self.apply || self.before.is_some()) && token.is_none() {
            return Err(ExtractionError::Invalid(
                "Preview first and include the run token".into(),
            ));
        }
        self.prepare(db, plugins, token, true).await
    }

    async fn prepare(
        self,
        db: &Storage,
        plugins: &Plugins,
        token: Option<&str>,
        reader: bool,
    ) -> Result<Pending, ExtractionError> {
        let invalid = |s: &str| ExtractionError::Invalid(s.into());
        if !(1..=Self::MAX_LIMIT).contains(&self.limit) || self.before.is_some_and(|id| id <= 0) {
            return Err(invalid("expected a limit of 1–100 and a positive cursor"));
        }
        if !valid_name(&self.plugin) {
            return Err(invalid("invalid plugin name"));
        }
        let (request, target, page, next_before) = db
            .read(move |db| {
                let tx = db.unchecked_transaction()?;
                let target = self.target(&tx)?;
                let (page, next) = self.page(&tx, self.before.map_or(i64::MAX, |id| id - 1))?;
                Ok((self, target, page, next))
            })
            .await?;
        // Validate the run before inspecting the new declaration or invoking any hook.
        let stale_or_invalid = |message: String| {
            if token.is_some() {
                ExtractionError::Changed
            } else {
                ExtractionError::Invalid(message)
            }
        };
        let [options] = target.options.as_slice() else {
            return Err(stale_or_invalid(
                "expected exactly one assignment of this transform across global and feed lists"
                    .into(),
            ));
        };
        let snapshot = plugins
            .snapshot(&request.plugin)
            .await
            .map_err(|e| stale_or_invalid(e.to_string()))?;
        let binding = if reader {
            request.binding(&target, &snapshot)?
        } else {
            String::new()
        };
        if token.is_some_and(|token| token != binding) {
            return Err(ExtractionError::Changed);
        }
        let manifest = snapshot.manifest().await.map_err(|e| {
            // The reviewed bytes matched. A worker failure alone does not
            // invalidate the preview or require restarting the run.
            if token.is_some() {
                ExtractionError::WorkerUnavailable
            } else {
                ExtractionError::Invalid(e.to_string())
            }
        })?;
        if !manifest.transform || manifest.fields.is_empty() || manifest.fields != target.catalog {
            return Err(stale_or_invalid(
                "expected a transform with fields matching the feed catalog. Check the assignment and declarations".into(),
            ));
        }
        manifest
            .check_config(options)
            .map_err(|e| stale_or_invalid(e.to_string()))?;
        let entries = request.extract(&snapshot, &target, &page, reader).await;
        let updated = entries
            .iter()
            .filter(|r| matches!(r.result, Extraction::Updated { .. }))
            .count();
        let failed = entries
            .iter()
            .filter(|r| matches!(r.result, Extraction::Failed { .. }))
            .count();
        let report = ExtractionReport {
            feed_id: request.feed_id,
            plugin: request.plugin.clone(),
            preview: !request.apply,
            updated,
            skipped: entries.len() - updated - failed,
            failed,
            next_before,
            entries,
        };
        Ok(Pending {
            reader,
            request,
            target,
            page,
            snapshot,
            response: ExtractionPage {
                token: binding,
                retryable: false,
                report,
            },
        })
    }
}

impl Pending {
    pub(crate) async fn finish(self, db: &Storage) -> Result<ExtractionPage, ExtractionError> {
        if !self.request.apply {
            if self.reader {
                let valid = db
                    .read(move |db| {
                        let tx = db.unchecked_transaction()?;
                        Ok(self.request.target(&tx)? == self.target && self.snapshot.is_current())
                    })
                    .await?;
                if !valid {
                    return Err(ExtractionError::Changed);
                }
            }
            return Ok(self.response);
        }
        if !self.reader && self.response.report.updated == 0 {
            return Ok(self.response);
        }
        let (status, mut response) = db
            .write(move |db| {
                let status = self.request.commit(
                    db,
                    &self.target,
                    &self.page,
                    &self.response.report.entries,
                    &self.snapshot,
                )?;
                Ok((status, self.response))
            })
            .await?;
        match status {
            Commit::Saved => return Ok(response),
            Commit::Missing if self.reader => {
                return Err(StorageError::Sql(rusqlite::Error::QueryReturnedNoRows).into());
            }
            Commit::Changed if self.reader => return Err(ExtractionError::Changed),
            _ => (),
        }
        response.retryable = true;
        let report = &mut response.report;
        for row in &mut report.entries {
            if let Extraction::Updated { id, .. } = row.result {
                row.code = ExtractionCode::PageConflict;
                row.result = Extraction::Failed {
                    id,
                    error: "feed, assignments or articles changed. Retry this page".into(),
                };
            }
        }
        report.failed += report.updated;
        report.updated = 0;
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn commit_rechecks_the_snapshot_and_leaves_concurrent_user_edits_alone() {
        let dir = tempfile::tempdir().unwrap();
        let db = Storage::open(dir.path()).await.unwrap();
        let plugins = Plugins::new(dir.path(), Default::default());
        std::fs::create_dir(plugins.directory()).unwrap();
        std::fs::write(plugins.directory().join("p.lua"), "").unwrap();
        let snapshot = plugins.snapshot("p").await.unwrap();
        db.write(move |db| check_changes(db, snapshot))
            .await
            .unwrap();
    }

    fn check_changes(db: &mut Connection, snapshot: Snapshot) -> Result<()> {
        db.execute_batch("
                INSERT INTO feeds(id,url,source,config) VALUES(1,'https://example.org/','feed','null');
                INSERT INTO transforms VALUES(1,0,'p','{}');
                INSERT INTO feed_fields VALUES(1,'p.x','number','X');
                INSERT INTO entry_identities(id,feed_id) VALUES(1,1);
                INSERT INTO entries(id,feed_id,title) VALUES(1,1,'old');
                INSERT INTO entry_state(entry_id,feed_id) VALUES(1,1);")?;
        let request = ExtractFields {
            feed_id: 1,
            plugin: "p".into(),
            limit: 10,
            before: None,
            apply: true,
        };
        let updates = [ExtractionEntry {
            title: "old".into(),
            code: ExtractionCode::Updated,
            result: Extraction::Updated {
                id: 1,
                fields: BTreeMap::from([("p.x".into(), FieldValue::Number(1.0))]),
            },
        }];
        for change in [
            "UPDATE feeds SET url='https://example.net/'",
            "UPDATE entries SET title='new'",
            "UPDATE entry_identities SET publisher_hash=zeroblob(32)",
            "UPDATE feed_fields SET label='Changed'",
            "UPDATE transforms SET config='{\"n\":1}'",
            "DELETE FROM transforms; INSERT INTO transforms VALUES(1,0,'p','{\"n\":1}')",
            "INSERT INTO entry_fields VALUES(1,1,'p.x','number',2.0)",
            "DELETE FROM entries",
        ] {
            let target = request.target(db)?;
            let page = request.page(db, i64::MAX)?.0;
            db.execute_batch(change)?;
            assert_ne!(
                request.commit(db, &target, &page, &updates, &snapshot)?,
                Commit::Saved,
                "{change}"
            );
        }
        db.execute_batch(
            "
                INSERT INTO entries(id,feed_id,title) VALUES(1,1,'restored for test');
                INSERT INTO entry_state(entry_id,feed_id) VALUES(1,1);",
        )?;
        let target = request.target(db)?;
        let page = request.page(db, i64::MAX)?.0;
        db.execute_batch(
            "
                UPDATE entry_state SET read_at=10,starred_at=20;
                INSERT INTO tags(id,name) VALUES(1,'manual');
                INSERT INTO entry_tags(entry_id,tag_id) VALUES(1,1);
                INSERT INTO entry_identities(id,feed_id) VALUES(2,1);
                INSERT INTO entries(id,feed_id,title) VALUES(2,1,'new arrival');",
        )?;
        assert_eq!(
            request.commit(db, &target, &page, &updates, &snapshot)?,
            Commit::Saved
        );
        assert!(
            db.prepare(
                "SELECT 1 FROM entry_state JOIN entry_tags USING(entry_id)
                JOIN entry_fields USING(entry_id)
                WHERE entry_id=1 AND read_at=10 AND starred_at=20 AND tag_id=1 AND value=1.0"
            )?
            .exists([])?
        );
        db.execute("DELETE FROM feeds", [])?;
        assert_eq!(
            request.commit(db, &target, &page, &updates, &snapshot)?,
            Commit::Missing
        );
        Ok(())
    }
}
