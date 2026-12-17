//! The readers against a real build (a trimmed F-Droid APK, see
//! `tests/fixtures/README.md`): aapt2 output with obfuscated resource paths
//! and an adaptive launcher icon, which the synthetic APKs of the other
//! tests are not.

use super::api::describe;
use super::bundle::{Kind, load, merge};
use super::select::DeviceProfile;
use super::zipfile::tests::build;

const BUBBLE: &[u8] = include_bytes!("../../tests/fixtures/org.woheller69.level_35.apk");

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("adbhub-real-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn reads_a_real_apk() {
    let dir = scratch("apk");
    let f = dir.join("bubble.apk");
    std::fs::write(&f, BUBBLE).unwrap();
    let pkgs = load(&f, "bubble.apk", &dir.join("s")).unwrap();
    assert_eq!(pkgs.len(), 1);
    let p = &pkgs[0];
    assert_eq!(p.kind, Kind::Apk);
    let i = &p.info;
    assert_eq!(i.package, "org.woheller69.level");
    assert_eq!(i.version_name.as_deref(), Some("3.5"));
    assert_eq!(i.version_code, Some(35));
    assert_eq!(
        i.label.as_deref(),
        Some("Bubble"),
        "the label is a string resource"
    );
    assert_eq!((i.min_sdk, i.target_sdk), (Some(15), Some(35)));
    let icon = p.icon.as_ref().expect("a launcher icon");
    assert_eq!(&icon[..8], b"\x89PNG\r\n\x1a\n", "{} bytes", icon.len());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_real_apk_in_a_bundle_is_the_base() {
    let dir = scratch("bundle");
    let split = super::manifest::tests::apk(
        "org.woheller69.level",
        Some("config.de"),
        (35, "3.5"),
        false,
    );
    let zip = build(&[
        ("base.apk", BUBBLE, false),
        ("split_config.de.apk", &split, true),
    ]);
    let f = dir.join("bubble.apks");
    std::fs::write(&f, zip).unwrap();
    let pkgs = merge(load(&f, "bubble.apks", &dir.join("s")).unwrap());
    assert_eq!(pkgs.len(), 1);
    let p = &pkgs[0];
    assert_eq!(p.kind, Kind::Apks);
    assert_eq!(p.parts.len(), 2);
    assert_eq!(p.info.label.as_deref(), Some("Bubble"));
    // Against a device: an update of 3.4, German.
    let profile = DeviceProfile {
        sdk: Some(34),
        abis: vec!["arm64-v8a".into()],
        density: Some(420),
        locales: vec!["de".into()],
    };
    let have = crate::apps::installed::Installed {
        version_code: Some(34),
        version_name: Some("3.4".into()),
    };
    let d = describe(p, Some(("p11", &profile, Some(&have))), None);
    let dev = d.device.unwrap();
    assert_eq!(dev.relation, crate::apps::installed::Relation::Update);
    assert_eq!(dev.plan.parts.len(), 2, "{:?}", dev.plan);
    assert!(dev.problems.is_empty(), "{:?}", dev.problems);
    let _ = std::fs::remove_dir_all(&dir);
}
