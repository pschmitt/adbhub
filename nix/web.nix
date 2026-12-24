{
  buildNpmPackage,
}:
buildNpmPackage {
  pname = "adbhub-web";
  version = "0.1.0";
  src = ../web;

  npmDepsHash = "sha256-KlUgsIfNAq2F9R6qASVplkYfoFNVRi0zT7bCrgjakTY=";

  installPhase = ''
    runHook preInstall
    mkdir -p $out
    cp -r dist/. $out/
    runHook postInstall
  '';
}
