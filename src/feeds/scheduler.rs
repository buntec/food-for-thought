use super::{Feed, FetchError, Source, feed, store_success};
use crate::storage::{Storage, StorageError};
use rusqlite::{OptionalExtension, params};
use std::{
    collections::HashMap,
    fs::File,
    num::NonZeroU32,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use tokio::{sync::watch, task::JoinSet, time::Instant};

/// How often to refresh a feed without an interval of its own, in seconds.
pub const DEFAULT_INTERVAL: u32 = 3600;
const MAX_FETCHES: usize = 16;

#[derive(Debug)]
pub enum Refresh {
    Added(usize),
    Failed(FetchError),
    Skipped(Skip),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Skip {
    Busy,
    Gone,
    Disabled,
    RetryAt(i64),
    Missing,
    Changed,
    Unsupported(String),
    Cancelled,
}

#[derive(PartialEq)]
pub(super) enum Mode {
    Scheduled,
    Batch,
    Explicit,
}

pub(super) enum Claim {
    Ready(Box<Feed>, FetchLock),
    Skipped(Skip),
}

type Progress = Arc<dyn Fn(i64, bool) + Send + Sync>;

pub(super) struct FetchLock {
    file: File,
    progress: Option<(i64, Progress)>,
}

impl Drop for FetchLock {
    fn drop(&mut self) {
        // Report completion before another attempt can claim this feed.
        if let Some((id, notify)) = &self.progress {
            notify(*id, false);
        }
        // A concurrently forked child may briefly hold a duplicate descriptor.
        // Release ownership now instead of waiting for the last close.
        if let Err(error) = self.file.unlock() {
            tracing::warn!(%error, "could not unlock feed file");
        }
    }
}

#[derive(Clone)]
pub struct Scheduler {
    shutdown: Option<watch::Receiver<()>>,
    progress: Option<Progress>,
    pub(super) db: Storage,
    pub(crate) plugins: Option<super::PluginSource>,
    source: Arc<dyn Source<Error = FetchError>>,
    pub(super) interval: u32,
    cooldowns: Arc<Mutex<HashMap<i64, Instant>>>,
    pub(super) now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

// JoinSet observes panics after the job has lost its feed ID. Remember
// which subscription to defer while the job unwinds.
struct DeferOnPanic<'a> {
    scheduler: &'a Scheduler,
    id: i64,
}

impl Drop for DeferOnPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.scheduler.defer(self.id, "fetch panicked");
        }
    }
}

impl Scheduler {
    /// The installed plugins, if this scheduler runs them.
    pub fn plugin_files(&self) -> Option<&crate::plugins::Plugins> {
        self.plugins.as_ref().map(|source| &source.plugins)
    }

    /// Schedules subscriptions with source "feed" or "css".
    pub fn new(db: Storage, source: impl Source<Error = FetchError> + 'static) -> Self {
        Self {
            db,
            shutdown: None,
            progress: None,
            source: Arc::new(source),
            plugins: None,
            interval: DEFAULT_INTERVAL,
            cooldowns: Default::default(),
            now: Arc::new(|| {
                SystemTime::UNIX_EPOCH
                    .elapsed()
                    .unwrap_or_default()
                    .as_secs() as i64
            }),
        }
    }

    pub fn with_plugins(mut self, plugins: super::PluginSource) -> Self {
        self.plugins = Some(plugins);
        self
    }

    pub(super) fn adapter(&self, source: &str) -> Option<&dyn Source<Error = FetchError>> {
        match source {
            "feed" | "css" => Some(self.source.as_ref()),
            s if s.starts_with("plugin:") => Some(self.plugins.as_ref()?),
            _ => None,
        }
    }

    pub(crate) fn with_shutdown(mut self, shutdown: watch::Receiver<()>) -> Self {
        self.shutdown = Some(shutdown);
        self
    }

    pub(crate) async fn cancelled(&self) {
        match self.shutdown.clone() {
            Some(mut stop) => {
                let _ = stop.changed().await;
            }
            None => std::future::pending().await,
        }
    }

    pub(crate) fn with_progress(
        mut self,
        notify: impl Fn(i64, bool) + Send + Sync + 'static,
    ) -> Self {
        self.progress = Some(Arc::new(notify));
        self
    }

    pub fn with_interval(mut self, seconds: NonZeroU32) -> Self {
        self.interval = seconds.get();
        self
    }

    /// Apply a new interval immediately to healthy feeds. Preserve retry deadlines.
    pub async fn set_interval(
        &self,
        id: i64,
        seconds: Option<NonZeroU32>,
    ) -> Result<(), StorageError> {
        let default = self.interval;
        self.db
            .write(move |db| store_interval(db, id, seconds, default))
            .await
    }

    pub(super) fn db(&self) -> &Storage {
        &self.db
    }

    pub(crate) fn default_interval(&self) -> u32 {
        self.interval
    }

    /// Explicit refresh bypasses local backoff and can revive a gone feed.
    /// Both manual modes honor publisher Retry-After deadlines.
    pub async fn refresh(&self, id: i64) -> Result<Refresh, StorageError> {
        Ok(self.manual(id, Mode::Explicit, None, false).await?.0)
    }

    /// An explicit refresh that skips as `Changed` unless the feed still has
    /// the address, source and config `expected`.
    pub(super) async fn refresh_at(
        &self,
        id: i64,
        expected: &super::FeedConfig,
    ) -> Result<Refresh, StorageError> {
        Ok(self
            .manual(id, Mode::Explicit, Some(expected), false)
            .await?
            .0)
    }

    /// As [`Self::refresh_at`], with the feed as the successful refresh stored it.
    pub(super) async fn refresh_reporting(
        &self,
        id: i64,
        expected: &super::FeedConfig,
    ) -> Result<(Refresh, Option<Box<Feed>>), StorageError> {
        self.manual(id, Mode::Explicit, Some(expected), true).await
    }

    /// Use for refresh-all. Never probe a gone feed in a batch.
    pub async fn refresh_in_batch(&self, id: i64) -> Result<Refresh, StorageError> {
        Ok(self.manual(id, Mode::Batch, None, false).await?.0)
    }

    async fn manual(
        &self,
        id: i64,
        mode: Mode,
        expected: Option<&super::FeedConfig>,
        report: bool,
    ) -> Result<(Refresh, Option<Box<Feed>>), StorageError> {
        // A batch may still be filling slots while the server drains.
        let stop = self.cancelled();
        tokio::pin!(stop);
        let claim = tokio::select! {
            biased;
            _ = &mut stop => return Ok((Refresh::Skipped(Skip::Cancelled), None)),
            claim = self.claim(id, mode, expected) => claim?,
        };
        match claim {
            Claim::Skipped(reason) => Ok((Refresh::Skipped(reason), None)),
            Claim::Ready(feed, lock) => self.fetch(feed, lock, stop, report).await,
        }
    }

    /// Stop accepting work, cancel network requests and drain any writes on shutdown.
    pub async fn run(&self, shutdown: impl Future<Output = ()>) -> Result<(), StorageError> {
        tokio::pin!(shutdown);
        let (stop, receiver) = watch::channel(());
        let mut jobs = JoinSet::new();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                _ = &mut shutdown => break,
                Some(done) = jobs.join_next() => log_job_error(done),
                _ = tick.tick(), if jobs.len() < MAX_FETCHES => {
                    let scheduler = self.clone();
                    let stop = stop.clone();
                    jobs.spawn(async move { scheduler.tick(&stop).await });
                }
            }
        }
        drop(receiver);
        while let Some(done) = jobs.join_next().await {
            log_job_error(done);
        }
        Ok(())
    }

    // One start per tick even after sleep. Look past busy feeds in the due index.
    async fn tick(&self, stop: &watch::Sender<()>) -> Result<(), StorageError> {
        let now = (self.now)();
        self.cooldowns
            .lock()
            .unwrap()
            .retain(|_, until| *until > Instant::now());
        // Page by the due index so even a whole page of locked or broken
        // subscriptions cannot hide the rest. Never hold a reader over HTTP.
        let plugins = self.plugins.is_some();
        let mut cursor = (i64::MIN, 0_i64);
        while !stop.is_closed() {
            let page = self
                .db
                .read(move |db| {
                    db.prepare(
                        "SELECT next_fetch_at,id FROM feeds
                     WHERE (next_fetch_at,id) > (?,?) AND next_fetch_at <= ? AND (source IN ('feed','css') OR (? AND source GLOB 'plugin:*'))
                     ORDER BY next_fetch_at,id LIMIT 64",
                    )?
                    .query_map((cursor.0, cursor.1, now, plugins), |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })?
                    .collect::<rusqlite::Result<Vec<(i64, i64)>>>()
                })
                .await?;
            let Some(&last) = page.last() else { break };
            cursor = last;
            let more = page.len() == 64;
            for (_, id) in page {
                if stop.is_closed() {
                    return Ok(());
                }
                if self.cooldowns.lock().unwrap().contains_key(&id) {
                    continue;
                }
                let _guard = DeferOnPanic {
                    scheduler: self,
                    id,
                };
                match self.claim(id, Mode::Scheduled, None).await {
                    Ok(Claim::Skipped(_)) => continue,
                    Err(error) => self.defer(id, error),
                    Ok(Claim::Ready(feed, lock)) => {
                        // Once HTTP starts, even a discarded response or failed
                        // commit consumes this tick's one network request.
                        if let Err(error) = self.fetch(feed, lock, stop.closed(), false).await {
                            self.defer(id, error);
                        }
                        return Ok(());
                    }
                }
            }
            if !more {
                break;
            }
        }
        Ok(())
    }

    fn defer(&self, id: i64, error: impl std::fmt::Display) {
        tracing::error!(id, %error, "deferring feed refresh");
        self.cooldowns
            .lock()
            .unwrap()
            .insert(id, Instant::now() + Duration::from_secs(60));
    }

    pub(super) async fn claim(
        &self,
        id: i64,
        mode: Mode,
        expected: Option<&super::FeedConfig>,
    ) -> Result<Claim, StorageError> {
        // Never create a permanent lock file for a typo or a stale client's ID.
        // Scheduled IDs just came from the database. Recheck every mode under lock.
        if mode != Mode::Scheduled
            && !self
                .db
                .read(move |db| {
                    db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM feeds WHERE id=?)",
                        [id],
                        |row| row.get::<_, bool>(0),
                    )
                })
                .await?
        {
            return Ok(Claim::Skipped(Skip::Missing));
        }
        // No lease timeout can safely cover a suspended process. The OS releases
        // this lock on crash. Never unlink a lock file while others can open it.
        let path = self.db.data_dir.join(format!("fetch-{id}.lock"));
        let lock = tokio::task::spawn_blocking(move || {
            let file = File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?;
            match file.try_lock() {
                Ok(()) => Ok(Some(FetchLock {
                    file,
                    progress: None,
                })),
                Err(std::fs::TryLockError::WouldBlock) => Ok(None),
                Err(std::fs::TryLockError::Error(e)) => Err(e),
            }
        })
        .await??;
        let Some(lock) = lock else {
            return Ok(Claim::Skipped(Skip::Busy));
        };
        let Some(current) = self
            .db
            .read(move |db| {
                db.query_row("SELECT * FROM feeds WHERE id=?", [id], feed)
                    .optional()
            })
            .await?
        else {
            return Ok(Claim::Skipped(Skip::Missing));
        };
        // A choice made before another process moved or changed the feed is stale.
        if expected.is_some_and(|config| *config != current.config) {
            return Ok(Claim::Skipped(Skip::Changed));
        }
        if self.adapter(&current.config.source).is_none() {
            return Ok(Claim::Skipped(Skip::Unsupported(current.config.source)));
        }
        if current.gone_at.is_some() {
            if mode != Mode::Explicit {
                return Ok(Claim::Skipped(Skip::Gone));
            }
        } else if current.next_fetch_at.is_none() {
            return Ok(Claim::Skipped(Skip::Disabled));
        }
        let deadline = if mode == Mode::Scheduled {
            current.next_fetch_at
        } else {
            current.retry_after_until
        };
        if let Some(due) = deadline.filter(|&due| due > (self.now)()) {
            return Ok(Claim::Skipped(Skip::RetryAt(due)));
        }
        Ok(Claim::Ready(Box::new(current), lock))
    }

    /// Report a fetch as active until the lock is released.
    pub(super) fn announce(&self, lock: &mut FetchLock, id: i64) {
        if let Some(notify) = &self.progress {
            lock.progress = Some((id, notify.clone()));
            notify(id, true);
        }
    }

    async fn fetch(
        &self,
        current: Box<Feed>,
        mut lock: FetchLock,
        stop: impl Future<Output = ()>,
        report: bool,
    ) -> Result<(Refresh, Option<Box<Feed>>), StorageError> {
        let id = current.id;
        let source = self
            .adapter(&current.config.source)
            .expect("checked at claim");
        self.announce(&mut lock, id);
        let result = tokio::select! {
            biased;
            _ = stop => return Ok((Refresh::Skipped(Skip::Cancelled), None)),
            result = async {
                match source.fetch(&current.config, &current.state).await {
                    Ok(result) => super::transform::prepare(
                        &self.db, Some(id), &current.config.url, result, self.plugins.as_ref(),
                    ).await.map(Ok),
                    Err(error) => Ok(Err(error)),
                }
            } => result?,
        };
        let now = (self.now)();
        let interval = self.interval;
        self.db
            .write(move |db| {
                // Keep ownership through commit even if the async caller is dropped.
                let _lock = lock;
                let tx = db.transaction()?;
                let latest = tx
                    .query_row("SELECT * FROM feeds WHERE id=?", [id], feed)
                    .optional()?;
                let Some(latest) = latest.filter(|f| unchanged(&current, f)) else {
                    return Ok((Refresh::Skipped(Skip::Changed), None));
                };
                let outcome = match result {
                    Ok(result) => {
                        let added = store_success(&tx, id, result, now, interval)?;
                        if report {
                            let stored =
                                tx.query_row("SELECT * FROM feeds WHERE id=?", [id], feed)?;
                            tx.commit()?;
                            return Ok((Refresh::Added(added), Some(Box::new(stored))));
                        }
                        Refresh::Added(added)
                    }
                    Err(error) => {
                        let count = latest.error_count.saturating_add(1);
                        let gone = if matches!(error, FetchError::Gone(_)) {
                            Some(now)
                        } else {
                            latest.gone_at
                        };
                        let until = retry_after_until(now, &error);
                        let next = gone
                            .is_none()
                            .then(|| backoff(now, count).max(until.unwrap_or(now)));
                        tx.execute(
                            "UPDATE feeds SET error_count=?, last_error=?, next_fetch_at=?,
                         gone_at=?, retry_after_until=? WHERE id=?",
                            params![count, error.to_string(), next, gone, until, id],
                        )?;
                        Refresh::Failed(error)
                    }
                };
                tx.commit()?;
                Ok((outcome, None))
            })
            .await
    }
}

pub(crate) fn store_interval(
    db: &rusqlite::Connection,
    id: i64,
    seconds: Option<NonZeroU32>,
    default: u32,
) -> rusqlite::Result<()> {
    let changed = db.execute(
        "UPDATE feeds SET fetch_interval_seconds=?1,
         next_fetch_at=CASE WHEN last_success_at IS NOT NULL AND error_count=0
             AND next_fetch_at IS NOT NULL THEN
             max(last_success_at + coalesce(?1, ?2), coalesce(retry_after_until, last_success_at))
             ELSE next_fetch_at END WHERE id=?3",
        (seconds.map(NonZeroU32::get), default, id),
    )?;
    if changed == 0 {
        return Err(rusqlite::Error::QueryReturnedNoRows);
    }
    Ok(())
}

pub(super) fn unchanged(before: &Feed, after: &Feed) -> bool {
    before.config == after.config
        && before.state == after.state
        && before.last_success_at == after.last_success_at
        && before.error_count == after.error_count
        && before.gone_at == after.gone_at
        && before.retry_after_until == after.retry_after_until
        && (before.next_fetch_at == after.next_fetch_at
            || before.fetch_interval_seconds != after.fetch_interval_seconds)
}

fn log_job_error(done: Result<Result<(), StorageError>, tokio::task::JoinError>) {
    if let Err(error) = done.map_err(StorageError::from).and_then(|result| result) {
        tracing::error!(%error, "scheduler job failed");
    }
}

const MAX_RETRY_SECONDS: u64 = 7 * 86400;

impl FetchError {
    /// Bound publisher-supplied delays consistently for API clients and scheduling.
    pub(crate) fn retry_after_seconds(&self) -> Option<u64> {
        let delay = match self {
            Self::RateLimited { retry_after, .. } => *retry_after,
            Self::Plugin(error) => error.rate_limit.as_ref()?.retry_after,
            _ => None,
        }?;
        let seconds = delay
            .as_secs()
            .saturating_add(u64::from(delay.subsec_nanos() != 0));
        Some(seconds.min(MAX_RETRY_SECONDS))
    }

    pub(super) fn retry_delay(&self) -> Option<i64> {
        // Integer timestamps truncate receipt time. Allow one extra second.
        Some((self.retry_after_seconds()? + 1).min(MAX_RETRY_SECONDS) as i64)
    }
}

fn retry_after_until(now: i64, error: &FetchError) -> Option<i64> {
    Some(now.saturating_add(error.retry_delay()?))
}

fn backoff(now: i64, count: i64) -> i64 {
    let ceiling = (120_i64 << count.saturating_sub(1).clamp(0, 10)).min(24 * 3600);
    now.saturating_add(fastrand::i64(ceiling / 2..=ceiling))
}

#[cfg(test)]
mod tests;
