# Food for Thought 🍕

[![CI](https://github.com/buntec/food-for-thought/actions/workflows/ci.yml/badge.svg?branch=main&event=push)](https://github.com/buntec/food-for-thought/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A modern and extensible self-hosted feed reader.

> [!NOTE]
> Food for Thought is in early development. There are no releases yet, and anything may still change.

## What works today

- A reader in the browser, for desktop and phone, with keyboard shortcuts and live updates
- RSS, Atom and JSON Feed, found from a site's address
- [CSS selectors or Luau plugins](docs/plugins.md) for sites without feeds
- [Luau transforms](docs/plugin-api.md#transform) to edit, tag or drop entries from any feed
- Folders, with OPML import and export
- Scheduled refreshes that back off when a site has problems
- An HTTP API, and password sign-in for remote access
- [Access from your phone](docs/configuration.md#tailscale) and other devices over Tailscale, without a password

Planned next is full-text search.

## Install

Build it from source with stable Rust, Node.js 24 and [just](https://just.systems/):

```sh
git clone https://github.com/buntec/food-for-thought.git
cd food-for-thought
just install
```

This builds the frontend and installs `fft` into Cargo's bin directory. The binary needs nothing else to run.

With [Nix](docs/nix.md), `nix run github:buntec/food-for-thought -- serve` does it all. There is also a Home Manager module.

## Quick start

```sh
fft add https://example.org/      # follow a site or feed
fft import subscriptions.opml     # or bring your feeds from another reader
fft list                          # your feeds
fft entries                       # the latest articles
fft serve                         # refresh feeds on schedule and serve http://127.0.0.1:3000
fft serve --tailscale             # the same, and also for your devices on Tailscale
```

The server only accepts connections from your own computer unless you
[set up remote access](docs/configuration.md#remote-access).

## Documentation

| Guide | Contents |
| --- | --- |
| [Command line](docs/cli.md) | Every command, with JSON output and exit codes |
| [Sites without feeds](docs/plugins.md) | Tutorial: from CSS selectors to your own plugin, and editor setup |
| [Plugin API](docs/plugin-api.md) | Reference with limits, sandbox and versioning |
| [Example plugins](examples/README.md) | Scrapers, a JSON API and transforms |
| [Configuration and access](docs/configuration.md) | Settings, directories, listeners and passwords |
| [Nix](docs/nix.md) | The flake, and a declarative setup with Home Manager |
| [Storage](docs/storage.md) | The database, automatic backups and migrations |
| [Reader API](docs/api.md) | The HTTP API and live updates |
| [Architecture](docs/architecture.md) | How fft is built, and why |
| [Feed ingestion](docs/ingestion.md) | Fetching, scheduling and recognizing articles |
| [Releases](docs/releases.md) | Supported systems, upgrades and [changelog](CHANGELOG.md) |
| [Development](docs/development.md) | Setup, recipes and conventions |
| [Security](SECURITY.md) | Reporting a problem, what fft protects against and known risks |

## Development

`just dev` starts fft with hot reload and opens the browser. `just` lists the other recipes. `just ci`
and `just test-browser` run everything CI checks. See [Development](docs/development.md).

## License

[MIT](LICENSE)
