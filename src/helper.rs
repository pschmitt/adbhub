//! The on-device helper (helper/): one APK that adbhub both runs with
//! `app_process` (the `Apps` lister) and installs as an app (the
//! notification listener, which also serves the app list with icons). Installing and granting work over adb without
//! root: the shell user may `pm install` and `cmd notification allow_listener`.

use std::time::Duration;

use anyhow::{Result, bail};
use sha2::{Digest, Sha256};
use tracing::{info, warn};

use crate::adb::AdbClient;

/// Built from helper/ by `nix run .#update-helper`.
pub const HELPER_APK: &[u8] = include_bytes!("../helper/adbhub-helper.apk");
pub const HELPER_PKG: &str = "dev.pschmitt.adbhub.helper";
/// Class run with `app_process` to list launchable apps.
pub const APPS_CLASS: &str = "dev.pschmitt.adbhub.helper.Apps";
/// Where the APK is pushed for `app_process` and for installing.
pub const REMOTE_APK: &str = "/data/local/tmp/adbhub-helper.apk";
/// Service that runs while the phone is joined to a hub.
const RELAY: &str = "RelayService";
/// Seconds to wait for a joined phone after its helper was updated.
const UPDATE_CHECKS: u32 = 45;
/// Class run with `app_process` to lift a ROM's network block from an app.
const UNBLOCK_CLASS: &str = "dev.pschmitt.adbhub.helper.Unblock";
/// First version whose install lifts that block. Later updates leave it alone: then
/// somebody set it on purpose.
const UNBLOCKS_SINCE: u32 = 11;
const SHIZUKU_PKG: &str = "moe.shizuku.privileged.api";
const SHIZUKU_PERMISSION: &str = "moe.shizuku.manager.permission.API_V23";
/// Set on the device once the hub looked after Shizuku since the last boot.
const SHIZUKU_STARTED: &str = "debug.adbhub.shizuku";
const SHIZUKU_TIMEOUT: Duration = Duration::from_secs(20);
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

/// Installs (or updates) the helper app on `serial` and grants what it needs:
/// notification access and a running Shizuku always, the rest (see [`set_up`]) after an
/// install. A helper signed with another key (those from before the permanent key,
/// `helper/signer.sha256`) is uninstalled first.
pub async fn ensure_installed(adb: &AdbClient, serial: &str) -> Result<()> {
    if !is_current(adb, serial).await? {
        let before = version_code(
            &adb.shell(
                serial,
                &format!("dumpsys package {HELPER_PKG} 2>/dev/null | grep versionCode="),
            )
            .await?,
        );
        // Joined to a hub (this one or another): its credential is in the app's data.
        let joined = adb
            .shell(
                serial,
                &format!("dumpsys activity services {HELPER_PKG} 2>/dev/null | grep -c {RELAY}"),
            )
            .await?
            .trim()
            != "0";
        adb.push_bytes(serial, REMOTE_APK, HELPER_APK).await?;
        let install = format!("pm install -r {REMOTE_APK} 2>&1");
        if joined {
            update_joined(adb, serial, &install).await?;
            info!(%serial, "updated the adbhub helper of a joined phone");
            set_up(adb, serial, before).await;
            start_shizuku(adb, serial).await;
            return grant(adb, serial).await;
        }
        let mut out = adb.shell(serial, &install).await?;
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
        set_up(adb, serial, before).await;
    }
    start_shizuku(adb, serial).await;
    grant(adb, serial).await
}

/// Whether the installed helper is this build's.
async fn is_current(adb: &AdbClient, serial: &str) -> Result<bool> {
    let out = adb
        .shell(
            serial,
            &format!(
                "p=$(pm path {HELPER_PKG}) && sha256sum \"${{p#package:}}\" 2>/dev/null || true"
            ),
        )
        .await?;
    Ok(out.split_whitespace().next() == Some(helper_sha256().as_str()))
}

/// Updates the helper in place, never by uninstalling it. adb may run over the
/// helper's own connection, which ends while Android replaces the app: what
/// counts is the version found once the phone is back.
async fn update_joined(adb: &AdbClient, serial: &str, install: &str) -> Result<()> {
    let out = adb.shell(serial, install).await;
    if let Ok(text) = &out
        && text.contains("Failure")
    {
        bail!("updating the helper failed: {}", text.trim());
    }
    for _ in 0..UPDATE_CHECKS {
        if is_current(adb, serial).await.unwrap_or(false) {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    bail!("the phone did not come back after updating the helper")
}

/// The version code in `dumpsys package` output; `None` when it names none.
fn version_code(out: &str) -> Option<u32> {
    let (_, rest) = out.split_once("versionCode=")?;
    rest.split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

/// Shell commands that give a freshly installed helper its permissions; `before` is the
/// version it replaced.
fn set_up_commands(before: Option<u32>) -> Vec<(&'static str, String)> {
    let mut cmds = vec![
        (
            // Doze would cut a joined phone's connection.
            "battery exemption",
            format!("cmd deviceidle whitelist +{HELPER_PKG} 2>&1"),
        ),
        (
            // Android 13 and later only. Not when the user has decided already.
            "showing notifications",
            format!(
                "n=android.permission.POST_NOTIFICATIONS; \
                 l=$(dumpsys package {HELPER_PKG} | grep \"$n: granted=false\"); \
                 case \"$l\" in ''|*USER_SET*|*USER_FIXED*) ;; \
                 *) pm grant {HELPER_PKG} $n 2>&1;; esac"
            ),
        ),
    ];
    if before.is_none_or(|v| v < UNBLOCKS_SINCE) {
        cmds.push((
            "network access",
            format!(
                "u=$(dumpsys package {HELPER_PKG} 2>/dev/null | grep -m1 -oE '(appId|userId)=[0-9]+'); \
                 CLASSPATH={REMOTE_APK} app_process / {UNBLOCK_CLASS} \"${{u#*=}}\" 2>&1"
            ),
        ));
        // Also only once, so that withdrawing it in the Shizuku app sticks. Shizuku
        // reads it when it starts, see `start_shizuku`.
        cmds.push((
            "Shizuku access",
            format!(
                "pm path {SHIZUKU_PKG} >/dev/null 2>&1 || exit 0; \
                 pm grant {HELPER_PKG} {SHIZUKU_PERMISSION} 2>&1"
            ),
        ));
    }
    cmds
}

/// Starts Shizuku where it is installed but not running: without root it ends with
/// every reboot. Once per boot (Android forgets `debug.` properties with a reboot), so
/// Shizuku stays off when the user stops it. A running one is left alone, since a
/// restart would cut off the apps that use it.
fn start_shizuku_command() -> String {
    format!(
        "p=$(pm path {SHIZUKU_PKG} 2>/dev/null | head -n1); [ -n \"$p\" ] || exit 0; \
         [ -z \"$(getprop {SHIZUKU_STARTED})\" ] || exit 0; \
         setprop {SHIZUKU_STARTED} 1; \
         pidof shizuku_server >/dev/null && exit 0; \
         p=${{p#package:}}; \
         for s in \"${{p%/*}}\"/lib/*/libshizuku.so; do \
         [ -x \"$s\" ] || {{ echo 'no starter found'; exit 0; }}; \
         o=$(\"$s\" 2>&1 </dev/null) && echo started || echo \"$o\" | tail -n 3; \
         exit 0; done"
    )
}

/// Runs [`start_shizuku_command`]. Nothing the hub does needs Shizuku, so a failure is
/// only logged.
async fn start_shizuku(adb: &AdbClient, serial: &str) {
    let cmd = start_shizuku_command();
    let run = adb.shell(serial, &cmd);
    match tokio::time::timeout(SHIZUKU_TIMEOUT, run).await {
        Ok(Ok(out)) => match out.trim() {
            "" => {}
            "started" => info!(%serial, "started Shizuku"),
            err => warn!(%serial, "starting Shizuku failed: {err}"),
        },
        Ok(Err(err)) => warn!(%serial, "starting Shizuku failed: {err:#}"),
        Err(_) => warn!(%serial, "starting Shizuku timed out"),
    }
}

/// Gives a freshly installed helper its permissions. It works without them, only less
/// well, so a failure is logged and nothing more.
async fn set_up(adb: &AdbClient, serial: &str, before: Option<u32>) {
    for (what, cmd) in set_up_commands(before) {
        match adb.shell(serial, &cmd).await {
            Ok(out) if set_up_failed(&out) => {
                warn!(%serial, "granting the helper {what} failed: {}", out.trim());
            }
            Ok(_) => {}
            Err(err) => warn!(%serial, "granting the helper {what} failed: {err:#}"),
        }
    }
}

/// Whether a command of [`set_up_commands`] reported a failure.
fn set_up_failed(out: &str) -> bool {
    let out = out.trim();
    !(out.is_empty() || out.starts_with("Added: ") || out == "ok" || out == "unblocked")
}

/// Gives the helper notification access.
async fn grant(adb: &AdbClient, serial: &str) -> Result<()> {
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
    fn the_replaced_version_is_read_from_dumpsys() {
        let out = "    versionCode=10 minSdk=26 targetSdk=34\n";
        assert_eq!(version_code(out), Some(10));
        assert_eq!(version_code(""), None);
    }

    #[test]
    fn a_network_block_is_lifted_only_once() {
        let lifts = |before| {
            set_up_commands(before)
                .iter()
                .any(|(_, cmd)| cmd.contains(UNBLOCK_CLASS))
        };
        assert!(lifts(None) && lifts(Some(4)) && lifts(Some(10)));
        // Set after that by the user.
        assert!(!lifts(Some(11)) && !lifts(Some(12)));
    }

    #[test]
    fn shizuku_access_is_granted_only_once() {
        let grants = |before| {
            set_up_commands(before)
                .iter()
                .any(|(_, cmd)| cmd.contains(SHIZUKU_PERMISSION))
        };
        assert!(grants(None) && grants(Some(10)));
        // Withdrawn after that by the user.
        assert!(!grants(Some(11)));
    }

    #[test]
    fn set_up_failures_are_told_from_success() {
        for ok in [
            "",
            "\n",
            "Added: dev.pschmitt.adbhub.helper\n",
            "ok\n",
            "unblocked\n",
        ] {
            assert!(!set_up_failed(ok), "{ok:?}");
        }
        for bad in ["still blocked", "java.lang.SecurityException: no"] {
            assert!(set_up_failed(bad), "{bad:?}");
        }
    }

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
