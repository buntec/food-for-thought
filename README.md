# food-for-thought

A single-user feed reader. The first milestone provides the `fft` CLI and
the shared `fft_core` library. See the [architecture](docs/architecture.md).

## Development

Install stable Rust with Cargo, rustfmt and Clippy, plus [just](https://just.systems/).
With rustup and Cargo installed, run these commands from the repository root.

```sh
rustup component add rustfmt clippy
cargo install just --locked
export FFT_CONFIG_DIR="$PWD/target/dev/config"
export FFT_DATA_DIR="$PWD/target/dev/data"
cargo run -- --help
cargo run -- config
just ci
```

Keep both overrides set for development. The example uses disposable storage
that `cargo clean` removes. Tests use temporary directories. `just ci` checks
formatting, runs Clippy with warnings as errors and runs the tests.

## Configuration

`fft config` checks the settings and prints the effective paths without creating
files. Copy [config.example.toml](config.example.toml) to `config.toml` in the
config directory to customize the defaults. A missing file uses the defaults.
Unknown keys and invalid values are errors.

| Platform | Config directory | Local data directory |
| --- | --- | --- |
| Linux | `$XDG_CONFIG_HOME/fft` or `~/.config/fft` | `$XDG_DATA_HOME/fft` or `~/.local/share/fft` |
| macOS | `~/Library/Application Support/fft` | `~/Library/Application Support/fft` |
| Windows | `%APPDATA%\fft` | `%LOCALAPPDATA%\fft` |

`--config-dir` and `--data-dir` take precedence over `FFT_CONFIG_DIR` and
`FFT_DATA_DIR`, respectively. Each replaces the full directory in the table.

## Diagnostics

Return typed errors with context and their source in the library. Include the
cause in `Display` and print only `Display` at the CLI to avoid repeating it.
CLI commands
send results to stdout and readable errors to stderr with a failing exit code.
At server startup call `fft_core::init_server_logging` once and use `tracing`
events with named fields. The subscriber writes JSON lines to stderr at the
configured `log_level` (default `info`).

## SQLite storage

Database commands and the server open `fft_core::storage::Storage::open(&paths.data_dir).await`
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

To extend the schema, add a numbered SQL file under `migrations/` and append its
`include_str!` to `MIGRATIONS` in `src/storage/mod.rs`. Leave existing migrations
unchanged. The runner owns the transaction and updates `PRAGMA user_version` to
the number of applied files. Keep transaction control out of migration SQL.
The runner disables foreign key enforcement before beginning the transaction
so rebuilding a referenced table cannot trigger cascading deletes. It runs
`PRAGMA foreign_key_check` before commit and rolls back on any violation.
Enforcement is enabled again before the writer is available to callers.

Before upgrading an existing database, fft takes a consistent SQLite backup
including committed WAL changes. The three latest snapshots are kept under
`backups/fft-<number>.sqlite3` in the data directory. A backup failure prevents
migration. If a migration fails, the whole upgrade rolls back and fft removes
the new snapshot. Older snapshots are pruned only after a successful upgrade.
Cleanup failures log a warning and can leave extra files.
