//! Shared SQLite connections for the CLI and server.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use thiserror::Error;
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio::task::spawn_blocking;

const MIGRATIONS: &[&str] = &[include_str!("../../migrations/001_init.sql")];
const KEEP_BACKUPS: usize = 3;
const DATABASE: &str = "fft.sqlite3";

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("cannot open database {}: {source}", path.display())]
    Open {
        path: PathBuf,
        source: Box<StorageError>,
    },
    #[error("storage I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("SQLite operation failed: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("database schema {found} requires a newer fft (this build supports {supported})")]
    TooNew { found: i64, supported: usize },
    #[error("invalid database schema version {0}")]
    InvalidVersion(i64),
    #[error("SQLite could not enable WAL mode (got {0})")]
    JournalMode(String),
    #[error("migration {version} failed: {source}")]
    Migration {
        version: usize,
        source: rusqlite::Error,
    },
    #[error("database worker failed: {0}")]
    Worker(#[from] tokio::task::JoinError),
}

type Result<T> = std::result::Result<T, StorageError>;
type SharedConnection = Arc<Mutex<Connection>>;

/// Open once per process and clone to share the connections across tasks.
#[derive(Clone)]
pub struct Storage {
    writer: SharedConnection,
    readers: [SharedConnection; 2],
}

impl Storage {
    pub async fn open(data_dir: impl AsRef<Path>) -> Result<Self> {
        let dir = data_dir.as_ref().to_owned();
        spawn_blocking(move || {
            Self::initialize(&dir, MIGRATIONS).map_err(|source| StorageError::Open {
                path: dir.join(DATABASE),
                source: Box::new(source),
            })
        })
        .await?
    }

    fn initialize(dir: &Path, migrations: &[&str]) -> Result<Self> {
        fs::create_dir_all(dir)?;
        // Serialize even the switch to WAL, which can race before BEGIN IMMEDIATE.
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("fft.lock"))?;
        lock.lock()?;
        let path = dir.join(DATABASE);
        let existing = path.try_exists()? && path.metadata()?.len() > 0;
        let mut writer = Connection::open(&path)?;
        configure(&writer)?;
        let mode: String = writer.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
        if mode != "wal" {
            return Err(StorageError::JournalMode(mode));
        }
        let reader = || -> Result<Connection> {
            let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            configure(&conn)?;
            Ok(conn)
        };
        let first = reader()?;
        migrate(&mut writer, existing.then_some((&first, dir)), migrations)?;
        Ok(Self {
            writer: Arc::new(Mutex::new(writer)),
            readers: [Arc::new(Mutex::new(first)), Arc::new(Mutex::new(reader()?))],
        })
    }

    /// Run a synchronous query on the first available read-only connection.
    pub async fn read<T: Send + 'static>(
        &self,
        query: impl FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T> {
        let guard = tokio::select! {
            guard = self.readers[0].clone().lock_owned() => guard,
            guard = self.readers[1].clone().lock_owned() => guard,
        };
        run(guard, move |conn| query(conn)).await
    }

    /// Use Connection::transaction inside the closure for multi-statement changes.
    pub async fn write<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T> {
        run(self.writer.clone().lock_owned().await, operation).await
    }
}

// Wait for a free connection asynchronously. Only the SQLite work occupies a
// blocking thread, and it retains the guard even if its caller is cancelled.
async fn run<T: Send + 'static>(
    mut conn: OwnedMutexGuard<Connection>,
    operation: impl FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
) -> Result<T> {
    Ok(spawn_blocking(move || operation(&mut conn)).await??)
}

fn configure(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.pragma_update(None, "foreign_keys", true)?;
    Ok(())
}

fn migrate(
    writer: &mut Connection,
    backup_source: Option<(&Connection, &Path)>,
    migrations: &[&str],
) -> Result<()> {
    let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let current = usize::try_from(version).map_err(|_| StorageError::InvalidVersion(version))?;
    if current > migrations.len() {
        return Err(StorageError::TooNew {
            found: version,
            supported: migrations.len(),
        });
    }
    if current == migrations.len() {
        return Ok(());
    }
    // The writer excludes other commits until migration finishes. Back up
    // through a separate reader because the source cannot be in a write txn.
    if let Some((reader, dir)) = backup_source {
        backup(reader, dir)?;
    }
    for (index, sql) in migrations.iter().enumerate().skip(current) {
        tx.execute_batch(sql)
            .map_err(|source| StorageError::Migration {
                version: index + 1,
                source,
            })?;
    }
    tx.pragma_update(None, "user_version", migrations.len() as i64)?;
    tx.commit()?;
    Ok(())
}

fn backup(reader: &Connection, dir: &Path) -> Result<()> {
    let dir = dir.join("backups");
    fs::create_dir_all(&dir)?;
    let mut previous = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if let Some(number) = name
            .to_str()
            .and_then(|s| s.strip_prefix("fft-"))
            .and_then(|s| s.strip_suffix(".sqlite3"))
            .and_then(|s| s.parse::<u64>().ok())
        {
            previous.push((number, entry.path()));
        }
    }
    previous.sort_unstable();
    let next = previous
        .last()
        .map_or(0, |(n, _)| *n)
        .checked_add(1)
        .ok_or_else(|| io::Error::other("backup sequence exhausted"))?;
    let temp = tempfile::NamedTempFile::new_in(&dir)?;
    reader.backup(
        rusqlite::MAIN_DB,
        temp.path(),
        rusqlite::backup::NO_PROGRESS,
    )?;
    // A copy inherits WAL mode. Make it standalone so read-only inspection
    // doesn't leave -wal and -shm files behind after rotation.
    Connection::open(temp.path())?.pragma_update(None, "journal_mode", "DELETE")?;
    temp.persist_noclobber(dir.join(format!("fft-{next}.sqlite3")))
        .map_err(|err| err.error)?;
    for (_, path) in previous.iter().rev().skip(KEEP_BACKUPS - 1) {
        fs::remove_file(path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
