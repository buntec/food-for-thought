//! The selectors of CSS subscriptions and the options of plugin subscriptions:
//! subscribing with a plugin (`fft add --plugin`, `POST /api/feeds`) and changing
//! either in place (`fft source`, `PUT /api/feeds/{id}/config`).
//! `docs/ingestion.md`, "Changing a subscription's selectors or options", describes the rules.
use super::{
    CssSelectors, FeedConfig, FetchError, FetchState, PluginSource, Refresh, Scheduler, Skip,
    scheduler::{Claim, Mode, unchanged},
};
use crate::{
    plugins::Plugins,
    storage::{Storage, StorageError},
};
use reqwest::Url;
use rusqlite::OptionalExtension;
use serde_json::Value;

/// Why a subscription or a change of its config didn't happen. Nothing changed.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// Only `css` and plugin subscriptions have selectors or options.
    #[error("a {0} subscription has no selectors or options")]
    Unsupported(String),
    /// Selectors or options that don't parse, or options that the plugin doesn't
    /// declare. The CLI and the API show the message. Control characters are spaces.
    #[error("{0}")]
    Invalid(String),
    /// Another subscription has this source, address and config.
    #[error("feed {0} already has these settings")]
    Taken(i64),
    /// The subscription changed after its config was read.
    #[error("the feed changed in the meantime, try again")]
    Conflict,
    /// The feed can't be fetched now: busy, a publisher's retry deadline, or disabled.
    #[error("{}", skip_text(.0))]
    Skipped(Skip),
    /// The server is shutting down.
    #[error("cancelled")]
    Cancelled,
    #[error(transparent)]
    Fetch(#[from] FetchError),
    #[error(transparent)]
    Storage(#[from] StorageError),
}

fn skip_text(skip: &Skip) -> String {
    match skip {
        Skip::Busy => "another process is fetching this feed".into(),
        Skip::RetryAt(at) => format!("the publisher asked to wait until Unix time {at}"),
        Skip::Disabled => "feed is disabled".into(),
        Skip::Gone => "feed is gone (HTTP 410)".into(),
        Skip::Missing => "unknown feed".into(),
        Skip::Changed => "subscription changed during fetch".into(),
        Skip::Unsupported(source) => format!("unsupported source {source}"),
        Skip::Cancelled => "cancelled".into(),
    }
}

/// Messages quote field names and plugin errors, which can hold anything.
fn invalid(message: String) -> ConfigError {
    ConfigError::Invalid(
        message
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect(),
    )
}

/// A subscription's source settings, as `fft source` shows them.
#[derive(Debug, serde::Serialize)]
pub struct SourceSettings {
    pub id: i64,
    pub source: String,
    pub url: String,
    /// The publisher's title.
    pub title: Option<String>,
    /// CSS selectors, plugin options, or null for built-in feeds.
    pub config: Value,
}

impl From<&super::Feed> for SourceSettings {
    fn from(feed: &super::Feed) -> Self {
        Self {
            id: feed.id,
            source: feed.config.source.clone(),
            url: feed.config.url.clone(),
            title: feed.details.title.clone(),
            config: feed.config.config.clone(),
        }
    }
}

/// A successful change, with the subscription as the same transaction stored it.
#[derive(Debug)]
pub enum ConfigChange {
    /// The subscription has the new config, and the fetch with it was stored.
    Replaced(SourceSettings),
    /// The config is the current one, so this was a refresh, which succeeded.
    /// A failed one is an error, and recorded on the feed as any refresh.
    Refreshed(SourceSettings),
}

/// Another subscription that would share a key with subscription `id` if it had
/// `config`: one of `id`'s addresses, current or former, is one of its own.
/// Former addresses identify a subscription as its current one does.
fn taken(db: &rusqlite::Connection, id: i64, config: &FeedConfig) -> rusqlite::Result<Option<i64>> {
    db.query_row(
        "WITH mine(url) AS (SELECT url FROM feeds WHERE id=?1
            UNION SELECT url FROM feed_urls WHERE feed_id=?1)
         SELECT f.id FROM feeds f WHERE f.id<>?1 AND f.source=?2 AND f.config=?3
         AND (f.url IN (SELECT url FROM mine) OR EXISTS (SELECT 1 FROM feed_urls u
             WHERE u.feed_id=f.id AND u.url IN (SELECT url FROM mine)))
         ORDER BY f.id LIMIT 1",
        rusqlite::params![id, config.source, config.config.to_string()],
        |row| row.get(0),
    )
    .optional()
}

/// The result of a named refresh with the current config.
fn refreshed(
    (refresh, stored): (Refresh, Option<Box<super::Feed>>),
) -> Result<ConfigChange, ConfigError> {
    match (refresh, stored) {
        (Refresh::Added(_), Some(feed)) => {
            Ok(ConfigChange::Refreshed(SourceSettings::from(&*feed)))
        }
        (Refresh::Failed(error), _) => Err(ConfigError::Fetch(error)),
        (Refresh::Skipped(skip), _) => Err(skipped(skip)),
        (Refresh::Added(_), None) => unreachable!("a refresh that reports stores the feed"),
    }
}

fn skipped(skip: Skip) -> ConfigError {
    match skip {
        Skip::Changed => ConfigError::Conflict,
        Skip::Missing => StorageError::Sql(rusqlite::Error::QueryReturnedNoRows).into(),
        Skip::Cancelled => ConfigError::Cancelled,
        skip => ConfigError::Skipped(skip),
    }
}

/// What [`find_config`] found.
#[derive(Debug)]
pub struct Configs {
    /// The subscription as it was read. A change is only valid while it still has this.
    pub from: FeedConfig,
    /// The same source and address with the new, normalized config.
    pub to: FeedConfig,
}

fn plugin_name(config: &FeedConfig) -> Option<&str> {
    config.source.strip_prefix("plugin:")
}

/// Normalize plugin options as the subscription key compares them.
fn parse_options(text: &str) -> Result<Value, ConfigError> {
    PluginSource::parse_config(text).map_err(|e| invalid(format!("invalid config JSON: {e}")))
}

/// Check options against the declaration of the plugin's current file, without
/// calling a hook, as each fetch does again.
async fn check_options(plugins: &Plugins, name: &str, options: &Value) -> Result<(), ConfigError> {
    let manifest = plugins
        .load(name)
        .await
        .map_err(|e| invalid(e.to_string()))?;
    if !manifest.fetch {
        return Err(invalid(format!("{name} has no fetch hook")));
    }
    if options.get("url").is_some() {
        return Err(invalid("config.url is supplied by fft".into()));
    }
    manifest
        .check_config(options)
        .map_err(|e| invalid(format!("{name}: {e}")))
}

impl FeedConfig {
    /// The same subscription with another config: `text` is the whole new config
    /// in its stored shape, normalized as `fft add` does.
    pub fn with_config(&self, text: &str) -> Result<FeedConfig, ConfigError> {
        let config = if self.source == "css" {
            CssSelectors::parse(text).map_err(invalid)?.value()
        } else if plugin_name(self).is_some() {
            parse_options(text)?
        } else {
            return Err(ConfigError::Unsupported(self.source.clone()));
        };
        Ok(FeedConfig {
            config,
            ..self.clone()
        })
    }
}

/// Subscribe to `url` with plugin `name` and its options as JSON text, as
/// `fft add --plugin` does. An existing subscription with the same options is
/// returned as it is, with `false`. Returns (id, created).
pub async fn subscribe_plugin(
    db: &Storage,
    source: &PluginSource,
    url: Url,
    name: &str,
    options: &str,
    folder: Option<i64>,
) -> Result<(i64, bool), ConfigError> {
    let config = FeedConfig {
        url: url.into(),
        source: format!("plugin:{name}"),
        config: parse_options(options)?,
    };
    if let Some(id) = db.subscription_id(config.clone()).await? {
        return Ok((id, false));
    }
    let revision = db.read(super::transform::plugin_revision).await?;
    check_options(&source.plugins, name, &config.config).await?;
    let result = super::Source::fetch(source, &config, &FetchState::default()).await?;
    db.subscribe_in(config, result, folder, Some(source), Some(revision))
        .await?
        .ok_or(ConfigError::Conflict)
}

/// Read subscription `id` and build its new config from `text`. Pass both to
/// [`Scheduler::replace_config`]. Plugin options are checked against the
/// plugin's declaration. A missing feed is `StorageError::Sql(QueryReturnedNoRows)`.
pub async fn find_config(
    db: &Storage,
    plugins: Option<&Plugins>,
    id: i64,
    text: &str,
) -> Result<Configs, ConfigError> {
    let from = db.feed(id).await?.config;
    let to = from.with_config(text)?;
    if let Some(name) = plugin_name(&to) {
        let plugins = plugins.ok_or(StorageError::MissingRuntime)?;
        check_options(plugins, name, &to.config).await?;
    }
    Ok(Configs { from, to })
}

impl Scheduler {
    /// Give subscription `id` the config `to` from [`find_config`]. Only a
    /// successful fetch with it changes the config, together with its articles,
    /// under the feed's lock. Fails with `Conflict` if the subscription no longer
    /// has `from`.
    pub async fn replace_config(
        &self,
        id: i64,
        from: &FeedConfig,
        to: FeedConfig,
    ) -> Result<ConfigChange, ConfigError> {
        if to == *from {
            return refreshed(self.refresh_reporting(id, from).await?);
        }
        let stop = self.cancelled();
        tokio::pin!(stop);
        let claim = tokio::select! {
            biased;
            _ = &mut stop => return Err(ConfigError::Cancelled),
            claim = self.claim(id, Mode::Explicit, Some(from)) => claim?,
        };
        let (current, mut lock) = match claim {
            Claim::Ready(feed, lock) => (feed, lock),
            Claim::Skipped(skip) => return Err(skipped(skip)),
        };
        let check = to.clone();
        if let Some(owner) = self.db.read(move |db| taken(db, id, &check)).await? {
            return Err(ConfigError::Taken(owner));
        }
        let revision = if plugin_name(&to).is_some() {
            Some(self.db.read(super::transform::plugin_revision).await?)
        } else {
            None
        };
        let source = self.adapter(&to.source).expect("checked at claim");
        self.announce(&mut lock, id);
        // Without the old validators, so that the page is checked with the new config.
        let batch = tokio::select! {
            biased;
            _ = &mut stop => return Err(ConfigError::Cancelled),
            batch = async {
                let result = source.fetch(&to, &FetchState::default()).await?;
                let plugins = self.plugins.as_ref();
                Ok::<_, ConfigError>(
                    super::transform::prepare(&self.db, Some(id), &to.url, result, plugins)
                        .await?,
                )
            } => batch?,
        };
        let now = (self.now)();
        let interval = self.interval;
        self.db
            .write(move |db| {
                // Keep the feed's lock through commit, even if the caller is dropped.
                let _lock = lock;
                let tx = db.transaction()?;
                let latest = tx.query_row("SELECT * FROM feeds WHERE id=?", [id], super::feed)?;
                if !unchanged(&current, &latest)
                    || (revision.is_some()
                        && revision != Some(super::transform::plugin_revision(&tx)?))
                {
                    return Ok(Err(ConfigError::Conflict));
                }
                if let Some(owner) = taken(&tx, id, &to)? {
                    return Ok(Err(ConfigError::Taken(owner)));
                }
                tx.execute(
                    "UPDATE feeds SET config=? WHERE id=?",
                    (to.config.to_string(), id),
                )?;
                // The address stays, even if the page moved permanently: the
                // fetch only checks the new config. A later refresh may follow it.
                let mut batch = batch;
                batch.result.permanent_url = None;
                super::store_success(&tx, id, batch, now, interval)?;
                let stored = tx.query_row("SELECT * FROM feeds WHERE id=?", [id], super::feed)?;
                tx.commit()?;
                Ok(Ok(ConfigChange::Replaced(SourceSettings::from(&stored))))
            })
            .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        feeds::{Discovery, FeedSource},
        http::HttpClient,
    };
    use axum::{Router, routing::get};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    const PAGE: &str = r#"<html><head><title>News</title></head><body>
        <article><h2><a href="/one">One</a></h2><p class="lead">First</p></article>
        <article><h2><a href="/two">Two</a></h2><p class="lead">Second</p></article>
        </body></html>"#;

    fn selectors(title: Option<&str>) -> String {
        serde_json::json!({"item":"article","link":"h2 a","title":title}).to_string()
    }

    #[tokio::test]
    async fn selectors_change_in_place_and_keep_articles() {
        let hits = Arc::new(AtomicUsize::new(0));
        let count = hits.clone();
        let site = Router::new().route(
            "/",
            get(move || async move {
                count.fetch_add(1, Ordering::SeqCst);
                axum::response::Html(PAGE)
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, site).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let db = Storage::open(dir.path()).await.unwrap();
        let http = HttpClient::new().unwrap();
        let source = FeedSource::new(http.clone());
        let scheduler = Scheduler::new(db.clone(), source.clone());
        let page = FeedConfig::builtin(origin.clone());
        let subscribe = async |text: &str| {
            let config = page.with_config(text);
            assert!(matches!(config, Err(ConfigError::Unsupported(_))));
            let config = FeedConfig {
                source: "css".into(),
                ..page.clone()
            }
            .with_config(text)
            .unwrap();
            let (result, _) = source
                .fetch_css(&config, &Default::default())
                .await
                .unwrap();
            let found = Discovery::Fetched(Box::new(result));
            db.subscribe_discovered(config, found, None, None)
                .await
                .unwrap()
                .0
        };
        let id = subscribe(&selectors(None)).await;
        let other = subscribe(&selectors(Some("p"))).await;
        // Arrival order, oldest first: the page lists the newest first.
        let entries = db.entries(id).await.unwrap();
        let titles = |entries: &[crate::feeds::StoredEntry]| {
            entries
                .iter()
                .map(|e| (e.id, e.title.clone().unwrap()))
                .collect::<Vec<_>>()
        };
        let ids: Vec<_> = entries.iter().map(|e| e.id).collect();
        assert_eq!(
            titles(&entries),
            [(ids[0], "Two".into()), (ids[1], "One".into())]
        );
        let starred = ids[0];
        db.write(move |db| {
            db.execute(
                "UPDATE entry_state SET starred_at=1 WHERE entry_id=?",
                [starred],
            )
        })
        .await
        .unwrap();
        let change = async |text: &str| {
            let found = find_config(&db, None, id, text).await?;
            scheduler.replace_config(id, &found.from, found.to).await
        };

        // Another subscription's selectors, normalized as `fft add` does.
        let error = change(&selectors(Some(" p "))).await;
        assert!(
            matches!(error, Err(ConfigError::Taken(o)) if o == other),
            "{error:?}"
        );
        for bad in [
            "[\"article\",\"a\"]",
            r#"{"item":"article"}"#,
            r#"{"item":"a","link":"a","x":1}"#,
        ] {
            let error = change(bad).await;
            assert!(
                matches!(error, Err(ConfigError::Invalid(_))),
                "{bad}: {error:?}"
            );
        }
        let requests = hits.load(Ordering::SeqCst);
        // A selector that finds nothing changes nothing.
        let error = change(r#"{"item":"li","link":"a"}"#).await;
        assert!(matches!(error, Err(ConfigError::Fetch(_))), "{error:?}");
        assert_eq!(hits.load(Ordering::SeqCst), requests + 1);
        let before = db.feed(id).await.unwrap();
        assert_eq!(before.config.config["title"], Value::Null);
        assert_eq!(before.last_error, None);

        // A choice made before another change is stale.
        let stale = find_config(&db, None, id, &selectors(Some(".lead")))
            .await
            .unwrap();
        let current = find_config(&db, None, id, &selectors(Some("h2")))
            .await
            .unwrap();
        let replaced = scheduler
            .replace_config(id, &current.from, current.to)
            .await;
        assert!(
            matches!(replaced, Ok(ConfigChange::Replaced(_))),
            "{replaced:?}"
        );
        let error = scheduler.replace_config(id, &stale.from, stale.to).await;
        assert!(matches!(error, Err(ConfigError::Conflict)), "{error:?}");

        // The result is the feed as the change stored it, unaffected by later writers.
        let Ok(ConfigChange::Replaced(stored)) = change(&selectors(Some(".lead"))).await else {
            panic!("not replaced");
        };
        assert_eq!((stored.id, stored.source.as_str()), (id, "css"));
        assert_eq!(
            (stored.url.as_str(), stored.title.as_deref()),
            (origin.as_str(), Some("News"))
        );
        assert_eq!(stored.config["title"], ".lead");
        let after = db.entries(id).await.unwrap();
        assert_eq!(
            titles(&after),
            [(ids[0], "Second".into()), (ids[1], "First".into())]
        );
        assert!(after[0].starred_at.is_some());
        assert_eq!(db.feed(id).await.unwrap().config.config["title"], ".lead");

        // The same selectors again are a refresh, which respects a retry deadline.
        let refreshed = change(&selectors(Some(".lead"))).await;
        let Ok(ConfigChange::Refreshed(again)) = refreshed else {
            panic!("{refreshed:?}");
        };
        assert_eq!(again.config, stored.config);
        db.remove_feed(other).await.unwrap();
        assert_eq!(stored.config["title"], ".lead");
        db.write(move |db| {
            db.execute(
                "UPDATE feeds SET retry_after_until=unixepoch()+600 WHERE id=?",
                [id],
            )
        })
        .await
        .unwrap();
        let requests = hits.load(Ordering::SeqCst);
        let error = change(&selectors(None)).await;
        assert!(
            matches!(error, Err(ConfigError::Skipped(Skip::RetryAt(_)))),
            "{error:?}"
        );
        assert_eq!(hits.load(Ordering::SeqCst), requests);

        // A feed removed in the meantime is unknown, not changed.
        let found = find_config(&db, None, id, &selectors(None)).await.unwrap();
        db.remove_feed(id).await.unwrap();
        let error = scheduler.replace_config(id, &found.from, found.to).await;
        assert!(
            matches!(
                error,
                Err(ConfigError::Storage(StorageError::Sql(
                    rusqlite::Error::QueryReturnedNoRows
                )))
            ),
            "{error:?}"
        );
        server.abort();
    }

    #[tokio::test]
    async fn changes_keep_the_address_and_respect_former_addresses() {
        use axum::response::{IntoResponse, Redirect};
        // 0: /old moves to /first, 1: to /second. 2: /first moves to /third.
        let state = Arc::new(AtomicUsize::new(0));
        let (old, first) = (state.clone(), state.clone());
        let site = Router::new()
            .route(
                "/old",
                get(move || async move {
                    match old.load(Ordering::SeqCst) {
                        0 => Redirect::permanent("/first"),
                        _ => Redirect::permanent("/second"),
                    }
                }),
            )
            .route(
                "/first",
                get(move || async move {
                    match first.load(Ordering::SeqCst) {
                        2 => Redirect::permanent("/third").into_response(),
                        _ => axum::response::Html(PAGE).into_response(),
                    }
                }),
            )
            .route("/second", get(|| async { axum::response::Html(PAGE) }))
            .route("/third", get(|| async { axum::response::Html(PAGE) }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, site).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let db = Storage::open(dir.path()).await.unwrap();
        let source = FeedSource::new(HttpClient::new().unwrap());
        let scheduler = Scheduler::new(db.clone(), source.clone());
        let at = |path: &str, title: Option<&str>| {
            FeedConfig {
                url: format!("{origin}{path}"),
                source: "css".into(),
                config: Value::Null,
            }
            .with_config(&selectors(title))
            .unwrap()
        };
        let subscribe = async |config: FeedConfig| {
            let (result, _) = source
                .fetch_css(&config, &Default::default())
                .await
                .unwrap();
            let found = Discovery::Fetched(Box::new(result));
            db.subscribe_discovered(config, found, None, None)
                .await
                .unwrap()
                .0
        };
        // Both came through /old, which each keeps as a former address.
        let first = subscribe(at("/old", None)).await;
        state.store(1, Ordering::SeqCst);
        let second = subscribe(at("/old", Some("p"))).await;
        assert_ne!(first, second);
        assert_eq!(
            db.feed(first).await.unwrap().config.url,
            format!("{origin}/first")
        );
        let owner = |title| db.subscription_id(at("/old", title));
        assert_eq!(owner(Some("p")).await.unwrap(), Some(second));

        // Feed 1 with feed 2's selectors would share /old with it.
        let found = find_config(&db, None, first, &selectors(Some("p")))
            .await
            .unwrap();
        let error = scheduler.replace_config(first, &found.from, found.to).await;
        assert!(
            matches!(error, Err(ConfigError::Taken(o)) if o == second),
            "{error:?}"
        );
        assert_eq!(owner(Some("p")).await.unwrap(), Some(second));
        assert_eq!(owner(None).await.unwrap(), Some(first));

        // A page that moved meanwhile keeps its address and former addresses.
        state.store(2, Ordering::SeqCst);
        let found = find_config(&db, None, first, &selectors(Some("h2")))
            .await
            .unwrap();
        let Ok(ConfigChange::Replaced(stored)) =
            scheduler.replace_config(first, &found.from, found.to).await
        else {
            panic!("not replaced");
        };
        assert_eq!(stored.url, format!("{origin}/first"));
        assert_eq!(db.feed(first).await.unwrap().config.url, stored.url);
        assert_eq!(owner(Some("h2")).await.unwrap(), Some(first));
        assert_eq!(
            db.feed(second).await.unwrap().config,
            at("/second", Some("p"))
        );
        server.abort();
    }
}
