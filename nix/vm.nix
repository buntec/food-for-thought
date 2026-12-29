# Activates the module for a user without Home Manager's NixOS module, as that
# also covers conflicts, upgrades and going back.
{
  self,
  pkgs,
  home,
}:

let
  activation = settings: (home settings).activationPackage;
  plugins.stories = ../examples/plugins/stories.lua;
  first = activation {
    inherit plugins;
    settings.port = 3210;
  };
  second = activation {
    inherit plugins;
    settings.port = 3211;
  };
  password = activation {
    inherit plugins;
    settings.listeners = [
      {
        bind = "127.0.0.1:3212";
        auth = "password";
      }
    ];
  };
  off = activation { service.enable = false; };
in
pkgs.testers.runNixOSTest {
  name = "fft-home-manager";

  nodes.machine = {
    users.users.alice = {
      isNormalUser = true;
      linger = true;
    };
    # Stands for a copy installed without Home Manager.
    environment.systemPackages = [ self.packages.${pkgs.stdenv.hostPlatform.system}.fft ];
    nix.settings.substituters = pkgs.lib.mkForce [ ];
    virtualisation = {
      writableStore = true;
      memorySize = 2048;
      additionalPaths = [
        first
        second
        password
        off
      ];
    };
  };

  testScript = ''
    import json
    import re

    OTHER = "/run/current-system/sw/bin/fft"
    UNIT = "/home/alice/.config/systemd/user/fft.service"

    def alice(command, fail=False):
        command = f"su - alice -c 'export XDG_RUNTIME_DIR=/run/user/$UID; {command}' 2>&1"
        out = machine.fail(command) if fail else machine.succeed(command)
        print(out)
        return out

    def reader(port):
        "Opens the reader like a browser: the page, its script and the API."
        url = f"http://127.0.0.1:{port}"
        page = machine.wait_until_succeeds(f"curl -fsS {url}/", timeout=60)
        script = re.search(r'src="(/assets/[^"]+\.js)"', page)
        assert script, page
        machine.succeed(f"curl -fsS {url}{script[1]} | grep createElement > /dev/null")
        return json.loads(machine.succeed(f"curl -fsS {url}/api/folders"))

    machine.wait_for_unit("multi-user.target")
    machine.wait_until_succeeds("systemctl is-active user@1000.service")

    with subtest("refuses to replace the service of fft service install"):
        alice(f"{OTHER} service install")
        reader(8003)
        out = alice("HOME_MANAGER_BACKUP_EXT=old ${first}/activate", fail=True)
        assert "service remove" in out, out
        machine.succeed(f"grep -q /run/current-system/sw/bin/fft {UNIT}")
        reader(8003)
        alice(f"{OTHER} service remove")

    with subtest("starts the service"):
        alice("${first}/activate")
        reader(3210)
        machine.succeed("curl -fsS -H 'Origin: http://127.0.0.1:3210' --json '{\"name\":\"Kept\"}' http://127.0.0.1:3210/api/folders")

    with subtest("refuses a second service"):
        assert "programs.fft.service" in alice(f"{OTHER} service install", fail=True)
        assert "programs.fft.service" in alice(f"{OTHER} service remove", fail=True)
        alice("fft service install", fail=True)
        reader(3210)

    with subtest("uses the same directories for the command"):
        config = json.loads(alice("XDG_CONFIG_HOME=/tmp/a XDG_DATA_HOME=/tmp/b fft --json config"))
        assert config["config_file"] == "/home/alice/.config/fft/config.toml", config
        assert config["data_dir"] == "/home/alice/.local/share/fft", config
        assert config["port"] == 3210, config

    with subtest("adds plugins beside linked ones"):
        alice("fft plugin new mine")
        assert "Nix configuration" in alice("fft plugin new stories", fail=True)
        listed = {p["name"]: p["problems"] for p in json.loads(alice("fft --json plugin list"))}
        assert listed == {"mine": [], "stories": []}, listed

    with subtest("restarts after a change of the config"):
        alice("${second}/activate")
        assert "Kept" in str(reader(3211))
        machine.fail("curl -fsS http://127.0.0.1:3210/")

    with subtest("waits for the password"):
        assert "fft set-password" in alice("${password}/activate")
        machine.fail("curl -sS http://127.0.0.1:3212/")
        alice("echo a test password | fft set-password")
        machine.wait_until_succeeds("curl -fsS http://127.0.0.1:3212/", timeout=60)
        url = "http://127.0.0.1:3212/api/folders"
        assert machine.succeed(f"curl -sS -o /dev/null -w '%{{http_code}}' {url}") == "401"

    with subtest("goes back to the first generation"):
        alice("${first}/activate")
        assert "Kept" in str(reader(3210))

    with subtest("turns the service off and keeps the data"):
        alice("${off}/activate")
        machine.fail("curl -sS http://127.0.0.1:3210/")
        machine.fail(f"test -e {UNIT}")
        assert "runs from the Nix store" in alice("fft service install", fail=True)
        machine.succeed("test -s /home/alice/.local/share/fft/fft.sqlite3")
        machine.succeed("test -s /home/alice/.config/fft/plugins/mine.lua")
  '';
}
