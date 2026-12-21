# Changelog

See the [release and upgrade policy](docs/releases.md).

## 0.2.0 (2026-12-21)

The library moves to schema 17. Plugin API 1 is unchanged.

- A [portable agent skill](skills/fft/SKILL.md) helps shell-capable agents follow websites, summarize unread articles and write Luau plugins.
  `fft skill install` [sets it up](docs/cli.md#agent-skill) from the copy built into fft, and `fft skill show` and `fft skill remove` print or remove it.
- The reader has a pizza slice app icon and favicon.
- `fft list` shows gone feeds and pending retry deadlines in UTC. Its JSON output adds
  `site_url`, `last_success_at`, `retry_after_until`, `gone_at` and `problem`.
- The reader API reads and replaces the global and per-feed transform lists and lists installed plugins,
  as `fft transforms` and `fft plugin list` do. Changes send a `transforms` live update.
  The library moves to schema 17, which counts transform changes. `fft plugin list --json` adds each plugin's `config`.
- Install with `brew install buntec/tap/fft`, and upgrade with `brew upgrade`. See [upgrading](docs/upgrading.md#homebrew) if you
  installed 0.1.0 from a tap of your own.
- Name feeds with `fft rename` and choose how often they are refreshed with `fft interval`. `fft add --folder`
  and `fft refresh --folder` work on a folder. See [feed settings](docs/cli.md#feed-settings).
- `fft list --json` has the publisher's `title` next to your `custom_title` and the `fetch_interval_seconds`.
  Before, `title` was your name for the feed if you had given it one.
- `fft url ID URL` corrects a feed's address and keeps its articles, as the reader's
  “Change address” does. See [changing a feed's address](docs/cli.md#change-a-feeds-address).
- `fft source ID` shows a page's CSS selectors or a plugin feed's options and changes them in place, keeping the
  feed's articles and their state, after a successful fetch with the new ones. See
  [changing selectors or options](docs/cli.md#change-selectors-or-options). The reader API does the same with
  `PUT /api/feeds/{id}/config`, subscribes with a source plugin through `POST /api/feeds`, and has each feed's
  `config`, which `fft list --json` now has too.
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
