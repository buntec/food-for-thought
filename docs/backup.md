# Back up and restore

## What to back up

`fft config` shows two places. On macOS both are in the same directory.

| Directory | Contents |
| --- | --- |
| Config | `config.toml` and your `plugins` |
| Data | `fft.sqlite3` with feeds, articles, tags and what you read, the password hash, the Tailscale switch, `plugin-installs` with origins, hashes and approved hosts, and [automatic backups](#automatic-backups) |

Back up and restore managed plugin files and their install records together. A file without a record
uses only the hosts in its declaration. Omitting its record can grant access you never approved.
With Home Manager, also include any files installed separately through fft and their records.

Keep backups private, as feed addresses and plugin options can contain passwords or tokens. The commands below create files that only
you can read.

To keep only the list of feeds, in a format that other readers understand too, use
[`fft export > subscriptions.opml`](cli.md#export-opml).

The commands work in the usual shells of macOS and Linux. Each block in parentheses stops at the first problem and says nothing about
success then, so continue only if you see its last message. [Docker](#docker) has its own commands.

## Tell the shell where your library is

Do this first in each terminal that you use for the steps below. On **Linux**:

```sh
config="${XDG_CONFIG_HOME:-$HOME/.config}/fft"
data="${XDG_DATA_HOME:-$HOME/.local/share}/fft"
```

On **macOS**:

```sh
config="$HOME/Library/Application Support/fft"
data="$config"
```

Compare them with `fft config`, and change them if you use other directories.

## Back up

1. [Stop fft](deployment.md#stop-and-start), so that nothing changes meanwhile.
2. Copy both directories to a new one in your home directory:

   ```sh
   (
     set -eu
     umask 077
     if pgrep -u "$(id -u)" -x fft; then echo "fft still runs. Stop it first."; exit 1; fi
     test -s "$data/fft.sqlite3"
     backup="$HOME/fft-backup-$(date +%Y%m%d-%H%M%S)"
     mkdir "$backup"
     cp -RL "$data" "$backup/data"
     if [ "$config" != "$data" ] && [ -d "$config" ]; then cp -RL "$config" "$backup/config"; fi
     test -s "$backup/data/fft.sqlite3"
     echo "Backed up to $backup"
   )
   ```

3. [Start fft again](deployment.md#stop-and-start), and copy the backup to another disk or machine.

This copies the files themselves where you use links, such as a data directory on another disk or files from Home Manager.

### While fft runs

Don't copy `fft.sqlite3` while fft runs, as recent changes are in other files. The [`sqlite3`](https://sqlite.org/cli.html)
command makes a correct copy, for example in a daily job. This replaces the previous copy only if the new one is complete:

```sh
(
  set -eu
  umask 077
  copy="$HOME/fft-daily.sqlite3"
  test -s "$data/fft.sqlite3"
  rm -f "$copy.new"
  sqlite3 "$data/fft.sqlite3" ".backup '$copy.new'"
  test "$(sqlite3 "$copy.new" 'PRAGMA quick_check')" = ok
  mv "$copy.new" "$copy"
  echo "Copied to $copy"
)
```

This database copy excludes the password, settings, plugin files and install records.

## Restore

Use the same version of fft as for the backup, or a later one, which upgrades the library when it starts. If Home Manager supplies all your settings and plugins, [restore only the database](#only-the-database).

1. [Stop fft](deployment.md#stop-and-start).
2. Say which backup to use, with your own name here:

   ```sh
   backup="$HOME/fft-backup-20261219-180000"
   ```

3. Put a copy of it in place. The current directories get another name, so nothing is lost:

   ```sh
   (
     set -eu
     umask 077
     if pgrep -u "$(id -u)" -x fft; then echo "fft still runs. Stop it first."; exit 1; fi
     test -s "$backup/data/fft.sqlite3"
     stamp=$(date +%Y%m%d-%H%M%S)
     mkdir -p "$(dirname "$data")" "$(dirname "$config")"
     cp -R "$backup/data" "$data.new-$stamp"
     if [ -d "$backup/config" ]; then cp -R "$backup/config" "$config.new-$stamp"; fi
     if [ -e "$data" ]; then mv "$data" "$data.old-$stamp"; fi
     mv "$data.new-$stamp" "$data"
     if [ -d "$backup/config" ]; then
       if [ -e "$config" ]; then mv "$config" "$config.old-$stamp"; fi
       mv "$config.new-$stamp" "$config"
     fi
     test -s "$data/fft.sqlite3"
     echo "Restored. The previous files are in directories ending in .old-$stamp"
   )
   ```

4. Only after this message, run `fft list` and check that your feeds are there.
5. [Start fft again](deployment.md#stop-and-start). Once the reader looks right, you can delete the directories ending in `.old-` and the time.

To undo it, stop fft and give the `.old-` directories their earlier names back. If the data directory was a link, the restored one is a
real directory in its place, and the library that the link led to is unchanged. A backup from a Mac has `config.toml` and `plugins` in
`data`. On Linux, move them to the config directory.

### Only the database

This restores a single database, such as `fft-daily.sqlite3` or an [automatic backup](#automatic-backups). [Stop fft](deployment.md#stop-and-start)
and say which file to use, with your own name here:

```sh
database="$HOME/fft-daily.sqlite3"
```

Then put a copy of it in place. The current files move to a new directory beside it, as their `-wal` and `-shm` files must never be
combined with another database:

```sh
(
  set -eu
  umask 077
  if pgrep -u "$(id -u)" -x fft; then echo "fft still runs. Stop it first."; exit 1; fi
  test -s "$database"
  mkdir -p "$data"
  old="$data/old-$(date +%Y%m%d-%H%M%S)"
  mkdir "$old"
  cp "$database" "$old.new"
  for file in fft.sqlite3 fft.sqlite3-wal fft.sqlite3-shm; do
    if [ -e "$data/$file" ]; then mv "$data/$file" "$old/"; fi
  done
  mv "$old.new" "$data/fft.sqlite3"
  echo "Restored. The previous files are in $old"
)
```

Only after this message, check with `fft list` and [start fft again](deployment.md#stop-and-start).

## Docker

Run these in the directory with `compose.yaml`. If you use [Tailscale Serve](deployment.md#docker-over-tailscale), stop it first with Ctrl-C, and start
it again at the end. Both use the small `busybox` image to reach the volumes.

Back up:

```sh
(
  set -eu
  umask 077
  archive="fft-backup-$(date +%Y%m%d-%H%M%S).tar.gz"
  docker compose stop
  container=$(docker compose ps -aq fft)
  test -n "$container"
  docker run --rm --volumes-from "$container" busybox tar -czf - /data /config > "$archive.part"
  gzip -t "$archive.part"
  tar -tzf "$archive.part" | grep -x data/fft.sqlite3
  mv "$archive.part" "$archive"
  echo "Backed up to $archive"
)
docker compose up -d --wait
```

A file that ends in `.part` is from a failed backup. Delete it.

To restore, load the same or a later version of the image. On a new machine, run `docker compose create` first, so that the
volumes exist. Say which archive to use, with your own name here:

```sh
archive=fft-backup-20261219-180000.tar.gz
```

Then unpack it inside the volume and swap the files once it is complete. The current ones move to `/data/old-…` and `/config/old-…`:

```sh
(
  set -eu
  gzip -t "$archive"
  docker compose stop
  container=$(docker compose ps -aq fft)
  test -n "$container"
  docker run --rm -i --volumes-from "$container" busybox sh -euc '
    stamp=$(date +%Y%m%d-%H%M%S)
    new=/data/new-$stamp
    mkdir "$new"
    trap "rm -rf $new" EXIT
    tar -xzf - -C "$new"
    test -s "$new/data/fft.sqlite3"
    test -s "$new/config/config.toml"
    for dir in data config; do
      mkdir "/$dir/old-$stamp"
      for file in "/$dir"/*; do
        case "${file##*/}" in old-*|new-*) continue ;; esac
        mv "$file" "/$dir/old-$stamp/"
      done
      for file in "$new/$dir"/*; do
        case "${file##*/}" in old-*|new-*) continue ;; esac
        mv "$file" "/$dir/"
      done
    done
    test -s /data/fft.sqlite3
    test -s /config/config.toml
    echo "Restored. The previous files are in /data/old-$stamp and /config/old-$stamp"
  ' < "$archive"
)
```

Only after this message, start fft and check that your feeds are there:

```sh
docker compose up -d --wait
docker compose exec fft /opt/fft/fft list
```

If the message doesn't appear, fft may be stopped. If the archive couldn't be read, nothing has changed, and `docker compose up -d --wait` starts
fft as before. Once the reader looks right, delete the previous files. This deletes those of all earlier restores:

```sh
docker run --rm --volumes-from "$(docker compose ps -aq fft)" busybox sh -c 'rm -r /data/old-* /config/old-*'
```

## Automatic backups

Before an upgrade changes the database, fft saves a copy in `backups` in the data directory and keeps the last three. They help
you [go back](upgrading.md#go-back) to an earlier version. They are on the same disk, so they don't replace a backup of your own.
