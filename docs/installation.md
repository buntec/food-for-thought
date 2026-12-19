# Installation

fft is one program with nothing else to set up. It runs on macOS and Linux, on ARM64 (such as Apple Silicon) and x86-64.

> [!NOTE]
> There are no releases yet. Until the first one, only [building from source](#from-source) and [Nix](nix.md) work.

| Way | Good for |
| --- | --- |
| [Download](#download) | Any supported Mac or Linux machine |
| [Homebrew](#homebrew) | Macs and Linux machines that already use it |
| [Docker Compose](deployment.md#docker-compose) | A home server. Always needs a password |
| [Nix and Home Manager](nix.md) | A declarative setup |
| [From source](#from-source) | The latest changes |

Then [take your first steps](getting-started.md).

## Download

Get two files from the [latest release](https://github.com/buntec/food-for-thought/releases/latest): the archive for your
system, and `SHA256SUMS`.

| System | ARM64 | x86-64 |
| --- | --- | --- |
| macOS 15 or later | `macos-arm64` | `macos-x86_64` |
| Linux with glibc 2.35 or later, such as Ubuntu 22.04 | `linux-arm64` | `linux-x86_64` |

In the directory with both files, check the archive and unpack it. Change the first line to the name of yours:

```sh
archive=fft-v0.1.0-linux-x86_64.tar.gz
awk -v file="$archive" '$2 == file' SHA256SUMS | shasum -a 256 -c - && tar -xzf "$archive"
```

Continue only if this says `OK`. If `shasum` is missing, use `sha256sum` without `-a 256`. Then copy `fft` to a permanent place:

```sh
mkdir -p ~/.local/bin
install -m 755 "${archive%.tar.gz}/fft" ~/.local/bin/fft
~/.local/bin/fft --version
```

If your shell doesn't find `fft`, add `export PATH="$HOME/.local/bin:$PATH"` to `~/.zshrc` on macOS or `~/.bashrc` on Linux,
and open a new terminal.

- **macOS** may refuse to open fft, as the releases aren't signed with an Apple developer certificate. Allow it in System Settings under
  Privacy & Security, after you have checked the file as above.
- **Linux** needs the system's `libstdc++` and CA certificates, which most distributions have. The archives don't run on
  Alpine or other systems without glibc.

## Homebrew

Each release has a formula for the same binaries, `fft.rb`. Download it and `SHA256SUMS`, then create a tap of your own for it, as
there is no public one:

```sh
grep '  fft[.]rb$' SHA256SUMS | shasum -a 256 -c - &&
  brew tap-new --no-git local/fft &&
  cp fft.rb "$(brew --repository local/fft)/Formula/fft.rb" &&
  brew install local/fft/fft
fft --version
```

Homebrew can't see new versions in this tap. [Upgrading](upgrading.md#homebrew) has the steps.

## From source

You need stable [Rust](https://rustup.rs/), a C and C++ compiler, [Node.js](https://nodejs.org/) 24 and [just](https://just.systems/).
The compiler comes with Xcode's command line tools on macOS, and with `build-essential` on Debian and Ubuntu.

```sh
git clone https://github.com/buntec/food-for-thought.git
cd food-for-thought
just install
```

This installs `fft` in Cargo's directory, usually `~/.cargo/bin`. Keep the clone for [upgrades](upgrading.md#from-source), or delete it and clone again then.

## Uninstall

1. Run `fft service remove` if you [installed the service](deployment.md#native-service).
2. Run `fft config` and note the directories that it shows.
3. Delete the program: `rm ~/.local/bin/fft`, `brew uninstall fft` or `cargo uninstall fft`.
4. Your feeds and settings are still in those directories. Delete them too if you don't need them any more.

With [Docker](deployment.md#docker-compose), `docker compose down` removes the container and keeps the volumes. For Nix see [its guide](nix.md#remove-it).
