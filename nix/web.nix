{
  buildNpmPackage,
}:
buildNpmPackage {
  pname = "adbhub-web";
  version = "0.1.0";
  src = ../web;

  npmDepsHash = "sha256-7EYaAR5wX2cz4ijNIv00R5QKsOQh8WPq37ljVAZ1ZhY=";

  installPhase = ''
    runHook preInstall
    mkdir -p $out
    cp -r dist/. $out/
    runHook postInstall
  '';
}
