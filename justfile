ci:
    cargo fmt --all -- --check
    cargo clippy --locked --all-targets -- -D warnings
    cargo test --locked
    npm --prefix frontend ci
    npm --prefix frontend run lint
    npm --prefix frontend run typecheck
    npm --prefix frontend test
    npm --prefix frontend run build
    cargo clippy --locked --release --all-targets -- -D warnings
    cargo test --locked --release --lib
