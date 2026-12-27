# The adbhub helper APK (helper/): a notification listener that adbhub
# installs on each device, plus the Apps class adbhub runs with app_process.
#
# Android's build-tools exist for x86_64 only, so this builds there and the
# result is committed as helper/adbhub-helper.apk (`nix run .#update-helper`).
# The check `helper-up-to-date` fails when the committed APK's code or
# manifest no longer match the sources, or when it is not signed with the
# permanent key. This build is unsigned: scripts/sign-helper.sh signs it
# outside the sandbox, where the key is.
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
  pname = "adbhub-helper";
  version = "5";

  src = lib.fileset.toSource {
    root = ../helper;
    fileset = lib.fileset.unions [
      ../helper/AndroidManifest.xml
      ../helper/res
      ../helper/src
    ];
  };

  nativeBuildInputs = [
    jdk17_headless
    zip
  ];

  buildPhase = ''
    runHook preBuild
    mkdir -p classes dex
    javac --release 8 -nowarn -encoding UTF-8 \
      -classpath ${androidJar} -d classes $(find src -name '*.java' | sort)
    ${buildTools}/d8 --release --min-api 26 --lib ${androidJar} \
      --output dex $(find classes -name '*.class' | sort)
    ${buildTools}/aapt2 compile --dir res -o res.zip
    ${buildTools}/aapt2 link -o unsigned.apk \
      --manifest AndroidManifest.xml -I ${androidJar} \
      -R res.zip --auto-add-overlay
    (cd dex && zip -X -q ../unsigned.apk classes.dex)
    ${buildTools}/zipalign -p -f 4 unsigned.apk adbhub-helper.apk
    runHook postBuild
  '';

  installPhase = ''
    runHook preInstall
    install -Dm644 adbhub-helper.apk $out/adbhub-helper.apk
    runHook postInstall
  '';

  meta = {
    description = "adbhub's on-device helper: notification listener and app lister";
    license = lib.licenses.gpl3Only;
    platforms = [ "x86_64-linux" ];
  };
}
