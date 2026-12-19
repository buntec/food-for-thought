# Back up and restore

## What to back up

`fft config` shows two directories. On macOS they are the same.

| Directory | Contents |
| --- | --- |
| Config | `config.toml` and your `plugins` |
| Data | `fft.sqlite3` with feeds, articles, tags and what you read, the password hash, the Tailscale switch, and [automatic backups](#automatic-backups) |

Keep backups private, as feed addresses and plugin options can contain passwords or tokens. The commands below create files that only you can read.

To keep only the list of feeds, in a format that other readers understand too, use
[`fft export > subscriptions.opml`](cli.md#export-opml).

## Back up

Stop fft first, so that nothing changes meanwhile. If you run `fft serve` in a terminal, press Ctrl-C there instead of using the
`service` commands.

On **Linux**:

```sh
fft service remove
mkdir -p ~/.config/fft
(umask 077 && tar -czf ~/fft-backup.tar.gz -C ~ .config/fft .local/share/fft)
fft service install
```

On **macOS**:

```sh
fft service remove
(umask 077 && tar -czf ~/fft-backup.tar.gz -C ~/Library/"Application Support" fft)
fft service install
```

`fft service remove` deletes no data. Use the same options for `fft service install` as before, such as `--tailscale`. If `fft config` shows
other directories, change the paths. With Home Manager, [stop the service](nix.md#go-back) with the system's own commands instead.

### While fft runs

Don't copy `fft.sqlite3` while fft runs, as recent changes are in other files. The [`sqlite3`](https://sqlite.org/cli.html)
command makes a correct copy, for example in a daily job:

```sh
(umask 077 && sqlite3 ~/.local/share/fft/fft.sqlite3 ".backup '$HOME/fft-daily.sqlite3'")
```

On macOS the database is `~/Library/Application Support/fft/fft.sqlite3`. This copy has the whole library, but not the
password, settings and plugins.

## Restore

Use the same version of fft as for the backup, or a later one, which upgrades the library when it starts. **This replaces your current
library**, so these commands keep it under another name.

On **Linux**:

```sh
fft service remove
mv ~/.config/fft ~/.config/fft.old
mv ~/.local/share/fft ~/.local/share/fft.old
tar -xzf ~/fft-backup.tar.gz -C ~
fft list
fft service install
```

On **macOS**:

```sh
fft service remove
mv ~/Library/"Application Support"/fft ~/Library/"Application Support"/fft.old
tar -xzf ~/fft-backup.tar.gz -C ~/Library/"Application Support"
fft list
fft service install
```

On a new computer there is nothing to move away yet, so leave out the first steps. Once `fft list` and the reader show your feeds, delete the `.old`
directories.

### Only the database

To restore a single database, such as `fft-daily.sqlite3` or an [automatic backup](#automatic-backups), stop fft and move three files
out of the data directory: `fft.sqlite3`, `fft.sqlite3-wal` and `fft.sqlite3-shm`. The last two may not exist. Never combine them with another database. Then
copy the backup there as `fft.sqlite3`, check it with `fft list`, and start fft again.

## Docker

Run these in the directory with `compose.yaml`. They stop fft, copy both volumes through a small helper image and start it again:

```sh
docker compose stop
(umask 077 && docker run --rm --volumes-from "$(docker compose ps -aq fft)" busybox \
  tar -czf - /data /config > fft-backup.tar.gz)
docker compose up -d --wait
```

To restore, which **deletes the current library**:

```sh
docker compose stop
docker run --rm -i --volumes-from "$(docker compose ps -aq fft)" busybox \
  sh -c 'rm -rf /data/* /config/* && tar -xzf -' < fft-backup.tar.gz
docker compose up -d --wait
```

On a new machine, [load the image](deployment.md#docker-compose) and run `docker compose create` first, so that the volumes exist.

## Automatic backups

Before an upgrade changes the database, fft saves a copy in `backups` in the data directory and keeps the last three. They help
you [go back](upgrading.md#go-back) to an earlier version. They are on the same disk, so they don't replace a backup of your own.
