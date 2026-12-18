# food-for-thought

A single-user feed reader. The first milestone provides the `fft` CLI and
the shared `fft_core` library. See the [architecture](docs/architecture.md).

## Reading feeds

Run these commands with or without `fft serve`. They use the same local database.
While running, `fft serve` automatically refreshes due feeds and streams
[live updates](docs/api.md#live-updates) for changes made through the API or CLI.

```sh
fft add https://example.org/
fft add https://example.org/ --select https://example.org/atom.xml
fft import subscriptions.opml
fft list
fft entries --limit 10
fft refresh 1 3
fft refresh --json
fft remove 1
```

`add` accepts RSS, Atom, JSON Feed or a site URL. URLs without a scheme use
HTTPS. Use an explicit `http://` for plain HTTP. Embedded credentials are unsupported.
Discovery checks page links, then common paths under the page directory, then
the site root. Identical feeds at guessed paths count as one choice.
Discovery keeps existing subscriptions in the choices without fetching
their current or former URLs again. Other feeds at the same site remain
selectable.

If several candidates remain, choose one at the prompt or pass `--select` with
its URL or one-based number. A temporarily unavailable advertised feed stays
in the choices with its error so another feed is never selected by accident.
The first articles are available immediately. The next scheduled fetch is
due one hour later. Adding the same subscription again leaves it unchanged.
Both outcomes show the stored URL and title.

Use `fft add https://example.org/ --plugin news --config '{"topic":"arts"}'`
to subscribe through `plugins/news.lua` in the config directory. This skips discovery.
Omit `--config` for a plugin with no required options. See the
[plugin source contract](docs/ingestion.md#plugin-sources-task-209).
`fft list` shows the source as `plugin:news`. Install only plugins you trust.

`fft import subscriptions.opml` reads OPML locally. A byte order mark takes
precedence over the XML encoding declaration. UTF-8 is the default. Import
also handles UTF-16 and declared legacy encodings such as ISO-8859-1.
Attribute names are case-insensitive. The first repeated attribute wins.
Bare ampersands and unknown entities stay literal.

Use absolute HTTP(S) `xmlUrl` values without credentials. Legacy
`feed://` links use HTTP. For `feed:http://` and `feed:https://`, import
drops the `feed:` prefix. Import makes no network requests. It queues the
first new feed immediately and each subsequent one a second later. Use
`fft refresh` to fetch immediately without a running scheduler.

Folders have one level. Nested folders become a single name such as
`News / Local`. An outline with children and a missing or blank URL is a
folder even if marked as RSS. Blank folder names are ignored. Only folders
receiving new feeds are created. The first occurrence of a URL wins,
ignoring fragments. Existing subscriptions keep their folder, title and
schedule. A feed's initial title comes from `title`, then `text`, and may
be absent until refresh.

After a permanent redirect, both `add` and `import` recognize the former URL
until you unsubscribe. URLs discarded by older versions cannot be recovered.
HTTP and HTTPS URLs remain distinct unless a permanent move connects them.

The report lists added and skipped URLs. Each invalid feed has a line number,
a one-based outline number (including folders), a title when available and
a reason. With `--json`, the object contains `added` and `skipped` URL arrays
and an `invalid` array of objects with `line`, `outline`, nullable `title` and
`reason`. Invalid feeds do not prevent a successful import. An unreadable
file or broken XML structure fails the command without importing subscriptions.

Use the IDs from `list` to refresh specific feeds or omit IDs for all feeds.
Both modes bypass the normal schedule and local error backoff. They respect
the publisher's Retry-After deadline and skip feeds already being fetched.
HTTP 410 marks a feed gone. Name its ID to try again and restore scheduling
on success. Refresh runs up to eight jobs at once and reports each distinct
ID in order, even when another feed fails.

Each JSON row has `id`, `added` (new article count or null) and `error`
(message or null). Skipped rows also have `skipped`, with these possible values.

- `busy` (another fetch holds the lock), `retry_at` (publisher deadline),
  `disabled` and `gone` are normal skips when refreshing all feeds. So are
  `missing` (removed before fetching) and `changed` (changed or removed
  during the fetch). Both `added` and `error` are null for normal skips.
- `unsupported` (source unavailable) and `cancelled` (scheduler shutdown)
  count as failures. So does any skip for an explicitly named ID.
  Failures include an `error` message and cause exit 3.

For `retry_at`, text output and error messages show the deadline in UTC.
The JSON row also includes `retry_at` in Unix seconds.

`entries` shows the latest 20 by default, ordered by publication time with
update and fetch time as fallbacks. Text output shows UTC dates, feed names
(or URLs), read status and stars. JSON includes `feed_title`, `feed_url` and
`date` in Unix seconds. Removing a feed
deletes all its articles, including starred ones. Use `--yes` to confirm in scripts.

With `--json`, commands skip prompts. Results go to stdout and errors to stderr.
`list`, `entries` and `refresh` return arrays. `add` returns an object with `id`,
`created`, `url` and the nullable `title`. `remove` returns the deleted ID in `removed`.

| Exit | Meaning |
| --- | --- |
| 0 | Success, including an existing subscription |
| 1 | Operational failure or unconfirmed deletion |
| 2 | Invalid arguments or selection needed. For ambiguous feeds, stderr includes `choices` |
| 3 | Some or all refreshes failed. stdout still includes each ID with its new article count, skip reason or error |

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
