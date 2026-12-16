//! Apps that block screenshots (FLAG_SECURE) stream as black frames. Android
//! has no static marker for that: an app sets the flag on its windows at run
//! time. So adbhub looks at the device's windows while it streams, remembers
//! which packages showed a secure window, and marks them in the app list,
//! unless the device runs the "Enable Screenshot" module, which lifts the
//! flag for every app.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Result;
use tracing::info;

use super::{AppCatalog, RemoteApp};
use crate::adb::AdbClient;

/// LSPosed's "Enable Screenshot": with it, secure windows stream fine.
pub const SCREENSHOT_MODULE: &str = "io.github.lsposed.disableflagsecure";

/// How long the module check is trusted.
const MODULE_TTL: Duration = Duration::from_secs(600);

/// Prints the window title of every window with FLAG_SECURE.
const SCAN_CMD: &str =
    "dumpsys window windows | awk '/^  Window #/ { w = $NF } /fl=.*SECURE/ { print w }'";

fn is_package(s: &str) -> bool {
    s.contains('.')
        && !s.starts_with('.')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
}

/// Packages of the secure windows in `SCAN_CMD` output: app windows are
/// titled `com.example/com.example.MainActivity}:`.
pub fn parse_secure_windows(out: &str) -> BTreeSet<String> {
    out.lines()
        .filter_map(|line| {
            let (pkg, _) = line.trim().split_once('/')?;
            is_package(pkg).then(|| pkg.to_owned())
        })
        .collect()
}

/// `FLAG_SECURE` in a raw `fl=0x...` window flags value.
const FLAG_SECURE: u64 = 0x2000;

/// Whether the `fl=` value on `line` includes SECURE. Android prints the flags
/// as names (`fl=ALLOW_LOCK_WHILE_SCREEN_ON SECURE ...`) or as a hex number.
fn line_has_secure_flag(line: &str) -> bool {
    let Some((_, rest)) = line.split_once("fl=") else {
        return false;
    };
    let mut tokens = rest.split_whitespace();
    if let Some(first) = tokens.clone().next()
        && let Some(hex) = first.strip_prefix("0x")
    {
        let hex = hex.trim_end_matches(['}', ')']);
        return u64::from_str_radix(hex, 16).is_ok_and(|v| v & FLAG_SECURE != 0);
    }
    // The names end at the next `key=value` token.
    tokens
        .by_ref()
        .take_while(|t| !t.contains('='))
        .any(|t| t == "SECURE" || t == "FLAG_SECURE")
}

/// Whether the output of `dumpsys window windows` has a window that is on
/// screen (`isReadyForDisplay()=true`) and carries FLAG_SECURE: a screencap
/// shows such a window black. A window block starts at a `Window #` line.
pub fn secure_window_visible(dump: &str) -> bool {
    let mut blocks: Vec<Vec<&str>> = Vec::new();
    for line in dump.lines() {
        if line.trim_start().starts_with("Window #") {
            blocks.push(Vec::new());
        }
        if let Some(block) = blocks.last_mut() {
            block.push(line);
        }
    }
    blocks.iter().any(|b| {
        b.iter().any(|l| line_has_secure_flag(l))
            && b.iter().any(|l| l.contains("isReadyForDisplay()=true"))
    })
}

impl AppCatalog {
    fn secure_path(&self, device_id: &str) -> PathBuf {
        self.device_dir(device_id).join("secure.json")
    }

    /// Packages seen with a secure window on this device.
    pub async fn secure_packages(&self, device_id: &str) -> BTreeSet<String> {
        match tokio::fs::read(self.secure_path(device_id)).await {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            Err(_) => BTreeSet::new(),
        }
    }

    /// Looks for secure windows on the device and remembers their packages.
    pub async fn scan_secure(&self, adb: &AdbClient, device_id: &str, serial: &str) -> Result<()> {
        let found = parse_secure_windows(&adb.shell(serial, SCAN_CMD).await?);
        if found.is_empty() {
            return Ok(());
        }
        let mut known = self.secure_packages(device_id).await;
        let before = known.len();
        known.extend(found);
        if known.len() != before {
            info!(%device_id, private_apps = known.len(), "found apps that block screenshots");
            let path = self.secure_path(device_id);
            if let Some(dir) = path.parent() {
                tokio::fs::create_dir_all(dir).await?;
            }
            tokio::fs::write(&path, serde_json::to_vec(&known)?).await?;
        }
        Ok(())
    }

    /// Whether the device runs the screenshot module (cached for a while).
    pub async fn screenshots_allowed(&self, adb: &AdbClient, serial: &str) -> bool {
        if let Some((allowed, at)) = self.module_cache.lock().unwrap().get(serial)
            && at.elapsed() < MODULE_TTL
        {
            return *allowed;
        }
        let allowed = adb
            .shell(serial, &format!("pm list packages {SCREENSHOT_MODULE}"))
            .await
            .is_ok_and(|out| {
                out.lines()
                    .any(|l| l.trim() == format!("package:{SCREENSHOT_MODULE}"))
            });
        self.module_cache
            .lock()
            .unwrap()
            .insert(serial.to_owned(), (allowed, Instant::now()));
        allowed
    }

    /// Marks the apps that will stream black.
    pub async fn mark_private(
        &self,
        adb: &AdbClient,
        device_id: &str,
        serial: &str,
        apps: &mut [RemoteApp],
    ) {
        let secure = self.secure_packages(device_id).await;
        if secure.is_empty() || self.screenshots_allowed(adb, serial).await {
            return;
        }
        for app in apps {
            app.secure = secure.contains(&app.package);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_secure_window_titles() {
        let out = "com.example.bank/com.example.bank.MainActivity}:\n\
                   PopupWindow:1a2b3c}:\n\
                   org.signal/org.thoughtcrime.securesms.RoutingActivity}:\n\
                   com.example.bank/com.example.bank.Login}:\n";
        let got: Vec<_> = parse_secure_windows(out).into_iter().collect();
        assert_eq!(got, ["com.example.bank", "org.signal"]);
    }

    const DUMP: &str = "WINDOW MANAGER WINDOWS (dumpsys window windows)
  Window #0 Window{1a2b3c u0 StatusBar}:
    mAttrs={(0,0)(fillx48) gr=TOP CENTER_VERTICAL sim={adjust=pan} ty=STATUS_BAR fl=NOT_FOCUSABLE LAYOUT_IN_SCREEN}
    isReadyForDisplay()=true mWindowRemovalAllowed=false
  Window #1 Window{4d5e6f u0 com.bank.app/com.bank.app.Main}:
    mAttrs={(0,0)(fillxfill) sim={adjust=resize} ty=BASE_APPLICATION fl=ALLOW_LOCK_WHILE_SCREEN_ON SECURE LAYOUT_IN_SCREEN pfl=FORCE_SHOW_STATUS_BAR}
    isReadyForDisplay()=%READY% mWindowRemovalAllowed=false
";

    #[test]
    fn finds_a_visible_secure_window() {
        assert!(secure_window_visible(&DUMP.replace("%READY%", "true")));
    }

    #[test]
    fn a_hidden_secure_window_does_not_count() {
        assert!(!secure_window_visible(&DUMP.replace("%READY%", "false")));
    }

    #[test]
    fn readiness_of_another_window_does_not_count() {
        // The secure window is not ready; the status bar (a different block) is.
        let dump = DUMP.replace("%READY%", "false");
        assert!(dump.contains("isReadyForDisplay()=true"));
        assert!(!secure_window_visible(&dump));
    }

    #[test]
    fn reads_hex_flags_and_ignores_lookalikes() {
        let hex = "  Window #2 Window{1 u0 a.b/c}:\n    mAttrs={ fl=0x81812100 pfl=0x0}\n    isReadyForDisplay()=true\n";
        assert!(secure_window_visible(hex));
        let plain = hex.replace("0x81812100", "0x81810100");
        assert!(!secure_window_visible(&plain));
        let word = "  Window #3 Window{1 u0 a.b/c}:\n    mAttrs={ fl=NOT_FOCUSABLE SECURE_LOOKALIKE x=1}\n    isReadyForDisplay()=true\n";
        assert!(!secure_window_visible(word));
        assert!(!secure_window_visible(""));
    }
}
