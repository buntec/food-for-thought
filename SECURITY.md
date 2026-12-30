# Security

## Reporting a problem

Please don't open a public issue. Use [**Report a vulnerability**](https://github.com/buntec/food-for-thought/security/advisories/new)
on GitHub, with the version from `fft --version` and steps to reproduce it. Fixes come with a new
release, so use the latest one.

## What fft protects against

fft is for a single user. It assumes that the machine it runs on and its users are trusted, and that feeds, web pages and
everyone else on the network are not.

| Threat | Protection |
| --- | --- |
| Scripts and misleading markup in articles | The server rebuilds article HTML from a list of allowed elements and attributes, without scripts, styles, forms or embeds. A content security policy blocks scripts from anywhere but fft. Titles are plain text |
| Feeds, pages and OPML files made to exhaust memory or time | Limits on size, nesting, nodes and entries, with deadlines. External and nested XML entities are never expanded. See [limits](docs/ingestion.md#limits-on-hostile-feeds-task-222) |
| Sites that send fft to your router or other local services | fft [refuses private addresses](docs/configuration.md#feeds-on-your-own-network) at every redirect, checked when connecting. Only a feed's own host, a plugin's declared hosts and those you list may be local |
| Other websites using your open reader | Every request needs the right Host, and an Origin unless it only reads. Requests from other sites are refused, which also covers DNS rebinding. Session cookies are `HttpOnly` and `SameSite=Strict` |
| Others on your network | fft listens on localhost. Any other address requires a password, stored as a salted Argon2id hash, with limited attempts. Slow and idle connections are closed, and their [number is limited](docs/configuration.md#connection-limits) |
| Others on your tailnet with native Tailscale access | Only the machine's owner and logins you allow. Tailscale sets the identity, on a local port of its own. Traffic from Tailscale Funnel is refused |
| [Docker over Tailscale](docs/deployment.md#docker-over-tailscale) | Host Serve forwards to a password listener. Anyone who can reach it can attempt sign-in. Restrict reachability on your tailnet and never use Funnel |
| Plugins | Each run is a separate process with limited memory and time, without access to files, programs or the network. fft makes its requests, only to the hosts it declares |
| Other users reading your library | Database, backups and plugin recordings are readable only by you. fft's own log messages leave out feed addresses, cookies, passwords and the text of plugin errors |
| Known problems in dependencies | Checked on every change and weekly |

`tests/access.rs`, `tests/feed_source.rs` and `tests/memory.rs` test many of these.

## Accepted risks

**On your machine**

- Any program on this machine can use the passwordless local address, or pretend to be a Tailscale user or your proxy. Don't
  use these on a machine shared with people you don't trust. A `password` listener on its own doesn't help there unless
  you also [replace the local one](docs/configuration.md#listeners).
- Backups and the database aren't encrypted. They and OPML exports contain private feed addresses and plugin options, such as tokens.
  [Full snapshots](docs/backup.md) also contain the password hash and copies of linked settings and plugins.
  Keep them in a private directory, encrypt off-machine copies and restore only trusted snapshots.
  Keep plugins with their matching install records to preserve approved hosts. Running Tailscale sessions are excluded.
  Recordings from `fft plugin test --save` contain the pages and addresses that the plugin requested.
- OPML files are trusted like addresses you type. They can contain feeds on your own network.

**On the network**

- fft speaks plain HTTP. With `password` on an address other than localhost, use a reverse proxy with HTTPS, or others on the network can read
  the password.
- Browsers send cookies to every port of a host. Another web server on the same host name could receive the session cookie.
- Somebody who keeps trying wrong passwords can lock out sign-in for that listener. Other listeners and open sessions keep working.
- Somebody with several network addresses can still use up a listener's connections and keep others out of it. Behind a proxy that
  connects from a loopback address, one client is enough, unless the proxy limits it. Each listener counts its own connections, but all
  share the open files that the system allows fft, so several full listeners can also affect the rest of fft.
- The app's own files load without a password. They contain no data.

**From feeds**

- Images load from the publisher's server, which sees your IP address and when you read an article.
- fft removes images whose address is visibly local. It can't see where a name or redirect leads for your browser.
- Links can lead anywhere, also to your own network, if you click them.
- With an HTTP proxy, the proxy looks up names, so fft's check for private addresses could see another answer.
- Public IPv6 addresses of your own devices look like any other site. 198.18.0.0/15 counts as public, as some VPN apps use it
  for every site.
- A very large feed can keep fft from saving anything else for some seconds.

**From plugins**

- A plugin can send what it sees to the hosts it declares. A transform sees every entry it runs on, and any plugin its own options.
- What a plugin writes with `ctx.log` goes to the server log as it is, even if it contains a secret.
- The sandbox relies on Luau and process limits, without further isolation by the operating system. Install only plugins you trust.
