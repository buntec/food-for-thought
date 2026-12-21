//! The selectors of CSS subscriptions and the options of plugin subscriptions:
//! subscribing with a plugin (`fft add --plugin`, `POST /api/feeds`) and changing
//! either in place (`fft source`, `PUT /api/feeds/{id}/config`).
//! `docs/ingestion.md`, "Changing a subscription's selectors or options", describes the rules.
use super::{
    CssSelectors, FeedConfig, FetchError, FetchState, PluginSource, Refresh, Scheduler, Skip,
    scheduler::{Claim, Mode, unchanged},
    subscriptions::existing,
};
use crate::{
    plugins::Plugins,
    storage::{Storage, StorageError},
};
use reqwest::Url;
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

#[derive(Debug)]
pub enum ConfigChange {
    /// The subscription has the new config, and the fetch with it was stored.
    Replaced,
    /// The config is the current one, so this was a refresh. Anything but
    /// `Refresh::Added` means it failed.
    Refreshed(Refresh),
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
            let selectors = CssSelectors::parse(text).map_err(invalid)?;
            let url = Url::parse(&self.url).map_err(|e| invalid(e.to_string()))?;
            selectors.config(url).config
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
    check_options(&source.plugins, name, &config.config).await?;
    let result = super::Source::fetch(source, &config, &FetchState::default()).await?;
    Ok(db.subscribe(config, result, folder, source).await?)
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
            return match self.refresh_at(id, from).await? {
                Refresh::Skipped(Skip::Changed) => Err(ConfigError::Conflict),
                refresh => Ok(ConfigChange::Refreshed(refresh)),
            };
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
            Claim::Skipped(Skip::Changed) => return Err(ConfigError::Conflict),
            Claim::Skipped(Skip::Missing) => {
                return Err(StorageError::Sql(rusqlite::Error::QueryReturnedNoRows).into());
            }
            Claim::Skipped(Skip::Cancelled) => return Err(ConfigError::Cancelled),
            Claim::Skipped(skip) => return Err(ConfigError::Skipped(skip)),
        };
        let check = to.clone();
        let owner = self.db.read(move |db| existing(db, &check, None)).await?;
        if let Some(owner) = owner.filter(|&owner| owner != id) {
            return Err(ConfigError::Taken(owner));
        }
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
                if !unchanged(&current, &latest) {
                    return Ok(Err(ConfigError::Conflict));
                }
                // A permanent redirect may lead to another subscription's address.
                let target = batch.result.permanent_url.as_deref();
                if let Some(owner) = existing(&tx, &to, target)?.filter(|&owner| owner != id) {
                    return Ok(Err(ConfigError::Taken(owner)));
                }
                tx.execute(
                    "UPDATE feeds SET config=? WHERE id=?",
                    (to.config.to_string(), id),
                )?;
                super::store_success(&tx, id, batch, now, interval)?;
                tx.commit()?;
                Ok(Ok(ConfigChange::Replaced))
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
            matches!(replaced, Ok(ConfigChange::Replaced)),
            "{replaced:?}"
        );
        let error = scheduler.replace_config(id, &stale.from, stale.to).await;
        assert!(matches!(error, Err(ConfigError::Conflict)), "{error:?}");

        let replaced = change(&selectors(Some(".lead"))).await;
        assert!(
            matches!(replaced, Ok(ConfigChange::Replaced)),
            "{replaced:?}"
        );
        let after = db.entries(id).await.unwrap();
        assert_eq!(
            titles(&after),
            [(ids[0], "Second".into()), (ids[1], "First".into())]
        );
        assert!(after[0].starred_at.is_some());
        assert_eq!(db.feed(id).await.unwrap().config.config["title"], ".lead");

        // The same selectors again are a refresh, which respects a retry deadline.
        let refreshed = change(&selectors(Some(".lead"))).await;
        assert!(
            matches!(refreshed, Ok(ConfigChange::Refreshed(Refresh::Added(0)))),
            "{refreshed:?}"
        );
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
}
