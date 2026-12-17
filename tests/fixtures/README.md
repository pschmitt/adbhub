# Test fixtures

`org.woheller69.level_35.apk` is the F-Droid build of Bubble (org.woheller69.level
3.5, GPL-3.0-only, https://github.com/woheller69/Level) reduced to what the
APK reader needs: `AndroidManifest.xml`, `resources.arsc` and the small
`res/` files. The code, native libraries, fonts and large images were
removed, so it cannot be installed. It is a real aapt2/R8 build (obfuscated
resource paths, adaptive launcher icon), which the synthetic fixtures built
in the unit tests are not.

Used by `src/apk/real.rs`.
