# Back up and restore

## Back up

Leave the reader running. On macOS or Linux, run

```sh
fft backup "$HOME/fft-backup"
```

Use the same [directories](configuration.md#config-file-and-directories) as your server.
[Docker](#docker) has separate instructions. No server connection or SQLite command is needed.

Choose a dedicated directory on a local disk, outside both live directories. The directory can be new,
empty or a previous backup made by this command. Don't add files to it or use a link for the destination.
Each run replaces the previous snapshot at the same path. **Allow space for a second complete copy**
while fft builds and checks the new one beside it. Use a filesystem with Unix permissions, such as
APFS or ext4. fft refuses to publish a copy if the disk cannot enforce private permissions.

On disks without atomic directory exchange, the destination can briefly disappear during replacement.
If interrupted then, run the same command again. fft puts the previous copy back before making a new one.
Leave the hidden `.fft-backup-…` staging directory beside the destination in place for recovery.

**The local copy is unencrypted.** It includes private feed addresses, plugin options and your password hash
if you set one. fft sets directories to mode 700 and files to 600. Use a private parent directory.
Keep another copy on a different disk or machine, for example with [restic](#daily-backups-with-restic).
Other backup tools work too. Run them after fft succeeds and finish before the next replacement.
fft has no backup schedule, repository or retention policy of its own for these copies.

| Inside the backup | Contents |
| --- | --- |
| `data/fft.sqlite3` | Feeds, articles, read and starred state, tags and the rest of the database, including committed changes still in the write-ahead log. fft checks the standalone copy with `PRAGMA quick_check` |
| `data/` | Also `plugin-installs` with origins, hashes and approved hosts, `password.phc` and the Tailscale choice and port in `tailscale.json`. Running sessions belong to the old processes and are cleared |
| `config/` | `config.toml` and the `plugins/` directory, including notes and subdirectories. If both directories are the same, as by default on macOS, these are in `data/` instead and there's no `config/` |
| `subscriptions.opml` | [OPML export](cli.md#export-opml) from that database copy. Use it to import subscriptions separately |
| `.fft-backup-v1` | Identifies a replaceable snapshot |

Optional files may be absent. Linked settings and plugins, including Home Manager files, become regular files.
Keep the originals outside the backup directory. fft refuses to replace a backup that a live file links into.
Use real subdirectories inside `plugins/`. fft refuses links to nested directories to avoid cycles.
Lock files, temporary files, Finder metadata, [automatic backups](#automatic-backups) and earlier restores
are left out. If `tailscale.json` is malformed, fft warns and omits it. Restoring uses the same defaults
as the running reader. A file that can't be read still fails the backup.
Avoid editing files by hand during the copy. fft coordinates plugin changes made through the reader and CLI.

**Keep managed plugins and their install records together.** A plugin without its record can use all the
hosts it declares, including ones you never approved. fft rejects symbolic links to install records both
when loading plugins and when backing up. Copying the linked record as a regular file could grant network
access after restore. Never restore files from an untrusted backup.

## Daily backups with restic

Install [restic](https://restic.readthedocs.io/en/stable/020_installation.html). This example uses a dedicated
[repository](https://restic.readthedocs.io/en/stable/030_preparing_a_new_repo.html) on a second disk.
Replace `/Volumes/Backup` with its mount point, for example `/mnt/backup` on Linux. Make sure the disk is mounted.
Create a private directory and a random password once, then save the password separately in a password manager.
Losing it means losing access to the repository.

```sh
(
  set -eu
  umask 077
  mkdir "$HOME/.fft-restic"
  openssl rand -hex 32 > "$HOME/.fft-restic/password"
)
```

Save the following as `~/.fft-restic/env`. Adjust the path so the job can find both executables
(check with `command -v fft` and `command -v restic`). Include any custom `FFT_CONFIG_DIR` and
`FFT_DATA_DIR` here as exports too.

```sh
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"
export RESTIC_REPOSITORY="/Volumes/Backup/fft-restic"
export RESTIC_PASSWORD_FILE="$HOME/.fft-restic/password"
```

Initialize the repository once.

```sh
. "$HOME/.fft-restic/env"
restic init
```

Save this script as `~/.fft-restic/daily`. The `&&` runs [restic backup](https://restic.readthedocs.io/en/stable/040_backup.html)
only after a successful snapshot.

```sh
set -eu
umask 077
. "$HOME/.fft-restic/env"
dir="$HOME/fft-backup"
fft backup "$dir" && restic backup "$dir"
```

Run it once with `/bin/sh "$HOME/.fft-restic/daily"` and check the result with `restic snapshots`.
Then choose a daily job below. Check the log and snapshots regularly.

### macOS

Save as `~/Library/LaunchAgents/local.fft.backup.plist`, replacing both occurrences of
`/Users/alex` with your home directory. This runs at 19:30 while logged in.

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>local.fft.backup</string>
  <key>ProgramArguments</key><array>
    <string>/bin/sh</string><string>/Users/alex/.fft-restic/daily</string>
  </array>
  <key>StartCalendarInterval</key><dict>
    <key>Hour</key><integer>19</integer>
    <key>Minute</key><integer>30</integer>
  </dict>
  <key>StandardErrorPath</key><string>/Users/alex/.fft-restic/errors.log</string>
</dict></plist>
```

Load the job with

```sh
launchctl bootstrap "gui/$(id -u)" "$HOME/Library/LaunchAgents/local.fft.backup.plist"
```

### Linux

With cron running, add this line in `crontab -e` to run at 19:30 when the machine is awake.

```cron
30 19 * * * /bin/sh "$HOME/.fft-restic/daily" >>"$HOME/.fft-restic/daily.log" 2>&1
```

### Retention and checks

Run these separately from the daily job. This [example policy](https://restic.readthedocs.io/en/stable/060_forget.html)
keeps seven daily, five weekly and twelve monthly snapshots per host and path. Preview it first.
The second command deletes snapshots outside the policy and reclaims space. Then
[check the repository](https://restic.readthedocs.io/en/stable/045_working_with_repos.html).

```sh
. "$HOME/.fft-restic/env"
restic forget --keep-daily 7 --keep-weekly 5 --keep-monthly 12 --dry-run
restic forget --keep-daily 7 --keep-weekly 5 --keep-monthly 12 --prune
restic check
```

### Retrieve a snapshot

On a new computer, first recreate the environment file and private password file using the original password.
List snapshots and [restore](https://restic.readthedocs.io/en/stable/050_restore.html) into a fresh directory.
Use the original absolute path after the colon if your home directory changed. Replace `latest` with a snapshot ID
to choose an earlier version.

```sh
. "$HOME/.fft-restic/env"
restic snapshots
backup=$(mktemp -d "$HOME/fft-recovered.XXXXXXXX") &&
  restic restore "latest:$HOME/fft-backup" --target "$backup"
```

After success, keep this terminal open and use that `backup` variable in [Restore](#restore).

## Tell the shell where your library is

For restoring files, set the **destination** paths in each terminal. On Linux use

```sh
config="${XDG_CONFIG_HOME:-$HOME/.config}/fft"
data="${XDG_DATA_HOME:-$HOME/.local/share}/fft"
```

On macOS use

```sh
config="$HOME/Library/Application Support/fft"
data="$config"
```

Compare with `fft config` and adjust for custom directories. If both names refer to the same directory,
use the same path for both. Otherwise use separate directories with neither inside the other.

## Restore

Use the same fft version as for the backup or a later one. A later version upgrades the library on
first use. [Stop fft](deployment.md#stop-and-start), pause backup jobs and
[set the destination paths](#tell-the-shell-where-your-library-is).
Keep fft stopped until all files are in place. Run the following blocks in order and stop on errors.
With Home Manager, see [below](#home-manager).

Skip the following assignment if you already set `backup` when retrieving a snapshot from restic.
Otherwise set it to your local copy or a dated directory from the older stop-and-copy script.

```sh
backup="$HOME/fft-backup"
```

The following stages the files before moving the old directories aside. It handles both layouts,
including a move between macOS and Linux. An older backup may contain SQLite side files. Keep
them together with their database. For those older backups only, Python 3 clears any stale Tailscale
process records before startup.

```sh
(
  set -eu
  umask 077
  if pgrep -u "$(id -u)" -x fft; then
    echo "fft still runs. Stop it first."
    exit 1
  else
    test "$?" -eq 1
  fi
  test -s "$backup/data/fft.sqlite3"
  stamp=$(date +%Y%m%d-%H%M%S)
  mkdir -p "$(dirname "$data")" "$(dirname "$config")"
  new="$data.new-$stamp"
  cfg="$config.new-$stamp"
  mkdir "$new"
  cp -R "$backup/data/." "$new/"
  if [ ! -f "$backup/.fft-backup-v1" ] && [ -f "$new/tailscale.json" ]; then
    python3 -c 'import json, sys
p = sys.argv[1]
with open(p) as f:
    state = json.load(f)
state["running"] = []
with open(p, "w") as f:
    json.dump(state, f)' "$new/tailscale.json"
  fi
  if [ "$config" != "$data" ]; then
    mkdir "$cfg"
    if [ -d "$backup/config" ]; then
      cp -R "$backup/config/." "$cfg/"
    else
      for file in config.toml plugins; do
        if [ -e "$new/$file" ]; then mv "$new/$file" "$cfg/"; fi
      done
    fi
  elif [ -d "$backup/config" ]; then
    for file in config.toml plugins; do
      if [ -e "$backup/config/$file" ]; then
        test ! -e "$new/$file"
        cp -R "$backup/config/$file" "$new/"
      fi
    done
  fi
  test -s "$new/fft.sqlite3"
  for dir in "$data" "$config"; do
    test ! -e "$dir.old-$stamp" && test ! -L "$dir.old-$stamp" || exit 1
  done
  if [ -e "$data" ] || [ -L "$data" ]; then mv "$data" "$data.old-$stamp"; fi
  mv "$new" "$data"
  if [ "$config" != "$data" ]; then
    if [ -e "$config" ] || [ -L "$config" ]; then mv "$config" "$config.old-$stamp"; fi
    mv "$cfg" "$config"
  fi
  echo "Restored. Previous directories have the suffix .old-$stamp"
)
```

Only after the success message, check feeds with `fft list` and [start fft again](deployment.md#stop-and-start).
If the swap stopped partway through, leave fft stopped and finish both moves or undo both.
To undo, stop fft, move the restored directories aside and give the `.old-` directories their original names.
A link at the destination moves aside like a directory. Its original target remains unchanged.
Delete the old copies only after checking the restored reader.

### Home Manager

The full restore makes regular files even where Home Manager supplied links. Before activating
[Home Manager](nix.md) again, move aside only the restored files it manages, so it can put back
the links. Use the matching Nix configuration. Leave plugins installed through fft in place with
their restored approvals. If all other files and approvals are already in place, you can
[restore just the database](#only-the-database) instead.

### Only the database

For a standalone database from `fft backup`, the old SQLite recipe or an [automatic backup](#automatic-backups),
[stop fft](deployment.md#stop-and-start), [set your paths](#tell-the-shell-where-your-library-is) and select the file.
This leaves settings, password and plugins unchanged. Never use this for a raw database with an accompanying WAL.

```sh
database="$HOME/fft-backup/data/fft.sqlite3"
```

Then put a copy of it in place. The current files move to a new directory beside it, as their `-wal` and `-shm` files must never be
combined with another database:

```sh
(
  set -eu
  umask 077
  if pgrep -u "$(id -u)" -x fft; then
    echo "fft still runs. Stop it first."
    exit 1
  else
    test "$?" -eq 1
  fi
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

These commands use a stopped container and its two volumes. Keep the unencrypted archive private.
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
