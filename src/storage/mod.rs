//! Shared SQLite connections for the CLI and server.

use std::fs::{self, File};
use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use thiserror::Error;
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio::task::spawn_blocking;

mod library_backup;
pub use library_backup::backup_library;

const MIGRATIONS: &[&str] = &[
    include_str!("../../migrations/001_init.sql"),
    include_str!("../../migrations/002_feeds.sql"),
    include_str!("../../migrations/003_entry_matching.sql"),
    include_str!("../../migrations/004_scheduler.sql"),
    include_str!("../../migrations/005_feed_urls.sql"),
    include_str!("../../migrations/006_reader.sql"),
    include_str!("../../migrations/007_folder_ids.sql"),
    include_str!("../../migrations/008_plugin_kv.sql"),
    include_str!("../../migrations/009_live_updates.sql"),
    include_str!("../../migrations/010_transforms.sql"),
    include_str!("../../migrations/011_search.sql"),
    include_str!("../../migrations/012_tags.sql"),
    include_str!("../../migrations/013_retention.sql"),
    include_str!("../../migrations/014_retention_safety.sql"),
    include_str!("../../migrations/015_icons.sql"),
    include_str!("../../migrations/016_shared_keys.sql"),
    include_str!("../../migrations/017_transform_changes.sql"),
    include_str!("../../migrations/018_article_fields.sql"),
];
const TEMP_PREFIX: &str = ".fft-backup-";
const KEEP_BACKUPS: usize = 3;
pub(crate) const DATABASE: &str = "fft.sqlite3";

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("assigned transforms require a plugin runtime")]
    MissingRuntime,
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
    #[error("library schema {0} needs an upgrade. Run `fft list` to upgrade it")]
    NeedsUpgrade(usize),
    #[error("no library yet. Add a feed with `fft add URL` first")]
    NoLibrary,
    #[error("invalid database schema version {0}")]
    InvalidVersion(i64),
    #[error("SQLite could not enable WAL mode (got {0})")]
    JournalMode(String),
    #[error("migration {version} failed: {source}")]
    Migration {
        version: usize,
        source: rusqlite::Error,
    },
    #[error("migration left a foreign key violation in table {table} referencing {parent}")]
    ForeignKeyViolation { table: String, parent: String },
    #[error("database operation left an open transaction, changes rolled back")]
    UnfinishedTransaction,
    #[error("database worker failed: {0}")]
    Worker(#[from] tokio::task::JoinError),
}

type Result<T> = std::result::Result<T, StorageError>;
type SharedConnection = Arc<Mutex<Connection>>;

/// Open once per process and clone to share the connections across tasks.
#[derive(Clone)]
pub struct Storage {
    pub(crate) data_dir: PathBuf,
    // Drop readers first so the last connection can checkpoint the WAL.
    readers: [SharedConnection; 2],
    writer: SharedConnection,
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
        create_private_dir(dir)?;
        // Serialize even the switch to WAL, which can race before BEGIN IMMEDIATE.
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("fft.lock"))?;
        lock.lock()?;
        let path = dir.join(DATABASE);
        restrict_database(&path)?;
        let mut writer = Connection::open(&path)?;
        writer.set_transaction_behavior(TransactionBehavior::Immediate);
        configure(&writer, false)?;
        // Changing journal mode persists even if we reject the file later.
        let current = schema_version(&writer, migrations.len())?;
        if current == 0 {
            writer.execute_batch("PRAGMA auto_vacuum=INCREMENTAL")?;
        }
        let mode: String = writer.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
        if mode != "wal" {
            return Err(StorageError::JournalMode(mode));
        }
        let reader = || -> Result<Connection> {
            let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            configure(&conn, true)?;
            Ok(conn)
        };
        let first = reader()?;
        if current < migrations.len() {
            migrate(&mut writer, &first, dir, migrations)?;
            writer.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)?;
        }
        // Limit the retained WAL after SQLite can reset it.
        writer.query_row("PRAGMA journal_size_limit=16777216", [], |_| Ok(()))?;
        writer.pragma_update(None, "foreign_keys", true)?;
        Ok(Self {
            data_dir: dir.canonicalize()?,
            writer: Arc::new(Mutex::new(writer)),
            readers: [Arc::new(Mutex::new(first)), Arc::new(Mutex::new(reader()?))],
        })
    }

    /// Only the server attempts a rebuild. CLI opens stay cheap even when
    /// the volume cannot accommodate SQLite's temporary database and WAL.
    pub(crate) async fn prepare_reclamation(&self) -> Result<()> {
        self.write(|db| {
            if db.query_row("PRAGMA auto_vacuum", [], |r| r.get::<_, i32>(0))? != 0 {
                return Ok(());
            }
            let bytes: i64 = db.query_row(
                "SELECT page_count*page_size FROM pragma_page_count, pragma_page_size",
                [], |r| r.get(0),
            )?;
            if let Err(error) = db.execute_batch("PRAGMA auto_vacuum=INCREMENTAL; VACUUM") {
                let mib = (2 * bytes + 1_048_575) / 1_048_576;
                tracing::warn!(%error, "Cannot enable incremental vacuum. Allow about {mib} MiB of free space and restart fft serve. Deleted space can be reused but will not return to disk until the rebuild succeeds.");
            }
            // A failed rebuild may also have grown the WAL.
            match db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get::<_, i32>(0)) {
                Ok(0) => (),
                Ok(_) => tracing::warn!("Database busy, WAL truncation deferred"),
                Err(error) => tracing::warn!(%error, "Could not truncate the WAL after vacuum"),
            }
            Ok(())
        }).await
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

    /// Connection::transaction starts IMMEDIATE so a read followed by a write
    /// in the same transaction cannot race another writer. Commit before returning.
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
    spawn_blocking(move || {
        // Tokio keeps the pool alive after a worker panic. Release any raw SQL
        // transaction before passing the panic on to the task's JoinHandle.
        let result = panic::catch_unwind(AssertUnwindSafe(|| operation(&mut conn))).unwrap_or_else(
            |payload| {
                if !conn.is_autocommit() {
                    let _ = conn.execute_batch("ROLLBACK");
                }
                panic::resume_unwind(payload)
            },
        );
        if !conn.is_autocommit() {
            conn.execute_batch("ROLLBACK")?;
            result?;
            return Err(StorageError::UnfinishedTransaction);
        }
        Ok(result?)
    })
    .await?
}

/// Private feeds have secrets in their addresses, so other users of the machine get no
/// access. Directories that exist keep their permissions, as the user may have set them.
pub(crate) fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Give only the owner access, or fail. SQLite would apply the umask, and gives its
/// other files the mode of the database.
#[cfg(unix)]
fn restrict_database(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let created = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path);
    if let Err(error) = created
        && error.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(error);
    }
    for suffix in ["", "-wal", "-shm"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        let file = Path::new(&file);
        // Another process can remove the last two at any time.
        let result = restrict(file).or_else(|error| match error.kind() {
            io::ErrorKind::NotFound => Ok(()),
            _ => Err(error),
        });
        result.map_err(|error| {
            let hint = "Other users could read your library. Make sure that it's a regular file \
                        that you own";
            let message = format!(
                "cannot restrict access to {}: {error}. {hint}",
                file.display()
            );
            io::Error::new(error.kind(), message)
        })?;
    }
    Ok(())
}

#[cfg(unix)]
fn restrict(file: &Path) -> io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let check = |found: &fs::Metadata| {
        if !found.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        Ok(found.permissions().mode())
    };
    // Closing a database file drops all locks that this process has on it. So only
    // open those that older versions left readable.
    if check(&fs::symlink_metadata(file)?)? & 0o077 == 0 {
        return Ok(());
    }
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(file)?;
    let mode = check(&file.metadata()?)?;
    file.set_permissions(fs::Permissions::from_mode(mode & 0o700))
}

#[cfg(not(unix))]
fn restrict_database(_: &Path) -> io::Result<()> {
    Ok(())
}

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Attempt a truncating checkpoint without waiting for active readers.
pub(crate) fn checkpoint_busy(conn: &Connection) -> rusqlite::Result<bool> {
    conn.busy_timeout(Duration::ZERO)?;
    let busy = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0));
    conn.busy_timeout(BUSY_TIMEOUT)?;
    busy
}

fn configure(conn: &Connection, foreign_keys: bool) -> Result<()> {
    crate::search::register(conn)?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update(None, "foreign_keys", foreign_keys)?;
    Ok(())
}

/// Check the snapshot before read-only clients issue any schema-dependent queries.
pub(crate) fn require_current_schema(conn: &Connection) -> Result<()> {
    let current = schema_version(conn, MIGRATIONS.len())?;
    if current < MIGRATIONS.len() {
        return Err(StorageError::NeedsUpgrade(current));
    }
    Ok(())
}

fn schema_version(conn: &Connection, supported: usize) -> Result<usize> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let current = usize::try_from(version).map_err(|_| StorageError::InvalidVersion(version))?;
    if current > supported {
        return Err(StorageError::TooNew {
            found: version,
            supported,
        });
    }
    Ok(current)
}

fn migrate(
    writer: &mut Connection,
    reader: &Connection,
    dir: &Path,
    migrations: &[&str],
) -> Result<()> {
    // Install the hook before the transaction borrows the writer. Only the
    // runner may end the transaction, even if a migration contains COMMIT.
    let running_sql = Arc::new(AtomicBool::new(false));
    let in_migration = running_sql.clone();
    writer.authorizer(Some(move |ctx: AuthContext<'_>| {
        if matches!(ctx.action, AuthAction::Transaction { .. })
            && in_migration.load(Ordering::Relaxed)
        {
            Authorization::Deny
        } else {
            Authorization::Allow
        }
    }))?;
    let tx = writer.transaction()?;
    // Recheck after acquiring the SQLite writer lock.
    let current = schema_version(&tx, migrations.len())?;
    if current == migrations.len() {
        return Ok(());
    }
    // The writer excludes other commits until migration finishes. Back up
    // through a separate reader because the source cannot be in a write txn.
    let existing = current != 0 || tx.prepare("SELECT 1 FROM sqlite_schema")?.exists([])?;
    let snapshot = existing.then(|| backup(reader, dir)).transpose()?;
    running_sql.store(true, Ordering::Relaxed);
    let result = apply_migrations(&tx, current, migrations);
    running_sql.store(false, Ordering::Relaxed);
    let result = result.and_then(|()| Ok(tx.commit()?));
    if let Some(snapshot) = snapshot {
        if result.is_ok() {
            for path in snapshot.obsolete {
                remove_backup(&path);
            }
        } else {
            remove_backup(&snapshot.path);
        }
    }
    result
}

fn apply_migrations(
    tx: &rusqlite::Transaction<'_>,
    current: usize,
    migrations: &[&str],
) -> Result<()> {
    for (index, sql) in migrations.iter().enumerate().skip(current) {
        tx.execute_batch(sql)
            .map_err(|source| StorageError::Migration {
                version: index + 1,
                source,
            })?;
    }
    // Enforcement is off during table rebuilds to prevent DROP TABLE from
    // cascading deletes. Validate the final schema and data before committing.
    if let Some(row) = tx.prepare("PRAGMA foreign_key_check")?.query([])?.next()? {
        return Err(StorageError::ForeignKeyViolation {
            table: row.get(0)?,
            parent: row.get(2)?,
        });
    }
    tx.pragma_update(None, "user_version", migrations.len() as i64)?;
    Ok(())
}

struct Snapshot {
    path: PathBuf,
    obsolete: Vec<PathBuf>,
}

fn remove_backup(path: &Path) {
    if let Err(error) = fs::remove_file(path) {
        tracing::warn!(path = %path.display(), %error, "could not remove backup");
    }
}

fn backup(reader: &Connection, dir: &Path) -> Result<Snapshot> {
    let dir = dir.join("backups");
    create_private_dir(&dir)?;
    let mut previous = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name();
        // The startup lock excludes other fft backup jobs.
        if name.as_encoded_bytes().starts_with(TEMP_PREFIX.as_bytes()) {
            remove_backup(&entry.path());
            continue;
        }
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
    let temp = tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .tempfile_in(&dir)?;
    standalone_copy(reader, temp.path())?;
    let path = dir.join(format!("fft-{next}.sqlite3"));
    temp.persist_noclobber(&path).map_err(|err| err.error)?;
    let obsolete = previous
        .into_iter()
        .rev()
        .skip(KEEP_BACKUPS - 1)
        .map(|(_, path)| path)
        .collect();
    Ok(Snapshot { path, obsolete })
}

fn standalone_copy(reader: &Connection, path: &Path) -> Result<()> {
    reader.backup(rusqlite::MAIN_DB, path, rusqlite::backup::NO_PROGRESS)?;
    // A copy inherits WAL mode. Make it standalone so read-only inspection
    // doesn't leave -wal and -shm files behind after rotation.
    Connection::open(path)?.pragma_update(None, "journal_mode", "DELETE")?;
    Ok(())
}

#[cfg(test)]
mod tests;
