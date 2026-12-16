# The patched scrcpy-server (see scrcpy-server.nix), installed from the jar
# committed as helper/scrcpy-server (`nix run .#update-helper`). It is a plain
# dex jar, so this works on every system and needs no Android SDK.
{ lib, runCommand }:
runCommand "scrcpy-server-adbhub-5.0.1"
  {
    version = "5.0.1";
    meta = {
      description = "scrcpy-server with a vd_touch_feedback option for virtual displays";
      homepage = "https://github.com/Genymobile/scrcpy";
      license = lib.licenses.asl20;
    };
  }
  ''
    install -Dm644 ${../helper/scrcpy-server} $out/share/scrcpy/scrcpy-server
  ''
