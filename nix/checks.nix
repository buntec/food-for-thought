{
  self,
  pkgs,
  home-manager,
}:

let
  inherit (pkgs) lib;
  inherit (pkgs.stdenv.hostPlatform) system isDarwin isLinux;

  homeDirectory = if isDarwin then "/Users/alice" else "/home/alice";
  home =
    settings:
    home-manager.lib.homeManagerConfiguration {
      inherit pkgs;
      modules = [
        self.homeModules.default
        {
          home = {
            username = "alice";
            inherit homeDirectory;
            stateVersion = "26.05";
          };
          programs.fft = lib.mkMerge [
            {
              enable = true;
              service.enable = lib.mkDefault true;
            }
            settings
          ];
        }
      ];
    };

  complete = home {
    settings = {
      log_level = "debug";
      listeners = [
        {
          bind = "127.0.0.1:3210";
          auth = "password";
          origin = "https://reader.example.org";
        }
      ];
      tailscale.allow = [ "partner@example.com" ];
      network.local_hosts = [ "wiki.example.org" ];
    };
    plugins = {
      topics = ../examples/plugins/topics.lua;
      # A file name that needs quotes.
      stories = "${pkgs.writeTextDir "my plugin.lua" (builtins.readFile ../examples/plugins/stories.lua)}/my plugin.lua";
      mute = builtins.readFile ../examples/plugins/mute.lua;
    };
    service.tailscale = true;
  };

  # Wrong values must fail before anything is activated.
  rejected =
    settings: message:
    pkgs.runCommand "fft-rejected"
      {
        failed = pkgs.testers.testBuildFailure (home settings).config.programs.fft.checkedFiles;
        inherit message;
      }
      ''
        grep -F -- "$message" $failed/testBuildFailure.log
        touch $out
      '';
  evaluates = settings: (builtins.tryEval (home settings).activationPackage.drvPath).success;
in
assert evaluates { };
assert !evaluates { settings.log_level = "loud"; };
assert !evaluates { plugins."my site" = ../examples/plugins/stories.lua; };
# A file that the build can't see.
assert !evaluates { plugins.stories = "/Users/alice/my plugin.lua"; };
{
  package = self.packages.${system}.fft;

  # The overlay builds the same package here, as it gets the same nixpkgs.
  overlay =
    assert (pkgs.extend self.overlays.default).fft.drvPath == self.packages.${system}.fft.drvPath;
    pkgs.emptyFile;

  home-manager = pkgs.runCommand "fft-home-manager" { } ''
    generation=${complete.activationPackage}
    config="$generation/home-files/${
      if isDarwin then "Library/Application Support/fft" else ".config/fft"
    }"
    diff ${../examples/plugins/stories.lua} "$config/plugins/stories.lua"
    diff ${../examples/plugins/topics.lua} "$config/plugins/topics.lua"
    diff ${../examples/plugins/mute.lua} "$config/plugins/mute.lua"
    grep -F 'allow = ["partner@example.com"]' "$config/config.toml"
    # Not set above, so left to fft.
    if grep port "$config/config.toml"; then exit 1; fi
    definition=$generation/${
      if isDarwin then
        "LaunchAgents/com.github.buntec.fft.plist"
      else
        "home-files/.config/systemd/user/fft.service"
    }
    grep -e '${self.packages.${system}.fft}/bin/fft.*--config-dir.*--data-dir.*serve.*--tailscale' "$definition"
    if grep -i password "$definition"; then exit 1; fi
    touch $out
  '';

  rejects-settings = rejected { settings.prot = 3210; } "unknown field `prot`";
  rejects-empty-settings = rejected { settings.listners = [ ]; } "unknown field `listners`";
  rejects-nested-settings = rejected {
    settings.network.local_host = [ ];
  } "unknown field `local_host`";
  rejects-listeners = rejected {
    settings.listeners = [
      {
        bind = "0.0.0.0:3210";
        auth = "local";
      }
    ];
  } "listener 0.0.0.0:3210";
  rejects-plugins = rejected { plugins.broken = "return {"; } "broken.lua:1";

  format = pkgs.runCommand "fft-nix-format" { nativeBuildInputs = [ pkgs.nixfmt ]; } ''
    nixfmt --check ${../flake.nix} ${./.}/*.nix
    touch $out
  '';
}
// lib.optionalAttrs isLinux {
  vm = import ./vm.nix { inherit self pkgs home; };
}
