# Running fft in the background

Choose one server per library. Stop any foreground server before starting another.
With Home Manager, use [its module](nix.md#the-service) instead of the native service below.
To [upgrade](upgrading.md) or [back up](backup.md), see the guides for that.

## Native service

[Install](installation.md) fft in a permanent location. Run as your usual user
in a logged-in desktop session on macOS or a systemd user session on Linux.

```sh
fft service install
```

This starts `fft serve` now and at login. Open http://localhost:8003.
Use `fft service install --tailscale` for [native Tailscale access](remote-access.md#tailscale).
It needs a Tailscale installation visible to the service.
The manager gets absolute executable, config and data paths. Linux keeps the
invoked executable path when it can verify the link points to the running binary.
It supplies its own environment, so shell variables such as proxy settings may differ.
For custom directories, pass the same flags each time, for example
`fft --data-dir "$HOME/Reader" service install`.

For password listeners, run `fft set-password` first. Installation checks the
hash before changing any service. Check the URL or inspect the job
if startup fails, for example because [port 8003 is taken](configuration.md#server).

| System | Service definition | Status |
|---|---|---|
| macOS | `~/Library/LaunchAgents/com.github.buntec.fft.plist` | `launchctl print gui/$(id -u)/com.github.buntec.fft` and `~/Library/Logs/fft.log` |
| Linux | `$XDG_CONFIG_HOME/systemd/user/fft.service` (default `~/.config/systemd/user/fft.service`) | `systemctl --user status fft` and `journalctl --user -u fft` |

On Linux, `loginctl enable-linger "$USER"` also runs user services before login
and after logout, if allowed by the administrator. This affects all your services.
On macOS the agent runs during your GUI session. The private log (mode 600)
can contain feed errors. It remains after removal. Clear it while stopped
if you no longer need it.

To stop and uninstall, run `fft service remove`. This keeps config, plugins,
password and library. Running `fft service install` again with the same options
restarts the service, for example after config changes or an
[upgrade](upgrading.md), and updates any versioned paths.

### Stop and start

Leave fft running for [`fft backup DIR`](backup.md). Stop it before a restore, an upgrade or
a [Docker backup](backup.md#docker). Use the commands for your installation.

| You run fft | Stop | Start again |
| --- | --- | --- |
| In a terminal | Ctrl-C there | `fft serve`, with the same options as before |
| With `fft service install` | `fft service remove` | `fft service install`, with the same options as before |
| With Home Manager | [The system's own commands](nix.md#go-back), as `fft service` doesn't touch that service | The same |
| In Docker | Tailscale Serve first if you use it, then `docker compose stop` | `docker compose up -d --wait`, then Serve |

`fft service install` without the earlier options goes back to the usual directories and doesn't turn on `--tailscale`. The
service's definition, shown above, has the options in use. Look at it **before** `fft service remove`, which deletes it.

## Docker Compose

Download the Docker archive matching the Docker host's CPU and SHA256SUMS from
the same [release](https://github.com/buntec/food-for-thought/releases). Save [compose.yaml](../docker/compose.yaml)
in a dedicated directory. From that directory, for example on ARM64, run

```sh
archive=docker-fft-v0.5.0-linux-arm64.tar.gz
awk -v file="$archive" '$2 == file' SHA256SUMS | shasum -a 256 -c - &&
  docker load -i "$archive"
```

For Intel or AMD use `docker-fft-v0.5.0-linux-x86_64.tar.gz`.
After verification and loading, put the matching version in the project's
`.env` file (for example `FFT_VERSION=0.5.0`). Set a password once, then start.

```sh
docker compose run --rm fft set-password
docker compose up -d --wait
```

Open **http://localhost:8003** and sign in. The hostname must match exactly.
The same password command rotates it. Only the hash is stored. The server
refuses to start without it. Check `docker compose logs fft` for errors.
Run CLI commands with `docker compose exec fft /opt/fft/fft list`, for example.

Compose runs an init process to forward signals, including during startup.
Use `--init` with plain `docker run` for the same behavior.

The image runs as UID and GID 65532. Keep these IDs and local volumes with
Unix permissions. The data volume holds the whole SQLite directory, backups
and password hash. Docker initializes the config volume with
[config.toml](../docker/config.toml) and a plugins directory. To edit settings,
copy out the file with `docker compose cp fft:/config/config.toml .`.
After editing, copy it back with `docker compose cp config.toml fft:/config/config.toml`
and run `docker compose restart fft`. Make sure files are readable by 65532.
For a trusted plugin, run `docker compose exec fft /opt/fft/fft plugin install URL` and
[review the source and hosts](cli.md#install-update-or-remove-a-plugin). For a file, first copy it
to a temporary location with `docker compose cp example.lua fft:/tmp/example.lua`, then use
`docker compose exec fft /opt/fft/fft plugin install /tmp/example.lua`. The installed file
lives under `/config/plugins/` and its approval under `/data/plugin-installs/`. Both must be writable
by 65532. No restart is needed for a plugin change.
Keep the first listener on the wildcard address with password auth. The health
check validates the stored password hash, then asks for `/api/health` and
expects the unauthenticated 401 response.

See [backup](backup.md#docker) and [upgrading](upgrading.md#docker). Keep the same
Compose project name and directory to reuse the volumes.
Never use `down -v` unless you intend to delete both volumes.

To import feeds from a file, use the reader, or on the command line:

```sh
docker compose exec -T fft /opt/fft/fft import /dev/stdin < subscriptions.opml
```

### Another port

If port 8003 is taken on the host, Compose says that it can't bind it. In `compose.yaml`, change only the first number, for
example to `"127.0.0.1:8013:8003"`. In `config.toml`, change only `origin`, to `http://localhost:8013`, and keep `bind`.
Copy the file out and back as above, then run `docker compose up -d --wait`. If the container doesn't exist yet, create it
with `docker compose create` first.

### Docker over Tailscale

Run [Tailscale Serve](https://tailscale.com/kb/1242/tailscale-serve) on the
Docker host. Keep the published port on 127.0.0.1. The container needs no
tailnet credentials or daemon socket. This path uses the fft password.
Anyone allowed by your tailnet policy to reach the host's HTTPS port can
try to sign in. The native owner and allow list and Open on phone setup
do not apply. Proxied clients share a sign-in rate limit and can share a connection
limit when Docker presents the same source address for all of them.

1. Check with `tailscale serve status` that HTTPS port 8003 is free. Change
   only the listener's `origin` to the host's full HTTPS origin, for example
   `https://reader.example.ts.net:8003`, and restart fft. For another port
   change it in the origin and the command below. Leave out `:443` in the origin.
2. Run `tailscale serve --https=8003 http://127.0.0.1:8003` on the host.
   If you [published another port](#another-port), use that one in `http://127.0.0.1:8003`.
   Follow any instructions to enable HTTPS. Keep it in the foreground.
3. Visit the printed URL on your phone over Tailscale and sign in.
   The localhost URL now fails the Host check. Stop Serve with Ctrl-C before
   stopping or replacing the container so it cannot forward to a different app.

Never enable Funnel for this setup. For another HTTPS proxy preserve Host and
Origin and follow the [listener rules](configuration.md#listeners).
