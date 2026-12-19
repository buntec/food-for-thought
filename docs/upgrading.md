# Upgrading

1. Read the [changelog](../CHANGELOG.md) for changes that need something from you.
2. [Back up](backup.md). fft also saves the database by itself before it changes it.
3. Replace fft as below. Never run two versions with the same library.
4. Open the reader and check `fft --version` and `fft list`. The first start can take minutes with a large library.

Feeds, articles, settings, plugins and the password stay.

## Download

[Download and check](installation.md#download) the new archive. Then, with your new version in the first line:

```sh
archive=fft-v0.2.0-linux-x86_64.tar.gz
fft service remove
install -m 755 "${archive%.tar.gz}/fft" ~/.local/bin/fft
fft service install
```

Use the same options for `fft service install` as before, such as `--tailscale`. Without the service, stop `fft serve` and start it again instead.

## Homebrew

Download the new `fft.rb` and `SHA256SUMS`. The last command restarts the service, if you use it:

```sh
grep '  fft[.]rb$' SHA256SUMS | shasum -a 256 -c - &&
  cp fft.rb "$(brew --repository local/fft)/Formula/fft.rb" &&
  brew upgrade local/fft/fft
fft service install
```

## Docker

[Download and load](deployment.md#docker-compose) the new image. Back up with the [commands for Docker](backup.md#docker), set the new `FFT_VERSION`
in `.env`, and run this in the same directory as before:

```sh
docker compose up -d --wait
```

Don't change the directory's name or run `docker compose down -v`. The first starts with empty volumes, the second deletes yours.

## Nix

See [upgrading with Nix](nix.md#upgrade).

## From source

In your clone:

```sh
git pull
just install
fft service install
```

The last command restarts the service, if you use it.

## Go back

An earlier fft can't open a library that a later one has changed. It leaves it alone and says, for example, `database schema 17 requires a newer fft`. If
it starts, you are done. Otherwise go back to the database from before the upgrade. **You lose what happened since then**, such as new feeds and what you read.

1. Stop fft and install the earlier version, as above.
2. [Restore the database](backup.md#only-the-database) from `backups` in the data directory. It is usually the file with the highest number.
   Or restore the [full backup](backup.md#restore) that you made.

With Home Manager, follow [its own steps](nix.md#go-back).
