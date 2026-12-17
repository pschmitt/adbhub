# VibWatch, TaskWatch and PkgWatch (helper/vibwatch/): the programs adbhub runs
# with app_process on a device to learn when it vibrates, when an app's task
# changes and when a package is installed, removed or updated. They use
# reflection only, so javac needs nothing but android.jar, and d8 turns the
# classes into a dex jar.
#
# Like the helper APK it builds on x86_64 only (Android's build-tools) and the
# result is committed as helper/vibwatch.jar (`nix run .#update-helper`); the
# check `vibwatch-up-to-date` fails when its classes.dex no longer matches the
# sources. The build is reproducible (d8 and zip with fixed timestamps).
{
  lib,
  stdenvNoCC,
  androidenv,
  jdk17_headless,
  zip,
}:
let
  buildToolsVersion = "34.0.0";
  platformVersion = "34";
  sdk =
    (androidenv.composeAndroidPackages {
      buildToolsVersions = [ buildToolsVersion ];
      platformVersions = [ platformVersion ];
      includeEmulator = false;
      includeSystemImages = false;
      includeNDK = false;
    }).androidsdk;
  sdkRoot = "${sdk}/libexec/android-sdk";
  buildTools = "${sdkRoot}/build-tools/${buildToolsVersion}";
  androidJar = "${sdkRoot}/platforms/android-${platformVersion}/android.jar";
in
stdenvNoCC.mkDerivation {
  pname = "adbhub-vibwatch";
  version = "1";

  src = lib.fileset.toSource {
    root = ../helper/vibwatch;
    fileset = lib.fileset.unions [
      ../helper/vibwatch/src
      ../helper/vibwatch/stubs
    ];
  };

  nativeBuildInputs = [
    jdk17_headless
    zip
  ];

  buildPhase = ''
    runHook preBuild
    mkdir -p classes dex
    # stubs/ holds compile-time stand-ins for hidden framework classes: they are
    # on the class path of javac but not in the dex (the framework's own is used).
    javac --release 8 -nowarn -encoding UTF-8 \
      -classpath ${androidJar} -d classes \
      $(find src stubs -name '*.java' | sort)
    ${buildTools}/d8 --release --min-api 26 --lib ${androidJar} \
      --classpath classes --output dex $(find classes/dev -name '*.class' | sort)
    touch -d @0 dex/classes.dex
    (cd dex && zip -X -q ../vibwatch.jar classes.dex)
    runHook postBuild
  '';

  installPhase = ''
    runHook preInstall
    install -Dm644 vibwatch.jar $out/vibwatch.jar
    runHook postInstall
  '';

  meta = {
    description = "adbhub's on-device vibration watcher (a dex jar for app_process)";
    license = lib.licenses.gpl3Only;
    platforms = [ "x86_64-linux" ];
  };
}
