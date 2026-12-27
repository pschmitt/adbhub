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
          inherit (pkgs) lib;
          isX86 = system == "x86_64-linux";
          # Only for the helper APK: the Android SDK is unfree and needs its
          # license accepted.
          pkgsAndroid = import nixpkgs {
            inherit system;
            config = {
              android_sdk.accept_license = true;
              allowUnfree = true;
            };
          };
          adbhub-helper = pkgsAndroid.callPackage ./nix/helper.nix { };
          adbhub-vibwatch = pkgsAndroid.callPackage ./nix/vibwatch.nix { };
          scrcpy-server-from-source = pkgsAndroid.callPackage ./nix/scrcpy-server.nix { };
          scrcpy-server = pkgs.callPackage ./nix/scrcpy-server-prebuilt.nix { };
          adbhub-web = pkgs.callPackage ./nix/web.nix { };
          adbhub = pkgs.callPackage ./nix/package.nix {
            craneLib = crane.mkLib pkgs;
            inherit adbhub-web;
          };
          # Build the helper APK and sign it with the permanent key (from rbw,
          # or CI's secrets) into the checkout.
          updateHelperApk = pkgs.writeShellScript "adbhub-update-helper-apk" ''
            set -euo pipefail
            APKSIGNER=${pkgs.apksigner}/bin/apksigner scripts/sign-helper.sh \
              ${adbhub-helper}/adbhub-helper.apk helper/adbhub-helper.apk
          '';
        in
        {
          packages = {
            default = adbhub;
            inherit adbhub adbhub-web scrcpy-server;
          }
          // lib.optionalAttrs isX86 { inherit adbhub-helper adbhub-vibwatch scrcpy-server-from-source; };

          apps = {
            default = {
              type = "app";
              program = "${adbhub}/bin/adbhub";
            };
          }
          // lib.optionalAttrs isX86 {
            # Rebuild helper/adbhub-helper.apk, helper/vibwatch.jar and
            # helper/scrcpy-server from
            # helper/ (run in the checkout).
            update-helper = {
              type = "app";
              program = toString (
                pkgs.writeShellScript "adbhub-update-helper" ''
                  set -euo pipefail
                  ${updateHelperApk}
                  install -m644 ${adbhub-vibwatch}/vibwatch.jar helper/vibwatch.jar
                  echo "updated helper/vibwatch.jar"
                  install -m644 ${scrcpy-server-from-source}/share/scrcpy/scrcpy-server helper/scrcpy-server
                  echo "updated helper/scrcpy-server"
                ''
              );
            };
            # Only the APK (CI, on pull requests).
            update-helper-apk = {
              type = "app";
              program = toString updateHelperApk;
            };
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
          }
          // lib.optionalAttrs isX86 {
            # The committed helper APK must carry the code, manifest and
            # resources (the icon) built from helper/, and the signature of
            # the permanent key (helper/signer.sha256).
            helper-up-to-date =
              pkgs.runCommand "adbhub-helper-up-to-date"
                {
                  nativeBuildInputs = [
                    pkgs.unzip
                    pkgs.apksigner
                  ];
                }
                ''
                  built=${adbhub-helper}/adbhub-helper.apk
                  committed=${./helper/adbhub-helper.apk}
                  signer=$(apksigner verify --print-certs "$committed" |
                    sed -n 's/^.*certificate SHA-256 digest: \([0-9a-f]*\)$/\1/p' | sort -u)
                  if [ "$signer" != "$(cat ${./helper/signer.sha256})" ]; then
                    echo "helper/adbhub-helper.apk is not signed with the permanent key: run nix run .#update-helper" >&2
                    exit 1
                  fi
                  files() { unzip -Z1 "$1" | grep -v '^META-INF/' | sort; }
                  if [ "$(files "$committed")" != "$(files "$built")" ]; then
                    echo "helper/adbhub-helper.apk is stale (its file list): run nix run .#update-helper" >&2
                    exit 1
                  fi
                  for f in $(files "$built"); do
                    if ! cmp -s <(unzip -p "$committed" "$f") <(unzip -p "$built" "$f"); then
                      echo "helper/adbhub-helper.apk is stale ($f): run nix run .#update-helper" >&2
                      exit 1
                    fi
                  done
                  touch $out
                '';
            # Same for the vibration watcher's jar (its dex only).
            vibwatch-up-to-date =
              pkgs.runCommand "adbhub-vibwatch-up-to-date"
                {
                  nativeBuildInputs = [ pkgs.unzip ];
                }
                ''
                  if ! cmp -s <(unzip -p ${./helper/vibwatch.jar} classes.dex) \
                              <(unzip -p ${adbhub-vibwatch}/vibwatch.jar classes.dex); then
                    echo "helper/vibwatch.jar is stale: run nix run .#update-helper" >&2
                    exit 1
                  fi
                  touch $out
                '';
            # And for the patched scrcpy-server (its dex only).
            scrcpy-server-up-to-date =
              pkgs.runCommand "adbhub-scrcpy-server-up-to-date"
                {
                  nativeBuildInputs = [ pkgs.unzip ];
                }
                ''
                  if ! cmp -s <(unzip -p ${./helper/scrcpy-server} classes.dex) \
                              <(unzip -p ${scrcpy-server-from-source}/share/scrcpy/scrcpy-server classes.dex); then
                    echo "helper/scrcpy-server is stale: run nix run .#update-helper" >&2
                    exit 1
                  fi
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
