# Changelog

See the [release and upgrade policy](docs/releases.md).

## 0.5.0 (2026-12-31)

The library stays at schema 18. Plugin API 1 is unchanged.

- [Back up the whole library](docs/backup.md) with `fft backup DIR` while the reader runs. The guide shows how to
  keep encrypted snapshots with restic and restore them on macOS and Linux.
- Field headings stay in line with their values when sorted, and show that they can sort.
- The message about a change that couldn't be saved looks like the other ones.
- Messages at the top of the screen are no longer indented twice on phones held sideways.

## 0.4.0 (2026-12-30)

The library stays at schema 18. Plugin API 1 gains an optional `description`, and existing plugins keep working.

- [Install plugins in the reader](docs/getting-started.md#install-a-plugin) from a file or a web address. Before anything is saved, fft
  shows the source code, the hosts the plugin may contact, where it's in use and which stored values an update would delete.
- [Turn plugins on or off for a feed](docs/plugins.md#turn-plugins-on-or-off-for-a-feed) in its **Plugins…** dialog, set their options
  and change their order. If the list changed in the meantime, fft shows both versions instead of overwriting one.
- [Fill in values for existing articles](docs/getting-started.md#fill-in-values-for-existing-articles) from the reader, after a preview.
- **Settings** → **Manage plugins…** [checks for updates, shows problems and removes unused plugins](docs/plugins.md#manage-installed-plugins).
  It also sets the plugins that [run on every feed](docs/plugins.md#run-plugins-on-every-feed).
- `fft plugin install`, `fft plugin update` and `fft plugin remove` [do the same from the command line](docs/cli.md#install-update-or-remove-a-plugin).
- Plugins installed this way can only contact the hosts you approved. Plugins you copied into the `plugins` folder yourself
  keep access to the hosts they declare until you install them through fft.
- [Rank Hacker News stories](docs/hackernews.md) by points and comments using only the reader.
- The example plugins moved to [examples/plugins](examples/plugins/).
- The reader API [installs and removes plugins, fills in article fields](docs/api.md) and rejects outdated changes to plugin lists
  that send the new `X-Transform-Revision` header.

## 0.3.0 (2026-12-28)

The library moves to schema 18. Plugin API 1 gains article fields, and existing plugins keep working.

- Plugins can add [typed article fields](docs/plugin-api.md#articlefield), such as a score or a comment count, to any feed.
  fft stores numbers, text, booleans and timestamps with the articles. `fft plugin list --json` and `fft plugin test --json` show them.
- Choose **Columns** in the reader to show a feed's fields beside its articles, or below the titles in narrow lists.
- [Sort and filter a feed](docs/getting-started.md#sort-and-filter-a-feed) by its fields. **Mark all read** applies the active
  filters, and the order stays put during live updates until you ask for new results.
- A [Hacker News transform](examples/README.md#hacker-news) adds points and comments to the front page feed.
  [Try it](docs/hackernews.md) offline with sample stories.
- `fft extract-fields` [previews or saves fields](docs/cli.md#extract-fields-from-stored-articles) from the articles you already have.
- The reader API has each feed's field definitions and values, and [sorts, filters and marks articles read](docs/api.md#article-fields) by them.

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
