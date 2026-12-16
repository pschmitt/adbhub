# scrcpy-server built from source with one extra option, vd_touch_feedback.
#
# scrcpy creates every `new_display` virtual display on Android 13+ with
# VIRTUAL_DISPLAY_FLAG_TOUCH_FEEDBACK_DISABLED (NewDisplayCapture.java).
# ViewRootImpl#performHapticFeedback returns early for windows on such a
# display, so apps never vibrate for taps on a remote app and adbhub's
# vibration forwarding (docs/vibration.md) has nothing to forward. With
# `vd_touch_feedback=true` this build leaves that flag off; without the option
# it behaves like the stock server. The protocol version is the stock 5.0.1,
# so the hub's scrcpy_server_version stays unchanged.
#
# It uses scrcpy's own server/build_without_gradle.sh (javac against
# android.jar + aidl + d8). Android's build-tools exist for x86_64 only.
{
  lib,
  stdenvNoCC,
  fetchFromGitHub,
  androidenv,
  jdk17_headless,
}:
let
  version = "5.0.1";
  buildToolsVersion = "36.0.0";
  platformVersion = "36";
  sdk =
    (androidenv.composeAndroidPackages {
      buildToolsVersions = [ buildToolsVersion ];
      platformVersions = [ platformVersion ];
      includeEmulator = false;
      includeSystemImages = false;
      includeNDK = false;
    }).androidsdk;
in
stdenvNoCC.mkDerivation {
  pname = "scrcpy-server-adbhub";
  inherit version;

  src = fetchFromGitHub {
    owner = "Genymobile";
    repo = "scrcpy";
    tag = "v${version}";
    hash = "sha256-zms3jDqo8CgIyaAglw13dAF0OP7mCP18Z2nIWyq0Thg=";
  };

  nativeBuildInputs = [ jdk17_headless ];

  # New option vd_touch_feedback=true|false (default false: the stock flags).
  patches = [ ./scrcpy-server-vd-touch-feedback.patch ];

  postPatch = ''
    patchShebangs server/build_without_gradle.sh
  '';

  buildPhase = ''
    runHook preBuild
    export ANDROID_HOME=${sdk}/libexec/android-sdk
    export ANDROID_PLATFORM=${platformVersion}
    export ANDROID_BUILD_TOOLS=${buildToolsVersion}
    BUILD_DIR=$PWD/build ./server/build_without_gradle.sh
    runHook postBuild
  '';

  installPhase = ''
    runHook preInstall
    install -Dm644 build/scrcpy-server $out/share/scrcpy/scrcpy-server
    runHook postInstall
  '';

  meta = {
    description = "scrcpy-server with a vd_touch_feedback option for virtual displays";
    homepage = "https://github.com/Genymobile/scrcpy";
    license = lib.licenses.asl20;
    platforms = [ "x86_64-linux" ];
  };
}
