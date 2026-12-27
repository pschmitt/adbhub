//! The on-device helper (helper/): one APK that adbhub both runs with
//! `app_process` (the `Apps` lister) and installs as an app (the
//! notification listener, which also serves the app list with icons). Installing and granting work over adb without
//! root: the shell user may `pm install` and `cmd notification allow_listener`.

use anyhow::{Result, bail};
use sha2::{Digest, Sha256};
use tracing::info;

use crate::adb::AdbClient;

/// Built from helper/ by `nix run .#update-helper`.
pub const HELPER_APK: &[u8] = include_bytes!("../helper/adbhub-helper.apk");
pub const HELPER_PKG: &str = "dev.pschmitt.adbhub.helper";
/// Class run with `app_process` to list launchable apps.
pub const APPS_CLASS: &str = "dev.pschmitt.adbhub.helper.Apps";
/// Where the APK is pushed for `app_process` and for installing.
pub const REMOTE_APK: &str = "/data/local/tmp/adbhub-helper.apk";
const LISTENER: &str = "dev.pschmitt.adbhub.helper/dev.pschmitt.adbhub.helper.Listener";
/// Abstract socket the listener streams events on.
pub const NOTIFY_SOCKET: &str = "localabstract:adbhub-notify";
/// Abstract socket the helper streams package change events on.
pub const PKGS_SOCKET: &str = "localabstract:adbhub-pkgs";
/// Abstract socket the listener serves the app list (with icons) on.
pub const APPS_SOCKET: &str = "localabstract:adbhub-apps";

fn helper_sha256() -> String {
    Sha256::digest(HELPER_APK)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Whether the helper app sees every installed package, so that it gets the
/// package broadcasts of all of them: from Android 11 (API 30) that takes the
/// install-time permission `QUERY_ALL_PACKAGES`, which the manifest requests
/// and a sideloaded app is granted automatically. Checked rather than assumed.
pub async fn sees_all_packages(adb: &AdbClient, serial: &str) -> Result<bool> {
    let sdk = adb.shell(serial, "getprop ro.build.version.sdk").await?;
    if sdk.trim().parse::<u32>().is_ok_and(|n| n < 30) {
        return Ok(true);
    }
    let out = adb
        .shell(
            serial,
            &format!("dumpsys package {HELPER_PKG} 2>/dev/null | grep QUERY_ALL_PACKAGES"),
        )
        .await?;
    Ok(query_all_packages_granted(&out))
}

/// Whether `dumpsys package` output says `QUERY_ALL_PACKAGES: granted=true`.
pub fn query_all_packages_granted(out: &str) -> bool {
    out.lines().any(|l| {
        let l = l.trim();
        l.starts_with("android.permission.QUERY_ALL_PACKAGES:") && l.contains("granted=true")
    })
}

/// Installs (or updates) the helper app on `serial` and grants its
/// notification listener access. A helper signed with another key (those from
/// before the permanent key, `helper/signer.sha256`) is uninstalled first.
pub async fn ensure_installed(adb: &AdbClient, serial: &str) -> Result<()> {
    let paths = adb.shell(serial, &format!("pm path {HELPER_PKG}")).await?;
    let installed = paths
        .lines()
        .find_map(|l| l.trim().strip_prefix("package:").map(str::to_owned));
    let current = match &installed {
        Some(path) => adb
            .shell(serial, &format!("sha256sum '{path}' 2>/dev/null"))
            .await?
            .split_whitespace()
            .next()
            .map(str::to_owned),
        None => None,
    };

    if current.as_deref() != Some(helper_sha256().as_str()) {
        adb.push_bytes(serial, REMOTE_APK, HELPER_APK).await?;
        let mut out = adb
            .shell(serial, &format!("pm install -r {REMOTE_APK} 2>&1"))
            .await?;
        if !out.contains("Success")
            && (out.contains("UPDATE_INCOMPATIBLE") || out.contains("signatures do not match"))
        {
            adb.shell(serial, &format!("pm uninstall {HELPER_PKG} 2>&1"))
                .await?;
            out = adb
                .shell(serial, &format!("pm install {REMOTE_APK} 2>&1"))
                .await?;
        }
        if !out.contains("Success") {
            bail!("installing the helper failed: {}", out.trim());
        }
        info!(%serial, "installed the adbhub helper");
    }

    let out = adb
        .shell(
            serial,
            &format!("cmd notification allow_listener {LISTENER} 2>&1"),
        )
        .await?;
    if !out.trim().is_empty() {
        bail!("granting notification access failed: {}", out.trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_all_packages_is_read_from_dumpsys() {
        let granted = "      android.permission.QUERY_ALL_PACKAGES\n    install permissions:\n      android.permission.QUERY_ALL_PACKAGES: granted=true\n";
        assert!(query_all_packages_granted(granted));
        let denied = "      android.permission.QUERY_ALL_PACKAGES: granted=false\n";
        assert!(!query_all_packages_granted(denied));
        // Only requested, never listed as granted; or nothing at all.
        assert!(!query_all_packages_granted(
            "      android.permission.QUERY_ALL_PACKAGES\n"
        ));
        assert!(!query_all_packages_granted(""));
    }
}
