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

* `local` allows passwordless access on loopback. Never forward a proxy to this port.
* `password` is required outside loopback. Run `fft set-password` to set or rotate the password
  interactively or pipe one line on stdin. The data directory holds only a salted Argon2id hash
  in `password.phc`. Rotation and restarts end all sessions. Sessions expire after 12 hours.
  Each listener limits failed and pending sign-ins to five per socket peer IP and
  fifteen in total in a rolling minute. Successful checks free their slots. Clients
  behind the same proxy or NAT share a peer limit. Repeated failures can keep that
  peer or listener locked out while other listeners remain available.
* `proxy` requires a dedicated loopback socket, an origin and an exact `identity` matching
  the trusted proxy's Tailscale-User-Login header. The proxy must strip client-supplied
  identity headers and supply its own. Any local process with access to this port can assert
  that identity, so use this mode only on a trusted host.

## Remote access

Add a [listener](#listeners) with `password` access and set the password with `fft set-password`.

fft speaks plain HTTP. Use a TLS reverse proxy with an HTTPS origin and restrict the backend
port to that proxy for remote access. Direct HTTP exposes credentials and session cookies
to network observers. HTTPS origins enable the Secure cookie flag.

## Phone

With [remote access](#remote-access) set up, open the reader in your phone's browser. To give it an icon and its own
window, choose Add to Home Screen in Safari's share menu, or Install app in Chrome's menu. Chrome only offers this over
HTTPS.
