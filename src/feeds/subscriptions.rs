use super::{Discovery, FeedConfig, FetchResult, Problem};
use crate::storage::{Storage, StorageError};
use reqwest::Url;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

#[derive(Serialize)]
pub struct FeedSummary {
    pub source: String,
    pub id: i64,
    pub url: String,
    /// The publisher's title.
    pub title: Option<String>,
    /// The name the user gave the feed instead.
    pub custom_title: Option<String>,
    pub site_url: Option<String>,
    #[serde(skip)]
    pub icon: Option<String>,
    pub folder_id: Option<i64>,
    pub folder: Option<String>,
    pub unread: i64,
    pub last_error: Option<String>,
    pub problem: Option<Problem>,
    pub last_success_at: Option<i64>,
    pub retry_after_until: Option<i64>,
    pub gone_at: Option<i64>,
    /// None uses the default interval.
    pub fetch_interval_seconds: Option<u32>,
    /// CSS selectors or plugin options, null for built-in feeds.
    pub config: serde_json::Value,
}

impl FeedSummary {
    /// The name the reader shows.
    pub fn display_title(&self) -> &str {
        self.custom_title
            .as_deref()
            .or(self.title.as_deref())
            .unwrap_or(&self.url)
    }
}

#[derive(Serialize)]
pub struct EntrySummary {
    pub id: i64,
    pub feed_id: i64,
    pub feed_title: Option<String>,
    pub feed_url: String,
    #[serde(skip)]
    pub date_utc: Option<String>,
    pub title: Option<String>,
    pub url: Option<String>,
    pub date: i64,
    pub read: bool,
    pub starred: bool,
    pub tags: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum FeedUrlError {
    #[error("expected a valid HTTP or HTTPS URL")]
    Invalid,
    #[error("only HTTP and HTTPS URLs are supported")]
    Scheme,
    #[error("embedded credentials are not supported in feed URLs")]
    Credentials,
}

impl FeedConfig {
    /// Normalize a user-entered subscription or discovery selection.
    pub fn parse_url(input: &str) -> Result<Url, FeedUrlError> {
        let input = input.trim();
        let mut url = if input.contains("://") {
            Url::parse(input)
        } else {
            Url::parse(&format!("https://{input}"))
        }
        .map_err(|_| FeedUrlError::Invalid)?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(FeedUrlError::Scheme);
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(FeedUrlError::Credentials);
        }
        url.set_fragment(None);
        Ok(url)
    }

    pub fn builtin(url: String) -> Self {
        Self {
            url,
            source: "feed".into(),
            config: serde_json::Value::Null,
        }
    }
}

pub(super) fn existing(
    db: &rusqlite::Connection,
    config: &FeedConfig,
    target: Option<&str>,
) -> rusqlite::Result<Option<i64>> {
    // SQLite can otherwise start from every feed of this source for each
    // import row. CROSS JOIN keeps the indexed URL lookup first.
    db.query_row(
        "SELECT id, 0 AS historical FROM feeds
         WHERE source=?1 AND config=?2 AND url IN (?3,?4)
         UNION ALL
         SELECT f.id, 1 FROM feed_urls u CROSS JOIN feeds f ON f.id=u.feed_id
         WHERE f.source=?1 AND f.config=?2 AND u.url IN (?3,?4)
         ORDER BY historical, id LIMIT 1",
        params![config.source, config.config.to_string(), config.url, target],
        |row| row.get(0),
    )
    .optional()
}

// The initial fetch can redirect before the subscription has a row to update.
fn remember_requested_url(db: &rusqlite::Connection, id: i64, url: &str) -> rusqlite::Result<()> {
    db.execute(
        "INSERT OR IGNORE INTO feed_urls(url, feed_id)
         SELECT ?1,id FROM feeds WHERE id=?2 AND url<>?1",
        (url, id),
    )?;
    Ok(())
}

impl Storage {
    pub async fn subscription_id(&self, config: FeedConfig) -> Result<Option<i64>, StorageError> {
        self.read(move |db| existing(db, &config, None)).await
    }

    /// A concurrent import may have subscribed to the original URL during discovery.
    pub async fn remember_redirect(
        &self,
        id: i64,
        config: FeedConfig,
    ) -> Result<i64, StorageError> {
        self.write(move |db| {
            let tx = db.transaction()?;
            if let Some(owner) = existing(&tx, &config, None)? {
                return Ok(owner);
            }
            remember_requested_url(&tx, id, &config.url)?;
            tx.commit()?;
            Ok(id)
        })
        .await
    }

    pub async fn feed_summaries(&self) -> Result<Vec<FeedSummary>, StorageError> {
        self.read(|db| {
            db.prepare(
                "SELECT f.source,f.id,f.url,f.title,f.custom_title,f.site_url,f.folder_id,
                    d.name AS folder,f.last_error,f.fetch_interval_seconds,f.last_success_at,
                    f.retry_after_until,f.gone_at,f.config,
                    (SELECT hash FROM feed_icons WHERE feed_id=f.id) AS icon,
                    (SELECT count(*) FROM entry_state WHERE feed_id=f.id AND read_at IS NULL) AS unread
                 FROM feeds f LEFT JOIN folders d ON d.id=f.folder_id ORDER BY f.id",
            )?
            .query_map([], |row| {
                let last_error: Option<String> = row.get("last_error")?;
                Ok(FeedSummary {
                    problem: last_error.as_deref().map(Problem::from_message),
                    last_error,
                    source: row.get("source")?,
                    id: row.get("id")?,
                    url: row.get("url")?,
                    title: row.get("title")?,
                    custom_title: row.get("custom_title")?,
                    site_url: row.get("site_url")?,
                    icon: row.get("icon")?,
                    folder_id: row.get("folder_id")?,
                    folder: row.get("folder")?,
                    unread: row.get("unread")?,
                    fetch_interval_seconds: row.get("fetch_interval_seconds")?,
                    last_success_at: row.get("last_success_at")?,
                    retry_after_until: row.get("retry_after_until")?,
                    gone_at: row.get("gone_at")?,
                    config: super::json(row, "config")?,
                })
            })?
            .collect()
        })
        .await
    }

    /// The newest articles by publication time, with update and fetch time as
    /// fallbacks, narrowed by the same filters as the reader's lists.
    pub async fn recent_entries(
        &self,
        limit: u32,
        filter: super::EntryFilter,
    ) -> Result<Vec<EntrySummary>, StorageError> {
        let mut sql = String::from(
            "SELECT e.id,e.feed_id,e.title,e.url,
            coalesce(e.published_at,e.updated_at,e.fetched_at) AS date,
            s.read_at IS NOT NULL,s.starred_at IS NOT NULL,
            coalesce(f.custom_title,f.title),f.url,datetime(coalesce(e.published_at,e.updated_at,e.fetched_at),'unixepoch'),
            (SELECT json_group_array(DISTINCT t.name ORDER BY t.name)
             FROM entry_tags et JOIN tags t ON t.id=et.tag_id WHERE et.entry_id=e.id)
            FROM entries e JOIN entry_state s ON s.entry_id=e.id JOIN feeds f ON f.id=e.feed_id
            WHERE 1",
        );
        let mut args = Vec::new();
        filter.narrow(&mut sql, &mut args);
        sql.push_str(" ORDER BY date DESC,e.id DESC LIMIT ?");
        args.push(i64::from(limit));
        self.read(move |db| {
            db.prepare(&sql)?
                .query_map(rusqlite::params_from_iter(args), |row| {
                    Ok(EntrySummary {
                        id: row.get(0)?,
                        feed_id: row.get(1)?,
                        title: row.get(2)?,
                        url: row.get(3)?,
                        date: row.get(4)?,
                        read: row.get(5)?,
                        starred: row.get(6)?,
                        feed_title: row.get(7)?,
                        feed_url: row.get(8)?,
                        date_utc: row.get(9)?,
                        tags: serde_json::from_str(&row.get::<_, String>(10)?)
                            .expect("SQLite text array"),
                    })
                })?
                .collect()
        })
        .await
    }

    /// Commit a validated subscription and its first articles together. Returns (id, created).
    /// An existing subscription keeps its folder.
    pub async fn subscribe(
        &self,
        config: FeedConfig,
        result: FetchResult,
        folder: Option<i64>,
        plugins: &super::PluginSource,
    ) -> Result<(i64, bool), StorageError> {
        self.subscribe_in(config, result, folder, Some(plugins), None)
            .await
            .map(|r| r.expect("unconditional subscription"))
    }

    /// Commit a discovery selection without changing an existing subscription's settings.
    pub async fn subscribe_discovered(
        &self,
        config: FeedConfig,
        result: Discovery,
        folder: Option<i64>,
        plugins: Option<&super::PluginSource>,
    ) -> Result<(i64, bool), StorageError> {
        match result {
            Discovery::Existing {
                id,
                permanent: true,
            } => Ok((self.remember_redirect(id, config).await?, false)),
            Discovery::Existing { id, .. } => Ok((id, false)),
            Discovery::Fetched(feed) => self
                .subscribe_in(config, *feed, folder, plugins, None)
                .await
                .map(|r| r.expect("unconditional subscription")),
        }
    }

    /// Point a subscription at a feed fetched from another address, keeping its
    /// settings, articles and their state. Returns false if the subscription no
    /// longer has the address `from`, another subscription already uses the new
    /// one, or a concurrent refresh changed the matches. Fails with
    /// `QueryReturnedNoRows` if the subscription is gone.
    pub async fn replace_url(
        &self,
        id: i64,
        from: String,
        config: FeedConfig,
        result: FetchResult,
        default_interval: u32,
        plugins: Option<&super::PluginSource>,
    ) -> Result<bool, StorageError> {
        let publisher = result.entries.clone();
        let batch = super::transform::prepare(self, Some(id), &config.url, result, plugins).await?;
        self.write(move |db| {
            let tx = db.transaction()?;
            // The fetch may be older than a change by another process. A removed
            // feed fails with QueryReturnedNoRows, as for any unknown feed.
            let current: String =
                tx.query_row("SELECT url FROM feeds WHERE id=?", [id], |row| row.get(0))?;
            if current != from {
                return Ok(false);
            }
            if existing(&tx, &config, batch.result.permanent_url.as_deref())?
                .is_some_and(|owner| owner != id)
            {
                return Ok(false);
            }
            // Address replacement may overlap a refresh of the old address.
            // Never commit a stale allocation or rerun hooks inside the writer.
            if !batch.plan.still_matches(&tx, id, &publisher)? {
                return Ok(false);
            }
            let changed = tx.execute(
                "UPDATE feeds SET url=?1 WHERE id=?2 AND url<>?1",
                (&config.url, id),
            )?;
            // The old address was wrong, not moved. Leave it and its aliases
            // free for another subscription. store_success records a new redirect.
            if changed > 0 {
                tx.execute("DELETE FROM feed_urls WHERE feed_id=?", [id])?;
                // So was its icon. Look for the new one right away.
                tx.execute("DELETE FROM feed_icons WHERE feed_id=?", [id])?;
            }
            let now = tx.query_row("SELECT unixepoch()", [], |row| row.get(0))?;
            super::store_success(&tx, id, batch, now, default_interval)?;
            tx.commit()?;
            Ok(true)
        })
        .await
    }

    pub(super) async fn subscribe_in(
        &self,
        config: FeedConfig,
        result: FetchResult,
        folder: Option<i64>,
        plugins: Option<&super::PluginSource>,
        revision: Option<i64>,
    ) -> Result<Option<(i64, bool)>, StorageError> {
        let batch = super::transform::prepare(self, None, &config.url, result, plugins).await?;
        self.write(move |db| {
            let tx = db.transaction()?;
            if let Some(before) = revision
                && before != super::transform::plugin_revision(&tx)?
            {
                return Ok(None);
            }
            let result = &batch.result;
            if let Some(id) = existing(&tx, &config, result.permanent_url.as_deref())? {
                if result.permanent_url.is_some() {
                    remember_requested_url(&tx, id, &config.url)?;
                    tx.commit()?;
                }
                return Ok(Some((id, false)));
            }
            let details = result.details.clone().unwrap_or_default();
            let state = &result.state;
            let id = tx.query_row(
                "INSERT INTO feeds(url,source,config,title,site_url,icon_urls,etag,last_modified,
                    source_state,folder_id,last_success_at,next_fetch_at)
                 VALUES(?,?,?,?,?,?,?,?,?,?,unixepoch(),unixepoch()+?) RETURNING id",
                params![
                    result.permanent_url.as_deref().unwrap_or(&config.url),
                    config.source,
                    config.config.to_string(),
                    details.title,
                    details.site_url,
                    serde_json::Value::from(details.icon_urls).to_string(),
                    state.etag,
                    state.last_modified,
                    state.source_state.to_string(),
                    folder,
                    super::scheduler::DEFAULT_INTERVAL,
                ],
                |row| row.get(0),
            )?;
            if result.permanent_url.is_some() {
                remember_requested_url(&tx, id, &config.url)?;
            }
            batch.store(&tx, id)?;
            tx.commit()?;
            Ok(Some((id, true)))
        })
        .await
    }
}
