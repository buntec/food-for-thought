# Changelog

See the [release and upgrade policy](docs/releases.md).

## Unreleased

- Install with `brew install buntec/tap/fft`, and upgrade with `brew upgrade`. See [upgrading](docs/upgrading.md#homebrew) if you
  installed 0.1.0 from a tap of your own.
- [Mark articles read or unread and star them](docs/cli.md#read-and-star-articles) from the command line
  with `fft read`, `fft unread`, `fft star` and `fft unstar`, by ID or all in a feed, folder or tag.
- [Read an article in the terminal](docs/cli.md#show-an-article) with `fft show`, as text, as the reader's HTML or as JSON.
- [`fft entries`](docs/cli.md#list-articles) takes `--feed`, `--folder`, `--unread` and `--starred`, like `fft search`.
  `fft entries` and `fft search` now fail on an unknown feed, folder or tag instead of showing nothing.

## 0.1.0 (2026-12-20)

The first release.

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
