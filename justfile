# Development tasks for food-for-thought. Run `just` to list them.

# Pass recipe arguments through as "$@" so that quoting survives.
set positional-arguments

# Dev runs keep their config and data in the repository, away from a real installation.
dev_env := "FFT_CONFIG_DIR='" + justfile_directory() / ".dev/config" + "' FFT_DATA_DIR='" + justfile_directory() / ".dev/data" + "'"
# Not the default 8003, so that an installed fft can keep running.
dev_port := "3100"

# List recipes
default:
    @just --list

# Develop with hot reload: starts the backend and Vite, and opens the browser
[no-exit-message]
dev: _frontend-deps
    #!/usr/bin/env bash
    set -euo pipefail
    # Compile first, so that errors show up here and the API is there when the page opens.
    cargo build
    pids=
    trap 'trap - EXIT; kill $pids 2>/dev/null || true; wait' EXIT
    trap 'exit 0' INT TERM HUP
    just dev_port={{dev_port}} dev-backend &
    pids=$!
    cd frontend
    # In the background, as bash handles signals only between foreground commands.
    # <&0 keeps Vite's keyboard shortcuts working.
    FFT_BACKEND_PORT={{dev_port}} npx vite --open <&0 &
    pids="$pids $!"
    wait $!

# Run only the backend, restarting on Rust changes if watchexec is installed
[no-exit-message]
dev-backend:
    #!/usr/bin/env bash
    set -euo pipefail
    export {{dev_env}}
    if command -v watchexec >/dev/null; then
        exec watchexec --restart --stop-timeout 2s \
            --watch src --watch skills/fft --watch migrations --watch Cargo.toml --watch build.rs \
            -- cargo run -- serve --port {{dev_port}}
    fi
    echo 'watchexec not found: restart by hand after Rust changes, or install it (https://watchexec.github.io)' >&2
    exec cargo run -- serve --port {{dev_port}}

# Run only the frontend, for a backend started with `just dev-backend`
dev-frontend: _frontend-deps
    cd frontend && FFT_BACKEND_PORT={{dev_port}} npx vite

# Run fft with the dev config and data, e.g. `just run config`
run *args:
    {{dev_env}} cargo run --quiet -- "$@"

# Build the standalone release binary, target/release/fft
build: build-frontend
    cargo build --locked --release

# Build the frontend that release builds embed
build-frontend: _frontend-deps
    npm --prefix frontend run build

# Run the release build with the dev config and data
serve *args: build
    {{dev_env}} cargo run --locked --release --quiet -- serve "$@"

# Run all tests
test: test-rust test-frontend

# Run the Rust tests, e.g. `just test-rust storage`
test-rust *args:
    cargo test --locked "$@"

# Run the frontend tests, e.g. `just test-frontend App`
test-frontend *args: _frontend-deps
    cd frontend && npx vitest run "$@"

# Run the reader in Chromium (install once with cd frontend && npx playwright install chromium)
test-browser *args: _frontend-deps
    cd frontend && npm run browser -- "$@"

# Take the screenshots for the docs, with the release build and the sample feeds
screenshots: build
    cd frontend && node scripts/screenshots.mjs

# Format the Rust code
fmt:
    cargo fmt --all

# Check formatting, lints and types
lint: _frontend-deps
    cargo fmt --all -- --check
    cargo clippy --locked --all-targets -- -D warnings
    npm --prefix frontend run lint
    npm --prefix frontend run typecheck

# Check the release build, with the frontend embedded
check-release: build-frontend
    cd frontend && npx astryx doctor --built dist
    cargo clippy --locked --release --all-targets -- -D warnings
    cargo test --locked --release --lib

# Check the dependencies for known problems (install once with `cargo install --locked cargo-deny`)
audit:
    cargo deny --locked check advisories sources
    npm --prefix frontend audit

# Everything CI checks
ci: lint test check-release

# Install fft into Cargo's bin directory
install: build-frontend
    cargo install --path . --locked

# Delete the dev config and data
reset:
    rm -rf '{{justfile_directory()}}/.dev'

# Install the locked frontend dependencies if they are missing or out of date
_frontend-deps:
    @[ frontend/node_modules/.package-lock.json -nt frontend/package-lock.json ] || npm --prefix frontend ci

# Regenerate the reader API contract
api-types:
    cargo test --locked --lib generate_api_types -- --ignored
