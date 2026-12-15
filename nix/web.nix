{
  buildNpmPackage,
}:
buildNpmPackage {
  pname = "adbhub-web";
  version = "0.1.0";
  src = ../web;

  npmDepsHash = "sha256-8U0UTr/cXArX+ZSPWtcBxx8CG3/JsAjcDkXXUA8PER4=";

  installPhase = ''
    runHook preInstall
    mkdir -p $out
    cp -r dist/. $out/
    runHook postInstall
  '';
}
