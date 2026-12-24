{
  lib,
  runCommand,
  makeWrapper,
  installShellFiles,
  stdenv,
  scrcpy,
  android-tools,
  nmap,
  getent,
  nasm,
  cacert,
  craneLib,
  adbhub-web,
}:
let
  cargoToml = lib.importTOML ../Cargo.toml;
  inherit (cargoToml.package) version;

  normalizedContents =
    file:
    builtins.replaceStrings
      [ "name = \"adbhub\"\nversion = \"${version}\"" ]
      [ "name = \"adbhub\"\nversion = \"0.0.0\"" ]
      (builtins.readFile file);
  normalized = file: builtins.toFile (baseNameOf file) (normalizedContents file);
  depsLock = normalized ../Cargo.lock;

  common = {
    pname = "adbhub";
    inherit version src;
    strictDeps = true;
    cargoVendorDir = craneLib.vendorCargoDeps {
      cargoLockContents = normalizedContents ../Cargo.lock;
      # console-core (the Screen pane's viewer) is a git dependency: crane
      # fetches it with this hash instead of at evaluation time.
      outputHashes = {
        "git+https://github.com/pschmitt/console?rev=2baacee34a7a58b5630db060b9a93a2d91b2b5ed#2baacee34a7a58b5630db060b9a93a2d91b2b5ed" =
          "sha256-7OACBEZUs+vr0/faBich8oEH+kP/8+qXUoJKL3yZqKA=";
      };
    };
    cargoExtraArgs = "--locked";
  };

  # The OUI database of the scan's MAC vendors: just nmap's prefix list (no
  # runtime reference to nmap itself), fetched at build time, never at runtime.
  ouiFile = runCommand "adbhub-oui" { } ''
    cp ${nmap}/share/nmap/nmap-mac-prefixes $out
  '';

  depsSrc = runCommand "adbhub-deps-src" { } ''
    mkdir -p $out/src
    cp ${normalized ../Cargo.toml} $out/Cargo.toml
    cp ${depsLock} $out/Cargo.lock
    echo 'fn main() {}' > $out/src/main.rs
  '';

  deps = craneLib.buildDepsOnly (
    builtins.removeAttrs common [ "src" ]
    // {
      pname = "adbhub-deps";
      version = "0";
      dummySrc = depsSrc;
    }
  );

  src = lib.fileset.toSource {
    root = ./..;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../src
      ../tests/fixtures
      ../assets/logo.svg
      ../assets/badge.png
      ../assets/icon-192.png
      ../assets/icon-512.png
      ../assets/icon-maskable-512.png
      ../helper/adbhub-helper.apk
      ../helper/vibwatch.jar
    ];
  };
in
craneLib.buildPackage (
  common
  // {
    cargoArtifacts = deps;
    doCheck = true;

    # nasm: the bundled OpenH264 (screenshot frame decoding) builds its
    # assembly with it.
    nativeBuildInputs = [
      makeWrapper
      installShellFiles
      nasm
    ];

    # reqwest loads the system trust store when it creates a client, and the
    # sandbox has none.
    nativeCheckInputs = [ cacert ];

    # `adbhub connect`, `scrcpy` and `shell` need adb and scrcpy: bring them
    # along, behind whatever the caller has on PATH. `--adb`/`ADBHUB_ADB` and
    # `--scrcpy`/`ADBHUB_SCRCPY` still override. The daemon's scrcpy-server jar
    # comes from its config (`scrcpy_server_jar`), not from this PATH; the
    # bundled scrcpy brings its own matching server for the CLI.
    # `getent` reverse-resolves scanned addresses; `ADBHUB_OUI_FILE` is the MAC
    # vendor list (left alone when the caller sets its own).
    postInstall = ''
      wrapProgram $out/bin/adbhub \
        --suffix PATH : ${
          lib.makeBinPath (
            [
              scrcpy
              android-tools
            ]
            ++ lib.optional stdenv.hostPlatform.isLinux getent
          )
        } \
        --set-default ADBHUB_OUI_FILE ${ouiFile}

      # Dynamic completion: small registration scripts that call back into the
      # binary, so subcommands, flags and live device ids all complete.
      ${lib.optionalString (stdenv.buildPlatform.canExecute stdenv.hostPlatform) ''
        installShellCompletion --cmd adbhub \
          --bash <(COMPLETE=bash $out/bin/adbhub) \
          --zsh <(COMPLETE=zsh $out/bin/adbhub) \
          --fish <(COMPLETE=fish $out/bin/adbhub)
      ''}
    '';

    preBuild = ''
      mkdir -p web/dist
      cp -r ${adbhub-web}/. web/dist/
    '';

    meta = {
      description = "ADB device hub: TCP proxy, WebCodecs scrcpy UI, PWA remote apps, declaroid integration, and CLI/TUI";
      homepage = "https://github.com/pschmitt/adbhub";
      license = lib.licenses.gpl3Only;
      mainProgram = "adbhub";
    };
  }
)
