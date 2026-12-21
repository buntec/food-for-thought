# Upgrading

1. Read the [changelog](../CHANGELOG.md) for changes that need something from you.
2. [Stop fft](deployment.md#stop-and-start). Never run two versions with the same library.
3. [Back up](backup.md). fft also saves the database by itself before it changes it.
4. Replace fft as below.
5. Check `fft --version` and `fft list`. The first start can take minutes with a large library.
6. [Start fft again](deployment.md#stop-and-start) the way you ran it before, with the same options.

Feeds, articles, settings, plugins and the password stay. With [Docker](#docker) and [Home Manager](nix.md#upgrade), follow their own steps instead.

## Download

[Download and check](installation.md#download) the new archive. Then, with your new version in the first line:

```sh
archive=fft-v0.2.0-linux-x86_64.tar.gz
install -m 755 "${archive%.tar.gz}/fft" ~/.local/bin/fft
```

## Homebrew

```sh
brew update && brew upgrade buntec/tap/fft
```

If you installed 0.1.0 from a tap of your own (`local/fft`), as its guide said, move to the public one:

```sh
brew uninstall local/fft/fft && brew untap local/fft && brew install buntec/tap/fft
```

## Docker

[Download and load](deployment.md#docker-compose) the new image. Back up with the [commands for Docker](backup.md#docker), set the new `FFT_VERSION`
in `.env`, and run this in the same directory as before:

```sh
docker compose up -d --wait
```

If you use [Tailscale Serve](deployment.md#docker-over-tailscale), stop it before and start it again afterwards.
Don't change the directory's name or run `docker compose down -v`. The first starts with empty volumes, the second deletes yours.

## Nix

See [upgrading with Nix](nix.md#upgrade). For fft in a Nix profile, replace it with `nix profile upgrade --all`, or with its name from
`nix profile list` instead of `--all`.

## From source

In your clone:

```sh
git pull && just install
```

## Go back

An earlier fft can't open a library that a later one has changed. It leaves it alone and says, for example, `database schema 17 requires a newer fft`. If
it opens it, you are done. Otherwise go back to the database from before the upgrade. **You lose what happened since then**, such as new feeds and what you read.

1. [Stop fft](deployment.md#stop-and-start) and install the earlier version, as above.
2. [Restore the database](backup.md#only-the-database) from `backups` in the data directory. It is usually the file with the highest number.
   Or restore the [full backup](backup.md#restore) that you made.

With Home Manager, follow [its own steps](nix.md#go-back).
