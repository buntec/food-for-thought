# food-for-thought

A single-user feed reader. The first milestone provides the `fft` CLI and
the shared `fft_core` library. See the [architecture](docs/architecture.md).

## Development

Install stable Rust with Cargo, rustfmt and Clippy, [just](https://just.systems/) and Node.js 24 with npm.
Optionally install [watchexec](https://watchexec.github.io/), which lets `just dev` restart the backend
when Rust code changes.

```sh
just dev
```

This installs the frontend dependencies if needed, starts the backend and Vite, and opens the browser.
React changes show up without a reload. Rust changes rebuild and restart the backend. Ctrl-C stops both.

| Recipe | What it does |
| --- | --- |
| `just` | List all recipes |
| `just dev` | Develop with hot reload |
| `just dev-backend`, `just dev-frontend` | Run one half of `just dev`, for separate terminals |
| `just run <args>` | Run any `fft` command, such as `just run config` |
| `just test` | Run all tests. `just test-rust` and `just test-frontend` take a filter |
| `just fmt` | Format the Rust code |
| `just lint` | Check formatting, lints and types |
| `just ci` | Run everything CI checks, including the release build. Run it before pushing |
| `just build` | Build the standalone binary |
| `just serve` | Build and run the standalone binary |
| `just install` | Install `fft` into Cargo's bin directory |
| `just reset` | Delete the development config and data |

`dev`, `run` and `serve` keep their config and data in `.dev/`, apart from an installed fft. If you run
`cargo run` yourself, set `FFT_CONFIG_DIR` and `FFT_DATA_DIR` first. Tests use temporary directories.
Plain `cargo build` and `cargo test` need no frontend setup.

### Development server

Vite serves the page, normally at http://127.0.0.1:5173, and proxies `/api` to the backend. Try `/api/health`
to check the connection. The debug backend serves only the API. `just dev` runs it on port 3100, so that an
installed fft can keep port 3000. Use `just dev_port=4000 dev` for another port. Without just, set
`FFT_BACKEND_PORT` to tell Vite where the backend is.

By default the backend binds only to 127.0.0.1. Set `port` in config.toml (default 3000) or override it with
`fft serve --port`. Port 0 lets the OS choose a port. The server logs its address at info level.

### Access

For multiple listeners, add one `[[listeners]]` table per socket as shown in
[config.example.toml](config.example.toml). This replaces the default listener and disables
`--port`. Use an IP and port for `bind`. The default allowed origin is the bound HTTP address
(also localhost on loopback). Set `origin` to the exact browser origin, including scheme and any
nonstandard port, without a trailing slash, for a hostname, wildcard bind, scoped IPv6 address or reverse proxy.
Preserve the original Host and Origin headers. Requests other than GET and HEAD require Origin.
Links from other sites can open the reader in a top-level tab. Cross-site API requests,
embedded frames and background fetches are denied. Set `log_level = "debug"` to see
the listener address and reason for policy rejections.

* `local` allows passwordless access on loopback. Never forward a proxy to this port.
* `password` is required outside loopback. Run `fft set-password` to set or rotate the password
  interactively or pipe one line on stdin. The data directory holds only a salted Argon2id hash
  in `password.phc`. Rotation and restarts end all sessions. Sessions expire after 12 hours.
  Each listener limits failed and pending sign-ins to five per socket peer IP and
  fifteen in total in a rolling minute. Successful checks free their slots. Clients
  behind the same proxy or NAT share a peer limit. Repeated failures can keep that
  peer or listener locked out while other listeners remain available.
* `proxy` requires a dedicated loopback socket, an origin and an exact `identity` matching
  the trusted proxy's Tailscale-User-Login header. The proxy must strip client-supplied
  identity headers and supply its own. Any local process with access to this port can assert
  that identity, so use this mode only on a trusted host.

fft speaks plain HTTP. Use a TLS reverse proxy with an HTTPS origin and restrict the backend
port to that proxy for remote access. Direct HTTP exposes credentials and session cookies
to network observers. HTTPS origins enable the Secure cookie flag.
On Ctrl-C it gives active requests up to five seconds to finish. Press Ctrl-C again to stop waiting.
On Unix, SIGTERM works the same way.

### Standalone release

`just build` builds the frontend and then `target/release/fft`, which embeds it. Only the binary is needed
at runtime. It serves http://127.0.0.1:3000 with the default settings. If you run `cargo build --release`
yourself, build the frontend first with `just build-frontend`. Cargo fails if the built page or its assets
are missing from `frontend/dist`.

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
