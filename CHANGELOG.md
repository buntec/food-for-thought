# Changelog

See the [release and upgrade policy](docs/releases.md). There are no published versions yet.

## Unreleased

- [User guides](docs/getting-started.md) from installation to backups and remote access.
- [Run in Docker or as a per-user launchd or systemd service](docs/deployment.md).
- [Install with Nix](docs/nix.md), and set up fft declaratively with a Home Manager module.
- Read RSS, Atom and JSON feeds in a browser on desktop or phone. Search articles,
  organize subscriptions in folders, tag articles and import or export OPML.
- Subscribe to sites with CSS selectors or Luau plugins. Plugin API 1 supports
  both sources and transforms.
- Run locally, protect a remote listener with a password or connect through Tailscale.
- Keep the library in SQLite (schema 16), with automatic backups before migrations
  and optional retention rules.
- Download a standalone binary for macOS or Linux, on ARM64 or x86-64.
  The macOS binaries are signed and notarized by Apple.
  Each release includes a Homebrew formula for the same binaries.
  `fft --version` prints the package version and source commit.
