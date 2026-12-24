{
  buildNpmPackage,
}:
buildNpmPackage {
  pname = "adbhub-web";
  version = "0.1.0";
  src = ../web;

  npmDepsHash = "sha256-qoXI4gxOtzHowNEU1Ttp1Wh0fCe8dNZ4Hwd4ZE3x3/U=";

  installPhase = ''
    runHook preInstall
    mkdir -p $out
    cp -r dist/. $out/
    runHook postInstall
  '';
}
