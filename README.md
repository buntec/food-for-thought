# Food for Thought

[![CI](https://github.com/buntec/food-for-thought/actions/workflows/ci.yml/badge.svg?branch=main&event=push)](https://github.com/buntec/food-for-thought/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

fft is a modern, self-hosted and extensible feed reader. It ships as a single self-contained binary with an embedded web UI.

![The reader with folders and feeds on the left, a list of articles, and an open article about a lighthouse](docs/images/reader.png)

<p align="center">
  <img src="docs/images/phone-list.png" width="270" alt="The list of unread articles on a phone">
  &nbsp;&nbsp;
  <img src="docs/images/phone-article.png" width="270" alt="An article on a phone">
</p>

- **Reads everything:** RSS, Atom and JSON Feed. For sites without a feed, use [CSS selectors or a small Luau plugin](docs/plugins.md).
- **On every screen:** made for desktop and phone, with keyboard shortcuts, dark mode and live updates.
- **At home or away:** open it on your phone [over Tailscale](docs/remote-access.md#tailscale) by scanning a code, or behind a password.
- **Yours to organize:** folders, tags, stars, full-text search, and [transforms](docs/cli.md#transforms) that edit, tag or drop articles.
- **Easy to leave:** OPML import and export, a [command line](docs/cli.md) with JSON output, and an [HTTP API](docs/api.md).

> [!NOTE]
> Food for Thought is in early development. Anything may still change, so read the [changelog](CHANGELOG.md) before you upgrade.

## Quick start

[Download fft](docs/installation.md#download) for macOS or Linux, or install it with [Homebrew](docs/installation.md#homebrew),
[Docker](docs/deployment.md#docker-compose), [Nix](docs/nix.md) or [from source](docs/installation.md#from-source). Then start it and open <http://localhost:8003>:

```sh
fft serve
```

Choose **Add feed** for a site you like, or **Import feeds** with an OPML file from another reader. No feeds at hand? Try the
[sample feeds](examples/README.md#sample-feeds).

To keep fft running in the background from login, stop `fft serve` with Ctrl-C first, then run `fft service install`.
[First steps](docs/getting-started.md) continues from here, also for the command line.

## Documentation

| Using fft | |
| --- | --- |
| [Installation](docs/installation.md) | Download, Homebrew, [Docker](docs/deployment.md#docker-compose), [Nix](docs/nix.md) or from source |
| [First steps](docs/getting-started.md) | Import your feeds and start reading |
| [Read on other devices](docs/remote-access.md) | With Tailscale, or a password and HTTPS |
| [Run in the background](docs/deployment.md) | As a service or in Docker |
| [Configuration](docs/configuration.md) | Settings, directories and listeners |
| [Command line](docs/cli.md) | Every command, with JSON output and exit codes |
| [Agent skill](docs/cli.md#agent-skill) | Follow websites, summarize unread articles and write plugins with a shell-capable agent |
| [Back up and restore](docs/backup.md), [upgrading](docs/upgrading.md) | Keep your library safe. What's new is in the [changelog](CHANGELOG.md) |
| [Troubleshooting](docs/troubleshooting.md) | Messages and what to do about them |
| [Security](SECURITY.md) | What fft protects against, known risks, and how to report a problem |

| Extending fft | |
| --- | --- |
| [Rank Hacker News stories](docs/hackernews.md) | Install a plugin in the reader, show counts and filter discussions |
| [Sites without feeds](docs/plugins.md) | Tutorial: from CSS selectors to your own plugin |
| [Plugin API](docs/plugin-api.md), [examples](examples/README.md) | Reference, and plugins to start from |
| [Reader API](docs/api.md) | The HTTP API and live updates |
| [Development](docs/development.md) | Setup, recipes and conventions. See also [architecture](docs/architecture.md), [ingestion](docs/ingestion.md), [storage](docs/storage.md), [search](docs/search.md) and [releases](docs/releases.md) |

## License

[MIT](LICENSE)
