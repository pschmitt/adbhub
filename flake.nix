{
  description = "adbhub - ADB device hub: TCP proxy, WebCodecs scrcpy UI, PWA remote apps, declaroid integration, and CLI/TUI";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    crane.url = "github:ipetkov/crane";
  };

  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
      crane,
    }:
    let
      eachSystem = flake-utils.lib.eachSystem [ "x86_64-linux" "aarch64-linux" ] (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          adbhub-web = pkgs.callPackage ./nix/web.nix { };
          adbhub = pkgs.callPackage ./nix/package.nix {
            craneLib = crane.mkLib pkgs;
            inherit adbhub-web;
          };
        in
        {
          packages = {
            default = adbhub;
            inherit adbhub adbhub-web;
          };

          apps.default = {
            type = "app";
            program = "${adbhub}/bin/adbhub";
          };

          checks = {
            inherit adbhub;
            nixfmt =
              pkgs.runCommand "adbhub-nixfmt"
                {
                  nativeBuildInputs = [ pkgs.nixfmt ];
                }
                ''
                  cd ${self}
                  nixfmt --check flake.nix nix/*.nix
                  touch $out
                '';
          };

          formatter = pkgs.nixfmt;

          devShells.default = pkgs.mkShell {
            packages = with pkgs; [
              cargo
              rustc
              rustfmt
              clippy
              nodejs
              android-tools
              scrcpy
              nixfmt
              statix
              deadnix
            ];
          };
        }
      );
    in
    eachSystem
    // {
      nixosModules.default = import ./nix/module.nix { inherit self; };

      hydraJobs = nixpkgs.lib.genAttrs [ "x86_64-linux" "aarch64-linux" ] (system: {
        packages = self.packages.${system};
        checks = self.checks.${system};
      });
    };
}
