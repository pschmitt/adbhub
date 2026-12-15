//! Which apps can be uninstalled. Over adb without root, `pm uninstall` fails
//! for preinstalled (system) apps. `pm uninstall -k --user 0` still works for
//! most of them: it removes the app for the current user only and can be
//! undone with `cmd package install-existing <package>`. So the app list marks
//! system apps, and the UI offers that reversible removal instead.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use super::{AppCatalog, RemoteApp};
use crate::adb::AdbClient;

/// How long the system package list is trusted.
const SYSTEM_TTL: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Default)]
pub struct SystemInfo {
    pub packages: BTreeSet<String>,
    /// adbd itself runs as root (`adb root`), so `pm` may do more.
    pub rooted: bool,
}

/// Packages in `pm list packages` output (`package:com.example`).
pub fn parse_package_list(out: &str) -> BTreeSet<String> {
    out.lines()
        .filter_map(|line| line.trim().strip_prefix("package:"))
        // `-f` style output is `package:/path/base.apk=com.example`.
        .map(|rest| rest.rsplit('=').next().unwrap_or(rest).trim())
        .filter(|pkg| !pkg.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Whether `package` is blocked from a plain uninstall.
pub fn uninstall_blocked(info: &SystemInfo, package: &str) -> bool {
    !info.rooted && info.packages.contains(package)
}

impl AppCatalog {
    /// System packages and root state of a device (cached for a while). When
    /// the device does not answer, nothing is known and nothing is blocked.
    pub async fn system_info(&self, adb: &AdbClient, serial: &str) -> SystemInfo {
        if let Some((info, at)) = self.system_cache.lock().unwrap().get(serial)
            && at.elapsed() < SYSTEM_TTL
        {
            return info.clone();
        }
        let Ok(list) = adb.shell(serial, "pm list packages -s").await else {
            return SystemInfo::default();
        };
        let rooted = adb
            .shell(serial, "id -u")
            .await
            .is_ok_and(|out| out.trim() == "0");
        let info = SystemInfo {
            packages: parse_package_list(&list),
            rooted,
        };
        self.system_cache
            .lock()
            .unwrap()
            .insert(serial.to_owned(), (info.clone(), Instant::now()));
        info
    }

    /// Marks the system apps and the ones a plain uninstall cannot remove.
    pub async fn mark_system(&self, adb: &AdbClient, serial: &str, apps: &mut [RemoteApp]) {
        let info = self.system_info(adb, serial).await;
        for app in apps {
            app.system = info.packages.contains(&app.package);
            app.uninstallable = !uninstall_blocked(&info, &app.package);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_package_lists() {
        let got: Vec<_> = parse_package_list(
            "package:com.android.settings\r\npackage:/system/app/X/X.apk=com.x.y\n\nnoise\npackage:\n",
        )
        .into_iter()
        .collect();
        assert_eq!(got, ["com.android.settings", "com.x.y"]);
    }

    #[test]
    fn blocks_system_apps_without_root() {
        let mut info = SystemInfo {
            packages: parse_package_list("package:com.android.settings\n"),
            rooted: false,
        };
        assert!(uninstall_blocked(&info, "com.android.settings"));
        assert!(!uninstall_blocked(&info, "org.example.app"));
        info.rooted = true;
        assert!(!uninstall_blocked(&info, "com.android.settings"));
    }
}
