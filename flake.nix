{
  description = "Food for Thought (fft), a modern and extensible self-hosted feed reader";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    # Only for the checks.
    home-manager = {
      url = "github:nix-community/home-manager";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # The last release for Intel Macs. Nix fetches these two only there.
    nixpkgs-intel-mac.url = "github:NixOS/nixpkgs/nixpkgs-26.05-darwin";
    home-manager-intel-mac = {
      url = "github:nix-community/home-manager/release-26.05";
      inputs.nixpkgs.follows = "nixpkgs-intel-mac";
    };
  };

  outputs =
    { self, nixpkgs, ... }@inputs:
    let
      inherit (nixpkgs) lib;
      commit = self.rev or self.dirtyRev or "";
      inputsFor =
        system:
        if system == "x86_64-darwin" then
          {
            pkgs = import inputs.nixpkgs-intel-mac {
              inherit system;
              config.allowDeprecatedx86_64Darwin = true;
            };
            home-manager = inputs.home-manager-intel-mac;
          }
        else
          {
            pkgs = nixpkgs.legacyPackages.${system};
            inherit (inputs) home-manager;
          };
      forAllSystems =
        f:
        lib.genAttrs [ "aarch64-darwin" "aarch64-linux" "x86_64-darwin" "x86_64-linux" ] (
          system: f (inputsFor system)
        );
      build = pkgs: pkgs.callPackage ./nix/package.nix { inherit commit; };
    in
    {
      packages = forAllSystems (
        { pkgs, ... }: rec {
          fft = build pkgs;
          default = fft;
        }
      );

      # Builds with the nixpkgs it is applied to.
      overlays.default = final: _prev: { fft = build final; };

      homeModules = rec {
        fft =
          { pkgs, lib, ... }:
          {
            imports = [ ./nix/home-manager.nix ];
            programs.fft.package = lib.mkDefault self.packages.${pkgs.stdenv.hostPlatform.system}.fft;
          };
        default = fft;
      };

      checks = forAllSystems (
        { pkgs, home-manager }: import ./nix/checks.nix { inherit self pkgs home-manager; }
      );

      formatter = forAllSystems ({ pkgs, ... }: pkgs.nixfmt-tree);
    };
}
