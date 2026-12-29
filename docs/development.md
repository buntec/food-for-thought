# Development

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
| `just test-browser` | Test the reader in Chromium at desktop, phone and tablet sizes. Also takes a filter |
| `just fmt` | Format the Rust code |
| `just api-types` | Regenerate the frontend's API types after changing the Rust ones |
| `just lint` | Check formatting, lints and types |
| `just audit` | Check dependencies for known problems, as CI does on every change and weekly. Needs [cargo-deny](https://embarkstudios.github.io/cargo-deny/) |
| `just ci` | Run what CI checks, including the release build but not `just test-browser`. Run both before pushing |
| `just build` | Build the standalone binary |
| `just serve` | Build and run the standalone binary |
| `just install` | Install `fft` into Cargo's bin directory |
| `just reset` | Delete the development config and data |

`dev`, `run` and `serve` keep their config and data in `.dev/`, apart from an installed fft. If you run
`cargo run` yourself, set `FFT_CONFIG_DIR` and `FFT_DATA_DIR` first. Tests use temporary directories.
Plain `cargo build` and `cargo test` need no frontend setup.

## Development server

Vite serves the page, normally at http://127.0.0.1:5173, and proxies `/api` to the backend. Try `/api/health`
to check the connection. The debug backend serves only the API. `just dev` runs it on port 3100, so that an
installed fft can keep port 8003. Use `just dev_port=4000 dev` for another port. Without just, set
`FFT_BACKEND_PORT` to tell Vite where the backend is.

## Frontend

Install Chromium once for `just test-browser`, with `npx playwright install chromium` in `frontend/`. There,
`npm run browser -- --project=phone` runs the tests for one size. `playwright.config.ts` lists which tests run at which
size. Most tests answer API requests themselves. `just test-browser hackernews.browser.ts` builds the
debug backend with Cargo and runs the [Hacker News walkthrough](hackernews.md) against a temporary
library and a local RSS server. CI runs this test in a separate job with stable Rust and a Cargo
cache. The three shards for tests with mocked APIs skip it and need no Rust setup.

Some files in the repository are generated. Run these in `frontend/` after changing their source:

| Command | Source | Result |
| --- | --- | --- |
| `npm run theme` | `src/themes/reader/readerTheme.ts` | The theme's styles beside it. `just lint` checks that they are current |
| `just screenshots` | `examples/feeds` and the reader | The screenshots in `docs/images`. Needs port 8000 free |
| `npm run icons` | `scripts/icons.mjs`, which draws the logo | `public/icon.svg`, `favicon.svg`, `favicon.ico` and the PNG icons for home screens |

## Standalone release

`just build` builds the frontend and then `target/release/fft`, which embeds it. Only the binary is needed
at runtime. It serves http://127.0.0.1:8003 with the default settings. If you run `cargo build --release`
yourself, build the frontend first with `just build-frontend`. Cargo fails if the built page or its assets
are missing from `frontend/dist`.

## Plugin API

After changing what plugins can use, or a limit, update `src/plugin/fft.d.luau` and
[plugin-api.md](plugin-api.md). The tests in `src/plugins/reference.rs` fail until both match the code.
Keep the [versioning promise](plugin-api.md#versioning). The [examples](../examples/README.md) run against
saved responses, and the last listing in the [tutorial](plugins.md) is `examples/plugins/notices.lua`.

## User docs

The tests in `src/docs.rs` compare the docs with the code. They fail if a command, option or `config.toml` example doesn't work,
if [cli.md](cli.md) misses a command or option, if the table in [configuration.md](configuration.md#settings) differs from the
settings, or if a link between the docs leads nowhere. Comments in `sh` blocks fail too, as zsh on macOS passes them on as
arguments when somebody pastes them. Follow the guides yourself after changing installation, backups or upgrades.

## Errors and logging

Return typed errors with context and their source in the library. Include the
cause in `Display` and print only `Display` at the CLI to avoid repeating it.
CLI commands send results to stdout and readable errors to stderr with a failing exit code.
At server startup call `fft_core::init_server_logging` once and use `tracing`
events with named fields. The subscriber writes JSON lines to stderr at the
configured `log_level` (default `info`). Logs of libraries stay at `info` or less, as more
would include addresses, headers and pages. Never log a feed's address, a plugin's options or
the text of a plugin's error, which can hold secrets. Log the feed's ID, and the plugin's name and line.

## Security

[SECURITY.md](../SECURITY.md) lists what fft protects against and the risks it accepts. Update it with any change to them.
Explain ignored advisories in `deny.toml`. Cover new routes in `tests/access.rs`, which reads their paths from the source.

## Nix

`flake.nix` and `nix/` have the [package and Home Manager module](nix.md). Hashes come from `Cargo.lock` and
`package-lock.json`, so nothing needs a change when you update dependencies. New directories that the build needs must be
added to the `fileset` in `nix/package.nix`.

| Command | What it does |
| --- | --- |
| `nix flake check -L` | Builds the package and example setups, also some that must fail. On Linux with KVM it also runs the service in a NixOS VM |
| `bash scripts/test-home-manager.sh` | Tests the service with launchd on a Mac, in a throwaway home directory |
| `nix fmt` | Formats the Nix files |
| `nix flake update` | Updates Nixpkgs and Home Manager |

These run in the **Nix** workflow weekly, for release tags, and for changes to the Nix files, dependencies, `build.rs` or
`src/service.rs`. Start it by hand for other changes that may matter. If you change the service in `src/service.rs`, change
`nix/home-manager.nix` too.

## More

- [Architecture](architecture.md) and the decisions behind it
- [Feed ingestion](ingestion.md), [storage and migrations](storage.md) and the [reader API](api.md)
- [Frontend rules](../frontend/AGENTS.md)
