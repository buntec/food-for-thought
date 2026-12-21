# Releases and upgrades

How versions work, and how to prepare a release. To use one, see [installation](installation.md) and [upgrading](upgrading.md).

## Supported systems

Archives are named `fft-vVERSION-SYSTEM-CPU.tar.gz`. Each contains `fft`, the project license and third-party notices.
Keep the notices with any copy you redistribute. The program includes the reader, SQLite and Luau. HTTPS uses the system trust store.

| System | Oldest supported release | Archive suffix on ARM64 | Archive suffix on x86-64 |
|---|---|---|---|
| macOS | 15.0 | `macos-arm64` | `macos-x86_64` |
| Linux | Ubuntu 22.04 (glibc 2.35, system libstdc++) | `linux-arm64` | `linux-x86_64` |

These are support boundaries. The workflow builds and runs on each listed OS family
and architecture using the [GitHub runner images](https://docs.github.com/en/actions/reference/runners/github-hosted-runners).
The macOS runners have 15.x updates installed. Packaging checks the minimum OS in the executable
and checks linked libraries on both systems. Other Linux distributions with compatible
system libraries may work. The Linux builds target glibc, which excludes stock Alpine.

The macOS binaries are signed with a Developer ID and [notarized by Apple](#signing-for-macos). A checksum detects a damaged download.

## Compatibility

`Cargo.toml` gives the application version. Tags add a leading `v`.
Patch releases fix bugs. Minor releases add features and may introduce breaking
changes during 0.x. From 1.0 onward, incompatible changes to documented CLI,
configuration or HTTP API behavior require a major release. Record breaking
changes and upgrade steps in the [changelog](../CHANGELOG.md).

The SQLite schema has its own increasing number. A schema change can ship in
any release. Keep released migrations unchanged and test upgrades from the
previous release with existing data. The first database open takes an
[automatic backup](storage.md#backups-before-upgrades) before applying pending migrations.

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

1. Update the package version and lockfile, the version in `docker/compose.yaml` and the examples in the docs, date the changelog section and check
   the schema and supported plugin versions. Run `just ci`.
2. Run **Release** manually on the candidate commit for a dry run. Changes to
   the release workflow or packaging scripts also run it on pull requests.
   Run **Nix** too. `nix flake update` gets newer versions of Nixpkgs and Home Manager for it.
   Check the four binary archives, two Docker archives, generated formula and SHA256SUMS in the workflow artifacts.
3. A new tag matching the package version (for example `v0.1.0`) triggers
   the same checks and prepares a GitHub draft. Review the notes, commit,
   archives and checksums. Only the maintainer publishes the draft.
4. Publishing runs **Homebrew tap**, which copies `fft.rb` into [buntec/homebrew-tap](https://github.com/buntec/homebrew-tap).
   It leaves pre-releases out, and fails for a release that isn't the latest, so that an older version doesn't replace a newer one.
   If it fails, run it by hand with the tag. Then check `brew update && brew upgrade buntec/tap/fft`.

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

## Signing for macOS

After the builds, the `sign` job runs `scripts/sign.sh` on both macOS archives. It signs `fft` with the hardened
runtime, has Apple notarize it, checks that it still runs and replaces the archive. If any of this fails, there is no draft release.
Pull requests can't use the certificate, so their archives stay unsigned. Try changes to signing with a manual run on `main`.

The `sign` job and the **Homebrew tap** workflow use the secrets of the `release` environment on GitHub, which only `main` and `v*` tags can use:

| Secret | Content |
|---|---|
| `MACOS_CERTIFICATE_P12` | Base64 of the "Developer ID Application" certificate with its key |
| `MACOS_CERTIFICATE_PASSWORD` | Password of the `.p12` file |
| `APPLE_API_KEY_P8` | App Store Connect API key, the content of the `.p8` file |
| `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID` | IDs of that key and its issuer |
| `HOMEBREW_TAP_DEPLOY_KEY` | Private SSH key that can push to buntec/homebrew-tap, where it is a deploy key with write access. Only the **Homebrew tap** workflow uses it |

The certificate expires on 6 December 2027. Replace the first two secrets before then. Earlier releases keep working, as their
signatures have a timestamp. A program on its own can't carry Apple's ticket, so macOS looks it up online when fft first starts.

## Docker artifacts

Each Linux runner uses `bash scripts/image.sh target/packages/fft-vVERSION-linux-ARCH.tar.gz`
with its verified native archive. It saves and reloads the compressed image
before running `bash scripts/test-image.sh fft:VERSION` and
`bash scripts/test-compose.sh VERSION`. The latter needs port 8003 free.
Docker save archives include notices under /opt/fft. The workflow never logs
into a registry or pushes images. Only publishing the draft makes the downloads
public. Test launchd with `bash scripts/test-service.sh` after a release build
in a GUI session without an installed fft service. Linux CI runs the same test
with systemd. Both upgrade tests use a schema 15 fixture from the migrations.
