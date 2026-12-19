# Releases and upgrades

See [Docker and native services](deployment.md) for installation and upgrades.

## Choosing a binary

Each archive contains `fft`, the project license and third-party notices.
Only `fft` needs to be on your path. It includes the reader, SQLite and Luau.
HTTPS uses the system trust store. Optional Tailscale access requires Tailscale.

| System | Oldest supported release | Archive suffix on ARM64 | Archive suffix on x86-64 |
|---|---|---|---|
| macOS | 15.0 | `macos-arm64` | `macos-x86_64` |
| Linux | Ubuntu 22.04 (glibc 2.35, system libstdc++) | `linux-arm64` | `linux-x86_64` |

These are support boundaries. The workflow builds and runs on each listed OS family
and architecture using the [GitHub runner images](https://docs.github.com/en/actions/reference/runners/github-hosted-runners).
The macOS runners have 15.x updates installed. Packaging checks the minimum OS in the executable
and checks linked libraries on both systems. Other Linux distributions with compatible
system libraries may work. The Linux builds target glibc, which excludes stock Alpine.

Download the archive and `SHA256SUMS` from the same release. For example, on Apple Silicon
for version 0.1.0, run these commands in the download directory.

```sh
archive=fft-v0.1.0-macos-arm64.tar.gz
awk -v file="$archive" '$2 == file' SHA256SUMS | shasum -a 256 -c - &&
  tar -xzf "$archive" &&
  ./fft-v0.1.0-macos-arm64/fft --version
```

Continue only if the checksum says OK. A checksum detects a damaged download.
Keep the notices with any copy you redistribute.

The macOS binaries have no Developer ID signature or Apple notarization.
Gatekeeper may require approval in System Settings under Privacy & Security.
Only approve a download if you trust its source.

## Homebrew

After publication, download `fft.rb` and `SHA256SUMS` from the release.
Check the formula before installing it. Homebrew will check the selected archive.
Create a [local tap](https://docs.brew.sh/How-to-Create-and-Maintain-a-Tap) once.

```sh
grep '  fft[.]rb$' SHA256SUMS | shasum -a 256 -c - &&
  brew tap-new --no-git local/fft &&
  cp fft.rb "$(brew --repository local/fft)/Formula/fft.rb" &&
  brew install local/fft/fft &&
  fft --version
```

For an upgrade, download and check the new formula, repeat the copy and run
`brew upgrade local/fft/fft`. This local tap has no upstream to update automatically.
If you use the [background service](deployment.md#native-service), run
`fft service install` again with the same options after `brew upgrade` to
restart fft and refresh any path into the previous Cellar version.

## Compatibility

`Cargo.toml` gives the application version. Tags add a leading `v`.
Patch releases fix bugs. Minor releases add features and may introduce breaking
changes during 0.x. From 1.0 onward, incompatible changes to documented CLI,
configuration or HTTP API behavior require a major release. Record breaking
changes and upgrade steps in the [changelog](../CHANGELOG.md).

The SQLite schema has its own increasing number. A schema change can ship in
any release. Keep released migrations unchanged and test upgrades from the
previous release with existing data. Stop the old server and other fft processes,
back up your data and configuration, then replace the binary. The first database
open takes an [automatic backup](storage.md#backups-before-upgrades) before
applying pending migrations. To downgrade, stop fft and restore the backup
matching the old binary into a clean data directory. Later edits will be lost.

The [plugin API](plugin-api.md#versioning) is versioned independently.
Compatible additions keep API 1. Changing existing behavior or tightening a
limit requires a new API number. Announce supported versions and any removals
in the changelog. There is no fixed retirement date for API 1.

## Runner maintenance

GitHub [retires both Ubuntu 22.04 runner images](https://github.com/actions/runner-images/issues/14254)
on 17 April 2027, with scheduled outages on 23 and 30 March and 6 and 13 April.
Before 23 March move both Linux jobs to native Ubuntu 24.04 runners with
`ubuntu:22.04` build and test containers to preserve the glibc 2.35 baseline.

## Preparing a release

1. Update the package version and lockfile, date the changelog section and check
   the schema and supported plugin versions. Run `just ci`.
2. Run **Release** manually on the candidate commit for a dry run. Changes to
   the release workflow or packaging scripts also run it on pull requests.
   Run **Nix** too. `nix flake update` gets newer versions of Nixpkgs and Home Manager for it.
   Check the four binary archives, two Docker archives, generated formula and SHA256SUMS in the workflow artifacts.
3. A new tag matching the package version (for example `v0.1.0`) triggers
   the same checks and prepares a GitHub draft. Review the notes, commit,
   archives and checksums. Only the maintainer publishes the draft.

For a local dry run, run `just build-frontend`, `cargo test --locked --release`,
then `just build` to replace the test build with the production binary. On Intel
Macs set `RUST_TEST_THREADS=1` for the tests as in CI. Finish with
`bash scripts/package.sh macos-arm64` with your platform suffix. On macOS
export `MACOSX_DEPLOYMENT_TARGET=15.0` first. Packaging requires Python 3
and the rust-docs component. Inspect `target/packages`. The script collects
license files from Cargo and npm packages. Review the notices when updating
dependencies, including bundled code and fonts.

Git builds report the checked-out commit. When building from a source archive,
set `FFT_COMMIT` to the full source commit or the binary reports `unknown`.


## Docker artifacts

Each Linux runner uses `bash scripts/image.sh target/packages/fft-vVERSION-linux-ARCH.tar.gz`
with its verified native archive. It saves and reloads the compressed image
before running `bash scripts/test-image.sh fft:VERSION` and
`bash scripts/test-compose.sh VERSION`. The latter needs port 3000 free.
Docker save archives include notices under /opt/fft. The workflow never logs
into a registry or pushes images. Only publishing the draft makes the downloads
public. Test launchd with `bash scripts/test-service.sh` after a release build
in a GUI session without an installed fft service. Linux CI runs the same test
with systemd. Both upgrade tests use a schema 15 fixture from the migrations.
