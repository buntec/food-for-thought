# Home Manager module. docs/nix.md explains it for users.
# The flake sets the default package. Without the flake, set programs.fft.package.
{
  config,
  lib,
  pkgs,
  ...
}:

let
  inherit (lib) mkOption types;
  inherit (pkgs.stdenv.hostPlatform) isDarwin;

  cfg = config.programs.fft;
  toml = pkgs.formats.toml { };
  home = config.home.homeDirectory;

  # Leave out options that aren't set, so that fft's own defaults apply. Keep
  # everything else, even if empty, so that fft can reject unknown names.
  omitUnset =
    names:
    lib.filterAttrs (
      name: value: !(lib.elem name names && (value == null || value == [ ] || value == { }))
    );
  settings = omitUnset [ "port" "log_level" "listeners" "tailscale" "network" ] (
    cfg.settings
    // {
      listeners = map (omitUnset [
        "origin"
        "identity"
      ]) cfg.settings.listeners;
      tailscale = omitUnset [ "allow" ] cfg.settings.tailscale;
      network = omitUnset [ "local_hosts" ] cfg.settings.network;
    }
  );
  configFile = toml.generate "fft-config.toml" settings;

  # A plain string with an absolute path names a file that the build can't see.
  isHostPath = plugin: lib.isString plugin && lib.hasPrefix "/" plugin && !builtins.hasContext plugin;
  pluginFile = types.addCheck types.path (plugin: !isHostPath plugin);
  pluginFiles = lib.mapAttrs (
    name: plugin:
    if lib.isPath plugin then
      # Also allows file names that the store doesn't.
      builtins.path {
        path = plugin;
        name = "${name}.lua";
      }
    else if pluginFile.check plugin then
      "${plugin}"
    else
      pkgs.writeText "${name}.lua" plugin
  ) cfg.plugins;

  # The files to link. Building them fails if fft doesn't accept them.
  files =
    pkgs.runCommand "fft-config"
      {
        nativeBuildInputs = [ pkgs.buildPackages.jq ];
        # Checking isn't possible when building for another system.
        check = pkgs.stdenv.buildPlatform.canExecute pkgs.stdenv.hostPlatform;
      }
      ''
        mkdir -p $out/plugins
        ${lib.optionalString (settings != { }) "cp ${configFile} $out/config.toml"}
        ${lib.concatStrings (
          lib.mapAttrsToList (name: file: ''
            cp ${lib.escapeShellArg "${file}"} $out/plugins/${lib.escapeShellArg name}.lua
          '') pluginFiles
        )}
        if [[ -n $check ]]; then
          fft() { ${lib.getExe cfg.package} --config-dir $out --data-dir "$TMPDIR/data" "$@"; }
          fft config
          fft --json plugin list > plugins.json
          if ! jq -e 'all(.problems == [])' plugins.json > /dev/null; then
            echo "programs.fft.plugins has problems:" >&2
            jq -r '.[].problems[]' plugins.json >&2
            exit 1
          fi
        fi
      '';

  # The command finds the same directories as the service, whatever the XDG
  # variables of the shell say. --config-dir, --data-dir and FFT_* still win.
  finalPackage = pkgs.symlinkJoin {
    name = "fft-home-manager-${lib.getVersion cfg.package}";
    paths = [ cfg.package ];
    nativeBuildInputs = [ pkgs.buildPackages.makeBinaryWrapper ];
    postBuild = ''
      rm $out/bin/fft
      makeWrapper ${lib.getExe cfg.package} $out/bin/fft \
        --set-default FFT_CONFIG_DIR ${lib.escapeShellArg cfg.configDir} \
        --set-default FFT_DATA_DIR ${lib.escapeShellArg cfg.dataDir}
    '';
    meta.mainProgram = "fft";
  };

  # Keep the definitions below in line with src/service.rs. They have the same
  # names as those of `fft service install`, so there can only ever be one.
  label = "com.github.buntec.fft";
  directories = [
    "--config-dir"
    cfg.configDir
    "--data-dir"
    cfg.dataDir
  ];
  command = [
    (lib.getExe cfg.package)
  ]
  ++ directories
  ++ [ "serve" ]
  ++ lib.optional cfg.service.tailscale "--tailscale";
  systemdQuote =
    arg: ''"${lib.replaceStrings [ "\\" "\"" "%" "$" ] [ "\\\\" "\\\"" "%%" "$$" ] arg}"'';

  definition =
    if isDarwin then
      "${home}/Library/LaunchAgents/${label}.plist"
    else
      "${config.xdg.configHome}/systemd/user/fft.service";
in
{
  options.programs.fft = {
    enable = lib.mkEnableOption "Food for Thought (fft), a self-hosted feed reader";

    package = lib.mkPackageOption pkgs "fft" { };

    finalPackage = mkOption {
      type = types.package;
      readOnly = true;
      description = "The installed package, which uses `configDir` and `dataDir`.";
    };

    checkedFiles = mkOption {
      type = types.package;
      internal = true;
      readOnly = true;
      description = "The files to link, for tests of the check.";
    };

    configDir = mkOption {
      type = types.str;
      default =
        if isDarwin then "${home}/Library/Application Support/fft" else "${config.xdg.configHome}/fft";
      defaultText = lib.literalMD ''
        `~/Library/Application Support/fft` on macOS, otherwise `''${config.xdg.configHome}/fft`
      '';
      description = "Absolute path of the directory for config.toml and plugins, in the home directory.";
    };

    dataDir = mkOption {
      type = types.str;
      default =
        if isDarwin then "${home}/Library/Application Support/fft" else "${config.xdg.dataHome}/fft";
      defaultText = lib.literalMD ''
        `~/Library/Application Support/fft` on macOS, otherwise `''${config.xdg.dataHome}/fft`
      '';
      description = ''
        Absolute path of the directory for the database, its backups and the password hash.
        It must be on a local disk. Home Manager never writes to it.
      '';
    };

    settings = mkOption {
      default = { };
      example = lib.literalExpression ''
        {
          port = 3210;
          network.local_hosts = [ "wiki.example.org" ];
        }
      '';
      description = ''
        Contents of config.toml, checked by fft when building. Without any, Home Manager leaves
        the file to you. It ends up in the Nix store, which every user of the machine can read.
      '';
      type = types.submodule {
        freeformType = toml.type;
        options = {
          port = mkOption {
            type = types.nullOr types.port;
            default = null;
            description = "Port on 127.0.0.1 and the tailnet, 8003 if null. Not used with `listeners`.";
          };
          log_level = mkOption {
            type = types.nullOr (
              types.enum [
                "off"
                "error"
                "warn"
                "info"
                "debug"
                "trace"
              ]
            );
            default = null;
            description = "How much the server logs, info if null.";
          };
          listeners = mkOption {
            default = [ ];
            description = "Addresses to listen on instead of 127.0.0.1 and `port`.";
            type = types.listOf (
              types.submodule {
                freeformType = toml.type;
                options = {
                  bind = mkOption {
                    type = types.str;
                    example = "127.0.0.1:3001";
                    description = "IP address and port.";
                  };
                  auth = mkOption {
                    type = types.enum [
                      "local"
                      "password"
                      "proxy"
                    ];
                    description = "Who may use it. `password` needs `fft set-password`.";
                  };
                  origin = mkOption {
                    type = types.nullOr types.str;
                    default = null;
                    example = "https://reader.example.org";
                    description = "The exact origin in the browser, if it isn't the bound address.";
                  };
                  identity = mkOption {
                    type = types.nullOr types.str;
                    default = null;
                    description = "The only user to let in with `proxy`.";
                  };
                };
              }
            );
          };
          tailscale.allow = mkOption {
            type = types.listOf types.str;
            default = [ ];
            example = [ "partner@example.com" ];
            description = "Tailscale logins to let in besides the owner of this machine.";
          };
          network.local_hosts = mkOption {
            type = types.listOf types.str;
            default = [ ];
            example = [ "wiki.example.org" ];
            description = "Hosts on this machine or network that feeds, plugins and redirects may use.";
          };
        };
      };
    };

    plugins = mkOption {
      type = types.attrsOf (types.either pluginFile types.lines);
      default = { };
      example = lib.literalExpression ''
        {
          my-site = ./my-site.lua;
        }
      '';
      description = ''
        Luau plugins by name, as files or text. Write a file as a path without quotes, such as
        `./my-site.lua`, so that Nix copies it. fft checks when building that they load. You can
        still add others to the plugins directory yourself. These end up in the Nix store, which
        every user of the machine can read, so pass secrets as options of the feed instead.
      '';
    };

    service = {
      enable = lib.mkEnableOption "the background server, with systemd on Linux and launchd on macOS";
      tailscale = mkOption {
        type = types.bool;
        default = false;
        description = "Whether to make the reader available to your devices over Tailscale.";
      };
    };
  };

  config = lib.mkMerge [
    # Not only while enabled, as it also covers turning the service off.
    (lib.mkIf isDarwin {
      # On macOS before 26, Home Manager 26.05 fails to stop agents, and later versions
      # wait only a second. fft can take five to finish its requests. Until launchd has
      # unloaded it, the new agent can't start. So stop it here, as src/service.rs does.
      home.activation.fftServiceStop =
        lib.hm.dag.entryBetween [ "setupLaunchAgents" ] [ "linkGeneration" ]
          ''
            fftStop() {
              local installed=${lib.escapeShellArg definition}
              local new="$newGenPath/LaunchAgents/${label}.plist"
              local old="''${oldGenPath:-}/LaunchAgents/${label}.plist"
              local agent="gui/$UID/${label}"
              # Only if Home Manager is about to replace or remove it.
              if [[ ! -f $installed ]] || cmp -s "$new" "$installed"; then return 0; fi
              if [[ ! -e $new ]] && ! cmp -s "$old" "$installed"; then return 0; fi
              if ! /bin/launchctl print "$agent" > /dev/null 2>&1; then return 0; fi
              run /bin/launchctl bootout "$agent" || true
              if [[ -v DRY_RUN ]]; then return 0; fi
              local attempt
              for ((attempt = 0; attempt < 250; attempt++)); do
                if ! /bin/launchctl print "$agent" > /dev/null 2>&1; then return 0; fi
                sleep 0.1
              done
              errorEcho "The fft service doesn't stop. Run 'launchctl bootout $agent', then activate again."
              return 1
            }
            fftStop
          '';
    })

    (lib.mkIf cfg.enable (
      lib.mkMerge [
        {
          assertions = [
            {
              assertion = lib.all (name: builtins.match "[A-Za-z0-9][A-Za-z0-9_-]{0,63}" name != null) (
                lib.attrNames cfg.plugins
              );
              message = "programs.fft.plugins: use names of 1 to 64 ASCII letters, digits, - or _, starting with a letter or digit, without .lua";
            }
            {
              assertion = !lib.any isHostPath (lib.attrValues cfg.plugins);
              message = "programs.fft.plugins: ${
                lib.concatStringsSep ", " (lib.attrNames (lib.filterAttrs (_: isHostPath) cfg.plugins))
              } is a string with a path. Use a path without quotes, such as ./my-site.lua, so that Nix copies the file";
            }
            {
              assertion = lib.hasPrefix "/" cfg.configDir && lib.hasPrefix "/" cfg.dataDir;
              message = "programs.fft: configDir and dataDir must be absolute paths";
            }
          ];
          programs.fft = {
            inherit finalPackage;
            checkedFiles = files;
          };
          home.packages = [ finalPackage ];
          # Link single files, so that fft and the user can add others beside them.
          home.file =
            lib.optionalAttrs (settings != { }) {
              "${cfg.configDir}/config.toml".source = "${files}/config.toml";
            }
            // lib.mapAttrs' (
              name: _:
              lib.nameValuePair "${cfg.configDir}/plugins/${name}.lua" {
                source = "${files}/plugins/${name}.lua";
              }
            ) cfg.plugins;
        }

        (lib.mkIf cfg.service.enable {
          # Home Manager would replace a launchd agent without asking, and so
          # would `home-manager switch -b` with a systemd unit.
          home.activation.fftServiceConflict = lib.hm.dag.entryBefore [ "checkLinkTargets" ] ''
            fftDefinition=${lib.escapeShellArg definition}
            if [[ -f $fftDefinition && ! -L $fftDefinition ]] \
                && head -n 1 "$fftDefinition" | grep -q 'Generated by fft service install'; then
              errorEcho "fft already runs in the background, set up by 'fft service install'."
              errorEcho "Remove that service, which keeps your library and settings, then activate again:"
              errorEcho "  ${lib.getExe cfg.package} service remove"
              exit 1
            fi
          '';

          # launchd would write to whatever the log links to. Stop before anything changes.
          home.activation.fftServiceLog = lib.mkIf isDarwin (
            lib.hm.dag.entryBetween
              [ "linkGeneration" "installPackages" "setupLaunchAgents" ]
              [ "writeBoundary" ]
              ''
                if [[ ! -v DRY_RUN ]] && ! ${lib.getExe cfg.package} service prepare-log; then
                  errorEcho "The fft service can't use its log. Move that file away, then activate again."
                  exit 1
                fi
              ''
          );

          # Only a warning, as the command to set the password may come with this very generation.
          home.activation.fftServiceCheck =
            lib.hm.dag.entryBetween [ "reloadSystemd" "setupLaunchAgents" ] [ "linkGeneration" ]
              ''
                if [[ ! -v DRY_RUN ]] && ! ${
                  lib.escapeShellArgs ([ (lib.getExe cfg.package) ] ++ directories)
                } service check; then
                  warnEcho "The fft service can't start until this is fixed. It then starts by itself."
                fi
              '';

          systemd.user.services = lib.mkIf (!isDarwin) {
            fft = {
              Unit = {
                Description = "food-for-thought";
                # fft reads its config at startup, and plugins when it uses them.
                X-Restart-Triggers = [ "${configFile}" ];
              };
              Service = {
                ExecStart = lib.concatMapStringsSep " " systemdQuote command;
                Restart = "on-failure";
                RestartSec = 5;
              };
              Install.WantedBy = [ "default.target" ];
            };
          };

          launchd.agents = lib.mkIf isDarwin {
            fft = {
              enable = true;
              config = {
                Label = label;
                ProgramArguments = command;
                # fft doesn't read this. A change makes Home Manager restart the agent.
                EnvironmentVariables.FFT_RESTART_TRIGGER = "${configFile}";
                StandardErrorPath = "${home}/Library/Logs/fft.log";
                Umask = 63; # 077
                RunAtLoad = true;
                KeepAlive.SuccessfulExit = false;
              };
            };
          };
        })
      ]
    ))
  ];
}
