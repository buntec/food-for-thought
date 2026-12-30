# Storage

How fft stores the library. To save or move yours, see [back up and restore](backup.md).

fft keeps feeds and articles in one SQLite database in its [data directory](configuration.md#config-file-and-directories).

Feed addresses and plugin options can contain secrets, so only your user can read the database and its backups. fft creates
the data directory with mode 700 and these files with mode 600, and restricts database files from older versions when it
opens them. It leaves the mode of an existing directory alone. Copies that you make yourself, and OPML exports, need the same care.

fft doesn't start if it can't restrict the database, or if `fft.sqlite3`, `fft.sqlite3-wal` or `fft.sqlite3-shm` is a link or
another special file. To keep the library elsewhere, link or [configure](configuration.md#config-file-and-directories) the whole
directory. Some file systems, such as Windows drives in WSL, ignore modes. There, protect the directory itself.

## Whole-library backups

[`fft backup DIR`](backup.md) opens the existing database read-only, without migrating. A shared
`fft.lock` excludes plugin installs and removals while fft pins a WAL read snapshot and copies
plugin files and approvals. It releases the file lock before using SQLite's backup API. The
server can continue to read and write. Its WAL may grow until the read transaction ends.

The copy switches to DELETE journal mode to stand alone. fft runs `PRAGMA quick_check` and
exports OPML from the copy. It preserves the Tailscale choice and port but clears process groups
that would be unsafe to act on after restore.

The destination parent is locked across backup jobs. A private, marked staging directory
beside the target holds the new tree until publication. Check overlap using canonical
paths and the device and inode of existing directories, including ancestors. Publish with
a rename for missing or empty destinations and atomic exchange for replacements where
supported. Otherwise rename the previous copy into a separate slot in staging, then
rename the new tree into place. On failure or the next run after interruption, restore
that previous copy if the target is missing before cleaning up staging under the same lock. See [restore](backup.md#restore) for both layouts.

## Backups before upgrades

Before upgrading an existing database, fft takes a consistent SQLite backup
including committed WAL changes. The three latest snapshots are kept under
`backups/fft-<number>.sqlite3` in the data directory. A backup failure prevents
migration. If a migration fails, the whole upgrade rolls back and fft removes
the new snapshot. Older snapshots are pruned only after a successful upgrade.
Cleanup failures log a warning and can leave extra files.

## Working with the database

Commands that can write and the server open `fft_core::storage::Storage::open(&paths.data_dir).await`
once and clone the handle. Use a local disk for the data directory. Opening creates
the directory and `fft.sqlite3` as needed. The `fft.lock` file coordinates startup
across processes and stays in place when the lock is released.

Pass synchronous rusqlite closures to `read` or `write`. Tokio runs them on blocking
threads using two read-only connections and one writer. Each connection enables
foreign keys and waits up to five seconds for busy locks. Inside `write`, use
`conn.transaction()?` for changes that must commit together. It starts with
`BEGIN IMMEDIATE` so a read followed by a write holds the writer lock from
the start. Commit before returning. Storage rolls back unfinished transactions
and reports an error.

## Migrations

To extend the schema, add a numbered SQL file under `migrations/` and append its
`include_str!` to `MIGRATIONS` in `src/storage/mod.rs`. Leave existing migrations
unchanged. The runner owns the transaction and updates `PRAGMA user_version` to
the number of applied files. Keep transaction control out of migration SQL.
The runner disables foreign key enforcement before beginning the transaction
so rebuilding a referenced table cannot trigger cascading deletes. It runs
`PRAGMA foreign_key_check` before commit and rolls back on any violation.
Enforcement is enabled again before the writer is available to callers.
