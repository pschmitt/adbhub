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
  unzip,
  fetchurl,
}:
let
  # Shizuku's client library (Apache-2.0), for setting the helper up without
  # adb on devices that run Shizuku.
  shizukuVersion = "13.1.5";
  shizuku =
    lib.mapAttrsToList
      (
        name: hash:
        fetchurl {
          url = "https://repo1.maven.org/maven2/dev/rikka/shizuku/${name}/${shizukuVersion}/${name}-${shizukuVersion}.aar";
          inherit hash;
        }
      )
      {
        aidl = "sha256-M/5xkc3Wn8tm1kkmTzsMR6yy89Y0OvwFuY27/28iGWM=";
        api = "sha256-Te+b3kmO+GJmFML8XbmvR0nIbxb2wz4/VljTXnC6tZs=";
        provider = "sha256-sPGM2YEkZOwXHFPKyTqBn+QRcYo5ZcMR8B603iZTgbM=";
        shared = "sha256-RllkLJM5vgom6cZbuGSPetbY9KRl9VeZPMvHiAI4FjU=";
      };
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
  version = "12";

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
    unzip
    zip
  ];

  buildPhase = ''
    runHook preBuild
    mkdir -p classes dex libs
    for aar in ${toString shizuku}; do
      unzip -p "$aar" classes.jar > "libs/$(stripHash "$aar").jar"
    done
    javac --release 8 -nowarn -encoding UTF-8 \
      -classpath "${androidJar}:$(echo libs/*.jar | tr ' ' :)" -d classes $(find src -name '*.java' | sort)
    ${buildTools}/d8 --release --min-api 26 --lib ${androidJar} \
      --output dex $(find classes -name '*.class' | sort) libs/*.jar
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
