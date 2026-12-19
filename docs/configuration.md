# Configuration and access

## Config file and directories

`fft config` checks the settings and prints the effective paths without creating
files. Copy [config.example.toml](../config.example.toml) to `config.toml` in the
config directory to customize the defaults. A missing file uses the defaults.
Unknown keys and invalid values are errors.

| Platform | Config directory | Local data directory |
| --- | --- | --- |
| Linux | `$XDG_CONFIG_HOME/fft` or `~/.config/fft` | `$XDG_DATA_HOME/fft` or `~/.local/share/fft` |
| macOS | `~/Library/Application Support/fft` | `~/Library/Application Support/fft` |
| Windows | `%APPDATA%\fft` | `%LOCALAPPDATA%\fft` |

`--config-dir` and `--data-dir` take precedence over `FFT_CONFIG_DIR` and
`FFT_DATA_DIR`, respectively. Each replaces the full directory in the table.

## Server

By default `fft serve` binds only to 127.0.0.1. Set `port` in config.toml (default 3000) or override it with
`fft serve --port`. Port 0 lets the OS choose a port. The server logs its address at info level.

On Ctrl-C the server gives active requests up to five seconds to finish. Press Ctrl-C again to stop waiting.
On Unix, SIGTERM works the same way.

## Listeners

For multiple listeners, add one `[[listeners]]` table per socket as shown in
[config.example.toml](../config.example.toml). This replaces the default listener and disables
`--port`. Use an IP and port for `bind`. The default allowed origin is the bound HTTP address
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
* `proxy` is for a trusted proxy that you run yourself. [Tailscale access](#tailscale) doesn't need it.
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

## Tailscale

For the Docker image use [host Serve and a password](deployment.md#docker-over-tailscale).
For a native background service use [fft service install --tailscale](deployment.md#native-service),
or `programs.fft.service.tailscale` with [Home Manager](nix.md#home-manager).

With [Tailscale](https://tailscale.com/) on this machine and your phone, you can read from anywhere without a
password:

```sh
fft serve --tailscale
```

This prints the address, such as `https://laptop.tail1234.ts.net`, and in a terminal also a QR code of it to scan with
your phone. The phone must be connected to the same tailnet. The code holds only the address and is made by fft itself.

You can also turn this on in the reader, with **Settings** or the phone button next to it, **Open on phone**, which shows
the same code. Settings also show who is allowed, and what to do if something is wrong.

The first visit can take a few seconds while Tailscale gets a certificate. fft runs `tailscale serve` for as long as it
runs itself, and keeps listening only on localhost. The server works as usual on this machine, even if Tailscale isn't ready yet. It then says what to do and
tries again by itself.

Only the Tailscale user who owns this machine can open the reader. To let others in, add their logins as
shown by `tailscale status`, and restart fft:

```toml
[tailscale]
allow = ["partner@example.com"]
```

Everyone you allow shares the same library, including what is read and starred, and can change it.
Tagged devices have no user, so they can't open the reader. If this machine itself is tagged it has no owner,
and only the logins in `allow` can. Public traffic from Tailscale Funnel is always refused.

fft leaves your other `tailscale serve` setups alone. It uses port 443, or the first free one from 8443 to 8452, and
keeps using the same port later so that bookmarks stay valid. When it stops, only its own setup goes away, also
after a crash.

| Problem | What to do |
| --- | --- |
| Tailscale is missing or too old | [Install](https://tailscale.com/download) version 1.52 or later. Set `FFT_TAILSCALE` to the path of the `tailscale` command if fft doesn't find it |
| Tailscale is stopped or signed out | Use the Tailscale app, or run `tailscale up` |
| HTTPS isn't enabled for the tailnet | Open the link that fft shows, as an admin of the tailnet. Machine names then appear in public certificate logs |
| fft isn't allowed to change the setup, on Linux | Run `sudo tailscale set --operator=USER` once, with the user that runs fft |
| fft shows an address, but a device can't open it | Check that the device is connected to the same tailnet, that the tailnet's access rules let it reach this port, and that this machine doesn't block incoming connections ("shields up") |

Any program on this machine could pretend to be a Tailscale user, as with the passwordless local address. Use it only on
a machine whose users you trust.

The reader and the [API](api.md#tailscale) can turn this on and off while fft runs. fft remembers that choice in `tailscale.json` in the data
directory. `--tailscale` turns it on regardless. If several servers use the same data directory, each has
its own address, and turning it off applies to the others when they restart.

## Remote access

[Tailscale](#tailscale) is the easiest way. Without it, add a [listener](#listeners) with `password` access and set the password with `fft set-password`.

fft speaks plain HTTP. Use a TLS reverse proxy with an HTTPS origin and restrict the backend
port to that proxy for remote access. Direct HTTP exposes credentials and session cookies
to network observers. HTTPS origins enable the Secure cookie flag.

## Phone

With [Tailscale](#tailscale) set up, choose **Open on phone** in the sidebar and scan the code. With other
[remote access](#remote-access), open the address in your phone's browser. To give it an icon and its own
window, choose Add to Home Screen in Safari's share menu, or Install app in Chrome's menu. Chrome only offers this over
HTTPS.
