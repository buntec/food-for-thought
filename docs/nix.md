# Nix and Home Manager

The flake in this repository has a package for macOS and Linux, on ARM64 and x86-64, and a Home Manager module.
Commands here need the `nix-command` and `flakes` features. Nix builds fft from source, as there is no binary
cache. The first build takes a while.

Intel Macs need Nix 2.35 or older, as later versions have no installer for them. The flake builds fft with Nixpkgs 26.05
there, the last release for them. It gets no more updates after 2026, so the package may stop building at some point.
For Home Manager, use the 26.05 branches of Nixpkgs (`nixpkgs-26.05-darwin`) and Home Manager (`release-26.05`) in your own
flake too. With these on macOS 15 or older, activation can print `Failed to stop agent … Unrecognized target specifier`. For fft that
is harmless, as its module stops the service itself. The [release binaries](installation.md#download) don't depend on any of this.

## Try or install it

Run it without installing, or add it to your profile:

```sh
nix run github:buntec/food-for-thought -- serve
nix profile add github:buntec/food-for-thought
```

Add a tag, branch or commit for a certain version, as in `github:buntec/food-for-thought/v0.4.0`. With the package in a
profile, [`fft service install`](deployment.md#native-service) runs the server in the background. Run it again after
`nix profile upgrade`. It refuses to run from a path in `/nix/store`, as that version can disappear.

The flake's `overlays.default` adds `pkgs.fft`, built with your Nixpkgs. That needs a Rust version which can build fft,
as in Nixpkgs 26.05 or later.

## Home Manager

A complete `flake.nix` for a standalone setup. Change the name, home directory, system and state version:

```nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    home-manager = {
      url = "github:nix-community/home-manager";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    fft = {
      url = "github:buntec/food-for-thought";
      # Optional. Builds fft with your Nixpkgs instead of the one it is tested with.
      inputs.nixpkgs.follows = "nixpkgs";
      inputs.home-manager.follows = "home-manager";
    };
  };

  outputs = { nixpkgs, home-manager, fft, ... }: {
    homeConfigurations.alice = home-manager.lib.homeManagerConfiguration {
      pkgs = nixpkgs.legacyPackages.x86_64-linux; # or aarch64-linux, aarch64-darwin, x86_64-darwin
      modules = [
        fft.homeModules.default
        {
          home = {
            username = "alice";
            homeDirectory = "/home/alice"; # /Users/alice on macOS
            stateVersion = "26.05";
          };
          programs.home-manager.enable = true;

          programs.fft = {
            enable = true;
            settings = {
              port = 3210;
              network.local_hosts = [ "wiki.example.org" ];
            };
            plugins = {
              # A file beside flake.nix. The name must match the one in the plugin.
              my-site = ./my-site.lua;
              # Or the text itself.
              short-titles = ''
                return {
                  api_version = 1,
                  name = "short-titles",
                  hosts = {},
                  transform = function(ctx, entry)
                    entry.title = string.sub(entry.title or "", 1, 80)
                    return entry
                  end,
                }
              '';
            };
            service = {
              enable = true;
              tailscale = true;
            };
          };
        }
      ];
    };
  };
}
```

Activate it with `home-manager switch --flake .#alice`, then open http://localhost:3210. If you use Home Manager as a
module of NixOS or nix-darwin, add `fft.homeModules.default` to `home-manager.sharedModules` or to a user's `imports`.

### Options

All are in `programs.fft`.

| Option | Contents |
| --- | --- |
| `enable` | Install the `fft` command and write the files below |
| `package` | Defaults to the flake's. Use `pkgs.fft` with the overlay |
| `settings` | [config.toml](configuration.md). Without any, the file stays yours to write |
| `plugins` | [Plugins](plugins.md) by name, as files or text |
| `service.enable` | Run the server in the background, from login |
| `service.tailscale` | Make the reader available over [Tailscale](remote-access.md#tailscale) |
| `configDir`, `dataDir` | Default to [fft's usual directories](configuration.md#config-file-and-directories), following `xdg.configHome` and `xdg.dataHome` on Linux |

Home Manager runs fft on the settings and loads the plugins while building. A mistake stops the build, and nothing
changes. This check is left out when you build for another kind of system.

Write plugin files as paths without quotes, such as `./my-site.lua`, so that Nix copies them. In a flake they must be in
its directory, and added to Git if it is a repository. A quoted path such as `"/home/alice/my-site.lua"` is refused, as
the build couldn't read it.

The `fft` command and the service always use the same directories. `--config-dir`, `--data-dir`, `FFT_CONFIG_DIR` and
`FFT_DATA_DIR` still override them for a single command.

### Files you can't edit

`config.toml` and the plugins of `programs.fft.plugins` are links to read-only files in the Nix store. Change them in your
Home Manager configuration. fft refuses to replace, update or remove symbolic links, even with `--overwrite`.
**Settings** → **Manage plugins…** shows which files are managed elsewhere.

You can turn a linked plugin that changes articles on or off in a feed's **Plugins…** dialog.
If it adds fields and runs exactly once on that feed, you can also
[fill in values for existing articles](getting-started.md#fill-in-values-for-existing-articles).
For a plugin that provides a feed, [subscribe from the command line](plugins.md#4-subscribe).

The directory itself stays writable. For other names, [install a file or URL in the reader](getting-started.md#install-a-plugin)
or use [`fft plugin install`](cli.md#install-update-or-remove-a-plugin). You can
[rank Hacker News stories](hackernews.md) without rebuilding. `fft plugin new`,
`fft plugin types` and your editor work as usual. To move a plugin to Home Manager, save its source
in your configuration first. Remove any assignments and run `fft plugin remove NAME` before activating
the configuration. Home Manager needs the destination to be free.

If you already deleted the file or put a link in its place, `fft plugin remove NAME --forget`
clears an unused install record without touching the link. This lets the linked plugin access
all hosts it declares, including after future rebuilds. Check the plugin before confirming.
Restore any assignments after activation.

### Passwords and other secrets

Everything in `settings` and `plugins` ends up in the Nix store, which every user of the machine can read, and which may be
copied to other machines. Never put secrets there.

fft keeps the password for [`password` listeners](configuration.md#listeners) as a hash in its data directory,
outside the Nix store. Set it once on each machine with
`fft set-password`, which asks for it, or from a file, for example of sops-nix or agenix:

```sh
fft set-password < /run/secrets/fft
```

Until then Home Manager warns, and the service keeps trying. It starts by itself within seconds after you set the password.
A plugin that needs a token should take it as an [option](plugin-api.md) of the feed, which fft stores in its database.

### The service

It behaves like the one of [`fft service install`](deployment.md#native-service), and has the same name. The table there shows
how to see its status and log. There can be only one of them:

- If `fft service install` was used before, activation stops and shows the command to remove that service. Your library
  and settings stay.
- `fft service install` and `fft service remove` refuse to touch the service of Home Manager.

A server that you started in a terminal is separate. Stop it first.

Home Manager restarts the service when the package, `settings` or other options of the service change. If you write
`config.toml` yourself, restart it after a change. On Linux:

```sh
systemctl --user restart fft
```

On macOS:

```sh
launchctl kickstart -k gui/$(id -u)/com.github.buntec.fft
```

On Linux, `loginctl enable-linger` keeps it running while you are logged out. To set environment variables such as a proxy, use
`systemd.user.services.fft.Service.Environment` or `launchd.agents.fft.config.EnvironmentVariables`.

## Upgrade

Read the [changelog](../CHANGELOG.md), then update the input and activate the result:

```sh
nix flake update fft
home-manager switch --flake .#alice
```

This restarts the service with the new version. If the database needs an upgrade, fft makes a
[backup](storage.md#backups-before-upgrades) first, in `backups` in the data directory. It keeps the last three.

## Go back

`home-manager switch --rollback` activates the previous generation. `home-manager generations` lists older ones with
their path, and running `activate` in that path returns to it. This brings back the earlier fft, settings and
plugins, but **not the database**. Home Manager never touches the data directory.

If the database hasn't changed between the versions, that is all. Otherwise the earlier fft doesn't start, leaves the
database alone and says `database schema 18 requires a newer fft`, for example. Either return to the newer version, or go
back to the backup from before the upgrade. **The second loses everything since then**, such as new feeds, articles and what
you read:

1. Stop the service, and any other fft. On Linux:

   ```sh
   systemctl --user stop fft
   ```

   On macOS:

   ```sh
   agent=gui/$(id -u)/com.github.buntec.fft
   launchctl bootout "$agent"
   while launchctl print "$agent" >/dev/null 2>&1; do sleep 1; done
   ```

   The last line waits until fft has finished, as it must not run during the next steps.
2. In the data directory, which `fft config` shows, move `fft.sqlite3`, `fft.sqlite3-wal` and `fft.sqlite3-shm` to another
   directory. The last two may not exist.
3. Copy the backup from before the upgrade, usually the one with the highest number in `backups`, to `fft.sqlite3`.
4. Activate the earlier generation if you haven't yet, and check with `fft list`.
5. Start the service unless the activation did. On Linux:

   ```sh
   systemctl --user start fft
   ```

   On macOS:

   ```sh
   launchctl print "gui/$(id -u)/com.github.buntec.fft" >/dev/null 2>&1 ||
     launchctl bootstrap gui/$(id -u) "$HOME/Library/LaunchAgents/com.github.buntec.fft.plist"
   ```

   Activating again may not be enough on macOS, as Home Manager can skip an agent whose file hasn't changed.
6. Open the reader and check that your feeds are there.

To keep the earlier version, pin the input to its tag or commit. Otherwise the next `nix flake update` upgrades again.

## Remove it

Turn off `service.enable` or `enable` and activate, which stops the service. Do this before you remove the module itself. The data directory stays, as do files that you added to the
config directory. Delete them yourself if you don't need your library any more.
