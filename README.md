# food-for-thought

A single-user feed reader. The first milestone provides the `fft` CLI and
the shared `fft_core` library. See the [architecture](docs/architecture.md).

## Development

Install stable Rust with Cargo, rustfmt and Clippy, [just](https://just.systems/) and Node.js 24 with npm.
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
that `cargo clean` removes. Tests use temporary directories. Plain `cargo build`
and `cargo test` need no frontend setup. `just ci` checks Rust formatting,
runs Clippy and Rust tests, installs locked frontend dependencies, runs ESLint,
TypeScript and Vitest, builds the frontend and checks the release server.

### Local development

With the directory overrides above, run `cargo run -- serve` in one terminal.
In another terminal, run the following from the repository root.

```sh
npm --prefix frontend ci  # skip if just ci already installed dependencies
npm --prefix frontend run dev
```

Open the URL printed by Vite (normally http://127.0.0.1:5173). It reloads
React changes and proxies `/api` to the backend. Try `/api/health` to check
the connection. The debug server serves only the API. Restart it after
Rust changes. Use Ctrl-C to stop each process. The backend gives active requests
up to five seconds to finish. Press Ctrl-C again to stop waiting. On Unix,
SIGTERM works the same way.

The backend binds only to 127.0.0.1. Set `port` in config.toml (default 3000)
or override it with `cargo run -- serve --port 4000`. For that example start
Vite with `FFT_BACKEND_PORT=4000 npm --prefix frontend run dev`.
Port 0 lets the OS choose a port. The server logs its address at info level.

### Standalone release

Build the frontend before compiling the release binary. Repeat the frontend
build whenever its sources change.

```sh
npm --prefix frontend ci
npm --prefix frontend run build
cargo build --locked --release
./target/release/fft serve
```

Open http://127.0.0.1:3000 with the default settings. Cargo checks for the
built page and its referenced assets in `frontend/dist` and embeds the files.
Only the binary is needed at runtime.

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
