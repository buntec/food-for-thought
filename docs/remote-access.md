# Read on other devices

Without any setup, only the computer that runs fft can open the reader. There are two ways to change that:

| | [Tailscale](#tailscale) | [Password](#password) |
| --- | --- | --- |
| Good for | Your own phone, tablet and laptop | Any browser, or a machine without Tailscale |
| You need | Tailscale on each device | A domain name and a reverse proxy with HTTPS |
| Signing in | Not needed | Every 12 hours |
| Reachable from | Your tailnet only | Wherever the proxy is |

In [Docker](deployment.md#docker-over-tailscale), Tailscale runs outside the container, and fft's password is needed too.

## Tailscale

With [Tailscale](https://tailscale.com/) on this machine and your phone, you can read from anywhere without a
password:

```sh
fft serve --tailscale
```

This prints the address, such as `https://laptop.tail1234.ts.net:8003`, and in a terminal also a QR code of it to scan with
your phone. The phone must be connected to the same tailnet. The code holds only the address and is made by fft itself.

In the background, use `fft service install --tailscale`, or `programs.fft.service.tailscale` with [Home Manager](nix.md#home-manager).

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

fft leaves your other `tailscale serve` setups alone. When it stops, only its own setup goes away, also after a crash.
The address keeps [its port](#the-port).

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

### The port

The address has the same port as the one on this machine: `port` in `config.toml`, or `--port`, and 8003 by default. With
[`listeners`](configuration.md#listeners) it is the port of the first one. Port 0 counts as 8003. If that port is taken on
the tailnet, fft uses the first free one from 8443 to 8452. That is always so if the listener with this port is bound to
`0.0.0.0` or to this machine's Tailscale address.

fft then keeps using the same port so that bookmarks stay valid, also if you change `port` or the first choice becomes
free. To move to another port, [stop fft](deployment.md#stop-and-start), delete `tailscale.json` in the data directory,
which `fft config` shows, and start fft again. If you turned Tailscale on in the reader, turn it on again there. Bookmarks
and home screen icons on other devices then need the new address.

## Password

fft speaks plain HTTP, so anyone on the way could read the password and your session. Put a reverse proxy with HTTPS in front of
it. This example uses [Caddy](https://caddyserver.com/), which gets a certificate by itself, on the same machine as fft. `reader.example.org` stands for your own
name, which must lead to this machine.

1. Choose a password. fft stores only a hash of it, in its data directory:

   ```sh
   fft set-password
   ```

2. Add two listeners to `config.toml`, whose location `fft config` shows. The first keeps http://localhost:8003 without a
   password on this machine. The second is for the proxy:

   ```toml
   [[listeners]]
   bind = "127.0.0.1:8003"
   auth = "local"

   [[listeners]]
   bind = "127.0.0.1:3001"
   auth = "password"
   origin = "https://reader.example.org"
   ```

   `origin` is exactly what the browser shows, without a slash at the end.
3. Restart fft. With the background service, run `fft service install` again with the same options.
4. Point the proxy to the second listener, **never to the first**, which has no password. In Caddy's `Caddyfile`:

   ```text
   reader.example.org {
       reverse_proxy 127.0.0.1:3001 {
           transport http {
               keepalive 5s
           }
       }
   }
   ```

5. Open https://reader.example.org and sign in.

Any other proxy must pass on the `Host` and `Origin` headers unchanged, and not buffer `/api/events`, which carries live updates. fft closes
connections that are idle for 10 seconds, so the proxy should keep its own for less, or retry. If people you don't trust can reach the proxy, limit
[connections](configuration.md#connection-limits) and requests for each client there.

Run `fft set-password` again to change the password. That ends all sessions. To end only the one in your browser, choose **Sign
out** at the bottom of the sidebar. See [listeners](configuration.md#listeners) for all details, and
[SECURITY.md](../SECURITY.md) for what fft protects against.

### Without HTTPS

In a home network where you trust everyone, fft can also listen on it directly. Anyone there can read the password:

```toml
[[listeners]]
bind = "0.0.0.0:8003"
auth = "password"
origin = "http://192.168.1.10:8003"
```

Use the address of this machine as the `origin`. It is then the only address that works, also on the machine itself.

## On your phone

With [Tailscale](#tailscale) set up, choose the phone button next to **Settings**, **Open on phone**, and scan the code. With a
[password](#password), open the address in your phone's browser. To give it an icon and its own window, choose Add to Home Screen in
Safari's share menu, or Install app in Chrome's menu. Chrome only offers this over HTTPS.
