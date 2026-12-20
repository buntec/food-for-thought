# Troubleshooting

Start with these:

```sh
fft --version
fft config
fft list
```

`fft config` checks config.toml and shows where everything is. `fft list` shows the feeds with their last errors.

Then look at the log:

| fft runs | Log |
| --- | --- |
| In a terminal | In that terminal |
| As a service on Linux | `journalctl --user -u fft` |
| As a service on macOS | `~/Library/Logs/fft.log` |
| In Docker | `docker compose logs fft` |

Set `log_level = "debug"` in [config.toml](configuration.md#settings) for more, and restart fft.

## fft doesn't start

| Message | What to do |
| --- | --- |
| `cannot bind 127.0.0.1:8003` | Something else uses the port, often another fft. Stop it, or [set another `port`](configuration.md#server) in config.toml |
| `password required or invalid` | Run `fft set-password`, with the same `--data-dir` if you use one. In Docker, `docker compose run --rm fft set-password` |
| `invalid configuration` | The message has the line. Compare it with the [settings](configuration.md#settings) |
| `database schema 17 requires a newer fft` | A later version has used this library. Install that one, or [go back](upgrading.md#go-back) |
| `--port cannot override [[listeners]]` | Change the port in `bind` instead |
| `cannot open database` | Check that the data directory is yours, on a local disk, and has free space. `fft.sqlite3` itself must not be a link, but [the directory may be](storage.md) |
| `fft: command not found` | Add its directory to your [`PATH`](installation.md#download) |
| macOS says that it can't check fft | Connect to the internet and start fft again. Releases are notarized, but macOS looks that up online. If you built fft yourself, allow it in System Settings under Privacy & Security |

`fft service install` can succeed although the server then fails, for example because of the port. The log tells.

## The reader doesn't open

- **Connection refused:** fft isn't running, or listens elsewhere. `fft config` shows the port or listeners.
- **`Host, Origin or request context denied` (403):** the address in the browser isn't one that fft expects. With a `password` listener, only the exact `origin` from
  config.toml works. So `http://127.0.0.1:8003` fails if the origin is `http://localhost:8003`, as in Docker.
- **The password isn't accepted:** after five wrong attempts in a minute fft refuses all from that address. Wait a minute. If you forgot it, set a
  new one with `fft set-password`. In Docker that is `docker compose run --rm fft set-password`.
- **Through a proxy, pages load but changes fail or nothing updates by itself:** the proxy must keep the `Host` and `Origin` headers, and not buffer
  responses. See [remote access](remote-access.md#password).
- **On Tailscale:** see [the table there](remote-access.md#tailscale).

## A feed has a problem

The reader marks it in the sidebar and says what is wrong. Other feeds aren't affected, and your articles stay. fft tries again by
itself, less often each time, unless the publisher says that the feed is gone for good. To try now, choose **Retry** there or run `fft refresh` with the feed's ID:

```sh
fft list
fft refresh 3
```

| Message | What to do |
| --- | --- |
| `404` | The feed moved or ended. Open the site and look for the new one, then use **Change address…** in the feed's menu. fft keeps trying |
| `feed gone` | The publisher ended it (status 410), so fft **stopped trying**. Look for a new address as above. If the feed is back, refresh it yourself, with **Retry** or its ID. After a success, fft checks it regularly again |
| `401` or `403` | The site refuses fft. Some sites block all programs. fft doesn't support sites that need a login |
| `rate limited` | Wait. fft keeps to the time that the site asks for |
| `response is not a valid feed` | The address leads to a page. Add the site's address, so that fft can look for the feed |
| `refused to connect to` | The feed leads to your own network. Add the host to [`local_hosts`](configuration.md#feeds-on-your-own-network) if that's right |
| `HTTP request failed` | Check the connection, and the proxy variables. A service doesn't get those of your shell |

If one feed shows too few articles, the publisher usually lists only the newest. fft can't get older ones, but keeps all from now on.

## Articles are missing

Check that **All** is selected rather than **Unread**. Then look for a [retention limit](cli.md#entry-retention) with `fft retention`, and for
[transforms](cli.md#transforms) that drop entries with `fft transforms --all`.

## Report a problem

[Open an issue](https://github.com/buntec/food-for-thought/issues) with the output of `fft --version`, your system, and what you did.
Logs and `fft list` can contain private feed addresses, so check them before you share them. Report security problems
[privately](../SECURITY.md#reporting-a-problem).
