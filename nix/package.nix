{
  lib,
  runCommand,
  makeWrapper,
  installShellFiles,
  stdenv,
  scrcpy,
  android-tools,
  nasm,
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
        "git+https://github.com/pschmitt/console?rev=3ab5a8b0842c1c2e3a353506ce7eb242a2703e52#3ab5a8b0842c1c2e3a353506ce7eb242a2703e52" =
          "sha256-WMF9OAJvN7e9ux3kb+oLByRUKy6pBHGsnr1ujvWaEeI=";
      };
    };
    cargoExtraArgs = "--locked";
  };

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
      ../assets/logo.svg
      ../assets/badge.png
      ../assets/icon-192.png
      ../assets/icon-512.png
      ../assets/icon-maskable-512.png
      ../helper/adbhub-helper.apk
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

    # `adbhub connect`, `scrcpy` and `shell` need adb and scrcpy: bring them
    # along, behind whatever the caller has on PATH. `--adb`/`ADBHUB_ADB` and
    # `--scrcpy`/`ADBHUB_SCRCPY` still override. The daemon's scrcpy-server jar
    # comes from its config (`scrcpy_server_jar`), not from this PATH; the
    # bundled scrcpy brings its own matching server for the CLI.
    postInstall = ''
      wrapProgram $out/bin/adbhub \
        --suffix PATH : ${
          lib.makeBinPath [
            scrcpy
            android-tools
          ]
        }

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
