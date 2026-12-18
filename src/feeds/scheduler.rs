use super::{Feed, FetchError, Source, feed, store_success};
use crate::storage::{Storage, StorageError};
use rusqlite::{OptionalExtension, params};
use std::{
    fs::File,
    num::NonZeroU32,
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::{sync::watch, task::JoinSet};

pub(super) const DEFAULT_INTERVAL: u32 = 3600;
const MAX_FETCHES: usize = 16;

#[derive(Debug)]
pub enum Refresh {
    Added(usize),
    Failed(FetchError),
    /// Missing, changed, disabled, backing off or already being fetched.
    Skipped,
}

#[derive(Clone)]
pub struct Scheduler {
    db: Storage,
    source: Arc<dyn Source<Error = FetchError>>,
    interval: u32,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl Scheduler {
    /// Schedules subscriptions with source "feed".
    pub fn new(db: Storage, source: impl Source<Error = FetchError> + 'static) -> Self {
        Self {
            db,
            source: Arc::new(source),
            interval: DEFAULT_INTERVAL,
            now: Arc::new(|| {
                SystemTime::UNIX_EPOCH
                    .elapsed()
                    .unwrap_or_default()
                    .as_secs() as i64
            }),
        }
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
            .write(move |db| {
                let changed = db.execute(
                    "UPDATE feeds SET fetch_interval_seconds=?1,
                next_fetch_at=CASE WHEN last_success_at IS NOT NULL AND error_count=0
                    AND next_fetch_at IS NOT NULL THEN last_success_at + coalesce(?1, ?2)
                    ELSE next_fetch_at END WHERE id=?3",
                    (seconds.map(NonZeroU32::get), default, id),
                )?;
                if changed == 0 {
                    return Err(rusqlite::Error::QueryReturnedNoRows);
                }
                Ok(())
            })
            .await
    }

    /// Manual refresh bypasses the regular interval but honors backoff and gone feeds.
    pub async fn refresh(&self, id: i64) -> Result<Refresh, StorageError> {
        self.attempt(id, true, std::future::pending()).await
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
                Some(done) = jobs.join_next() => done??,
                _ = tick.tick(), if jobs.len() < MAX_FETCHES => {
                    let scheduler = self.clone();
                    let stop = stop.clone();
                    jobs.spawn(async move { scheduler.tick(&stop).await });
                }
            }
        }
        drop(receiver);
        while let Some(done) = jobs.join_next().await {
            done??;
        }
        Ok(())
    }

    // One start per tick even after sleep. Look past busy feeds in the due index.
    async fn tick(&self, stop: &watch::Sender<()>) -> Result<(), StorageError> {
        let now = (self.now)();
        let ids = self
            .db
            .read(move |db| {
                db.prepare(
                    "SELECT id FROM feeds WHERE next_fetch_at <= ? AND source='feed'
                ORDER BY next_fetch_at,id LIMIT 64",
                )?
                .query_map([now], |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<i64>>>()
            })
            .await?;
        for id in ids {
            if stop.is_closed()
                || !matches!(
                    self.attempt(id, false, stop.closed()).await?,
                    Refresh::Skipped
                )
            {
                break;
            }
        }
        Ok(())
    }

    async fn attempt(
        &self,
        id: i64,
        manual: bool,
        stop: impl Future<Output = ()>,
    ) -> Result<Refresh, StorageError> {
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
                Ok(()) => Ok(Some(file)),
                Err(std::fs::TryLockError::WouldBlock) => Ok(None),
                Err(std::fs::TryLockError::Error(e)) => Err(e),
            }
        })
        .await??;
        let Some(lock) = lock else {
            return Ok(Refresh::Skipped);
        };
        let Some(current) = self
            .db
            .read(move |db| {
                db.query_row(
                    "SELECT * FROM feeds WHERE id=? AND source='feed'",
                    [id],
                    feed,
                )
                .optional()
            })
            .await?
        else {
            return Ok(Refresh::Skipped);
        };
        let Some(due) = current.next_fetch_at else {
            return Ok(Refresh::Skipped);
        };
        if due > (self.now)() && (!manual || current.error_count > 0) {
            return Ok(Refresh::Skipped);
        }
        let result = tokio::select! {
            biased;
            _ = stop => return Ok(Refresh::Skipped),
            result = self.source.fetch(&current.config,&current.state) => result,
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
                    return Ok(Refresh::Skipped);
                };
                let outcome = match result {
                    Ok(result) => Refresh::Added(store_success(&tx, id, result, now, interval)?),
                    Err(error) => {
                        let count = latest.error_count.saturating_add(1);
                        let next = retry_at(now, count, &error);
                        tx.execute(
                            "UPDATE feeds SET error_count=?, last_error=?, next_fetch_at=?,
                         gone_at=? WHERE id=?",
                            params![
                                count,
                                error.to_string(),
                                next,
                                next.is_none().then_some(now),
                                id
                            ],
                        )?;
                        Refresh::Failed(error)
                    }
                };
                tx.commit()?;
                Ok(outcome)
            })
            .await
    }
}

fn unchanged(before: &Feed, after: &Feed) -> bool {
    before.config == after.config
        && before.state == after.state
        && before.last_success_at == after.last_success_at
        && before.error_count == after.error_count
        && after.next_fetch_at.is_some()
        && (before.next_fetch_at == after.next_fetch_at
            || before.fetch_interval_seconds != after.fetch_interval_seconds)
}

fn retry_at(now: i64, count: i64, error: &FetchError) -> Option<i64> {
    let floor = match error {
        FetchError::Gone(_) => return None,
        FetchError::RateLimited {
            retry_after: Some(delay),
            ..
        } => i64::try_from(delay.as_secs())
            .unwrap_or(i64::MAX)
            // Both receipt time and the delay can have fractional seconds.
            .saturating_add(1 + i64::from(delay.subsec_nanos() != 0)),
        _ => 0,
    };
    let ceiling = (120_i64 << count.saturating_sub(1).clamp(0, 10)).min(24 * 3600);
    Some(now.saturating_add(fastrand::i64(ceiling / 2..=ceiling).max(floor)))
}

#[cfg(test)]
mod tests;
