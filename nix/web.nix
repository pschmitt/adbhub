{
  buildNpmPackage,
}:
buildNpmPackage {
  pname = "adbhub-web";
  version = "0.1.0";
  src = ../web;

  npmDepsHash = "sha256-8cnTDTkxPgS5svmeLKdO3ld3ccnWPNh52JqXKK87M5c=";

  installPhase = ''
    runHook preInstall
    mkdir -p $out
    cp -r dist/. $out/
    runHook postInstall
  '';
}
