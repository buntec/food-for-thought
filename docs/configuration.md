# Configuration

## Config file and directories

fft works without any configuration. To change something, create `config.toml` in the config directory, for example as a copy of
[config.example.toml](../config.example.toml). `fft config` shows where that is, checks the file and prints what applies.
Unknown keys and invalid values are errors. Restart fft after a change. With the background service, run
`fft service install` again with the same options.

| Platform | Config directory | Local data directory |
| --- | --- | --- |
| Linux | `$XDG_CONFIG_HOME/fft` or `~/.config/fft` | `$XDG_DATA_HOME/fft` or `~/.local/share/fft` |
| macOS | `~/Library/Application Support/fft` | `~/Library/Application Support/fft` |

`--config-dir` and `--data-dir` take precedence over `FFT_CONFIG_DIR` and
`FFT_DATA_DIR`, respectively. Each replaces the full directory in the table.

## Settings

| Setting | Default | Contents |
| --- | --- | --- |
| `port` | `8003` | Port on 127.0.0.1, and [on the tailnet](remote-access.md#the-port). `fft serve --port` overrides it. Not used with `listeners` |
| `log_level` | `"info"` | `off`, `error`, `warn`, `info`, `debug` or `trace` |
| `tailscale.allow` | `[]` | Tailscale logins that may use the reader, besides the owner of this machine. See [Tailscale](remote-access.md#tailscale) |
| `network.local_hosts` | `[]` | Hosts [on your own network](#feeds-on-your-own-network) that anything may lead to |
| `listeners.bind` | | IP address and port to listen on. See [Listeners](#listeners) |
| `listeners.auth` | | `local`, `password` or `proxy` |
| `listeners.origin` | the address in `bind` | Address in the browser, such as `https://reader.example.org` |
| `listeners.identity` | | The login that a `proxy` listener accepts |

In the file, names with a dot are in a section:

```toml
log_level = "warn"

[tailscale]
allow = ["partner@example.com"]
```

The password, retention and the Tailscale switch aren't in this file. fft keeps them in its data directory. Feeds and folders
are in the library too, so change those in the reader or with the [command line](cli.md). How often fft checks a feed is under
**Edit…** in the feed's menu.

| Variable | Contents |
| --- | --- |
| `FFT_CONFIG_DIR`, `FFT_DATA_DIR` | The directories, like the options above |
| `FFT_TAILSCALE` | Path of the `tailscale` command, if fft doesn't find it |
| `HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY` | The proxy for fetching feeds. See [below](#feeds-on-your-own-network) |

## Server

By default `fft serve` binds only to 127.0.0.1. Set `port` in config.toml (default 8003) or override it with
`fft serve --port`. Port 0 lets the OS choose a port. The server logs its address at info level.

If another program uses port 8003, fft doesn't start and says `cannot bind 127.0.0.1:8003`. Choose a free port, such as
`port = 8013`, and open http://localhost:8013 instead. `lsof -nP -iTCP:8003 -sTCP:LISTEN` shows what uses the port, or
`ss -ltnp 'sport = :8003'` on Linux. In Docker, [change the published port](deployment.md#another-port).

On Ctrl-C the server gives active requests up to five seconds to finish. Press Ctrl-C again to stop waiting.
On Unix, SIGTERM works the same way.

## Listeners

For multiple listeners, add one `[[listeners]]` table per socket as shown in
[config.example.toml](../config.example.toml). This replaces the default listener and disables
`--port`. The first one's port is also the one [on the tailnet](remote-access.md#the-port). Use an IP and port for `bind`. The default allowed origin is the bound HTTP address
(also localhost on loopback). Set `origin` to the exact browser origin, including scheme and any
nonstandard port, without a trailing slash, for a hostname, wildcard bind, scoped IPv6 address or reverse proxy.
Preserve the original Host and Origin headers. Requests other than GET and HEAD require Origin.
Links from other sites can open the reader in a top-level tab. Cross-site API requests,
embedded frames and background fetches are denied. Set `log_level = "debug"` to see
the listener address and reason for policy rejections.

* `local` allows passwordless access on loopback. Never forward a proxy to this port. Requests with
  `Forwarded`, `X-Forwarded-*` or `Tailscale-*` headers are refused, but not every proxy adds them.
* `password` is required outside loopback. Run `fft set-password` to set or rotate the password
  interactively or pipe one line on stdin. The data directory holds only a salted Argon2id hash
  in `password.phc`. Rotation and restarts end all sessions. Sessions expire after 12 hours.
  Sign out at the bottom of the sidebar to end the one in this browser sooner.
  Each listener limits failed and pending sign-ins to five per socket peer IP and
  fifteen in total in a rolling minute. Successful checks free their slots. Clients
  behind the same proxy or NAT share a peer limit. Repeated failures can keep that
  peer or listener locked out while other listeners remain available.
* `proxy` is for a trusted proxy that you run yourself. [Tailscale access](remote-access.md#tailscale) doesn't need it.
  It requires a dedicated loopback socket, an origin and an exact `identity` matching
  the trusted proxy's Tailscale-User-Login header. The proxy must strip client-supplied
  identity headers and supply its own. Any local process with access to this port can assert
  that identity, so use this mode only on a trusted host.

`local` and `proxy` listeners refuse requests from Tailscale Funnel.

### Connection limits

These apply to every listener and can't be changed:

| Limit | Value |
| --- | --- |
| Time for complete request headers, and for staying open between requests | 10 seconds |
| Time for the password when signing in | 10 seconds |
| Time without any progress in an upload | 30 seconds |
| Time without any progress in sending a response | 2 minutes |
| Open connections of a listener. More wait until one closes | 128 |
| Open connections from one address, or one /64 network with IPv6. More are closed | 64 |

Uploads and downloads may take as long as they need while data keeps moving, and live updates stay open.

The limit for one address doesn't apply to connections from a loopback address (`127.0.0.0/8` or `::1`), such as those of
`tailscale serve` or a reverse proxy that connects to `127.0.0.1`. One client of such a proxy could use all 128. Any other
address has the limit, also one of this machine, and all clients behind the same proxy or router share it. fft can't tell
the clients of a proxy apart, so set limits for each client in the proxy if people you don't trust can reach it.

Each listener counts its own connections, but all share the open files that the system allows fft, often 256 on macOS.
Raise that limit (`ulimit -n`) if you expect several busy listeners.

fft logs a warning, at most once a minute, when a listener reaches one of the last two limits. If that happens in normal use
with a proxy, check that it closes connections that it no longer needs.

## Feeds on your own network

A site can try to send fft to your router or another service that trusts your network, with a redirect or a link. So fft
refuses to connect to this machine and private networks, except for

* the host of a feed you follow, and the `hosts` a plugin declares, if their name or address shows that they are local: an
  IP address, a name without dots, or one that ends in `.localhost`, `.local`, `.lan`, `.home`, `.home.arpa`,
  `.internal` or `.ts.net`. You can follow `http://nas.local/feed` or `http://192.168.1.20:8080/rss` without any setup.
* the hosts you list in config.toml. Feeds, plugins and redirects may all lead there:

```toml
[network]
local_hosts = ["wiki.example.org", "192.168.1.20"]
```

Use this for a name that looks public but leads to your network, as with a DNS server of your own, or when a feed redirects to
another local host. Name each host without a port. Restart fft after a change. The error for a refused address names the
host to add. Images in articles follow the same rules, as far as their address shows where they lead.

fft uses the system's proxy and the `HTTP_PROXY`, `HTTPS_PROXY` and `NO_PROXY` variables. With a proxy, the proxy looks up names. fft
checks them first, but can't be sure that the proxy gets the same answer.
