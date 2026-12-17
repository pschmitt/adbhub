//! Every installed package with its version and whether it is enabled
//! (`GET /api/devices/{id}/apps/inventory`): what the TUI's app list and
//! `adbhub apps` show next to the launchable apps of the catalog.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::adb::AdbClient;

const TIMEOUT: Duration = Duration::from_secs(40);

/// `pm list packages -d` lists the disabled ones; the `dumpsys package` blocks
/// carry the versions (only their header and version lines are kept).
pub const SCRIPT: &str = "echo @@disabled; pm list packages -d 2>/dev/null; echo @@system; \
pm list packages -s 2>/dev/null; echo @@versions; \
dumpsys package packages 2>/dev/null | grep -E '^  Package \\[|^    (versionCode|versionName)='";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppFacts {
    pub package: String,
    pub version_name: Option<String>,
    pub version_code: Option<u64>,
    pub enabled: bool,
    /// Preinstalled.
    #[serde(default)]
    pub system: bool,
}

pub fn parse(out: &str) -> Vec<AppFacts> {
    let mut disabled = std::collections::BTreeSet::new();
    let mut system = std::collections::BTreeSet::new();
    let mut facts: BTreeMap<String, AppFacts> = BTreeMap::new();
    let mut section = "";
    let mut current: Option<String> = None;
    for line in out.lines() {
        let t = line.trim_end();
        if let Some(name) = t.strip_prefix("@@") {
            section = if name == "versions" {
                "versions"
            } else if name == "system" {
                "system"
            } else {
                "disabled"
            };
        } else if section != "versions" {
            if let Some(p) = t.strip_prefix("package:") {
                let set = if section == "system" {
                    &mut system
                } else {
                    &mut disabled
                };
                set.insert(p.trim().to_owned());
            }
        } else if let Some(rest) = t.strip_prefix("  Package [") {
            current = rest.split_once(']').map(|(p, _)| p.to_owned());
            if let Some(p) = &current {
                facts.entry(p.clone()).or_insert_with(|| AppFacts {
                    package: p.clone(),
                    enabled: true,
                    ..Default::default()
                });
            }
        } else if let Some(p) = &current
            && let Some(f) = facts.get_mut(p)
        {
            let t = t.trim();
            if let Some(v) = t.strip_prefix("versionCode=") {
                // The first block of a package wins (hidden system packages repeat it).
                if f.version_code.is_none() {
                    f.version_code = v.split_whitespace().next().and_then(|n| n.parse().ok());
                }
            } else if let Some(v) = t.strip_prefix("versionName=")
                && f.version_name.is_none()
                && v != "null"
                && !v.is_empty()
            {
                f.version_name = Some(v.to_owned());
            }
        }
    }
    for p in &disabled {
        facts
            .entry(p.clone())
            .or_insert_with(|| AppFacts {
                package: p.clone(),
                ..Default::default()
            })
            .enabled = false;
    }
    for p in &system {
        if let Some(f) = facts.get_mut(p) {
            f.system = true;
        }
    }
    facts.into_values().collect()
}

pub async fn fetch(adb: &AdbClient, serial: &str) -> Result<Vec<AppFacts>, String> {
    match tokio::time::timeout(TIMEOUT, adb.shell(serial, SCRIPT)).await {
        Ok(Ok(out)) => Ok(parse(&out)),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("the device did not answer in time".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_versions_and_disabled() {
        let out = "@@disabled\npackage:com.old.app\n@@system\npackage:com.a.b\n@@versions\n  Package [com.a.b] (1f3):\n    versionCode=12 minSdk=21 targetSdk=33\n    versionName=1.2\n  Package [com.old.app] (9):\n    versionCode=3 minSdk=21 targetSdk=33\n    versionName=0.3\n  Package [com.a.b] (dup):\n    versionCode=99 minSdk=21 targetSdk=33\n    versionName=9.9\n";
        let f = parse(out);
        assert_eq!(f.len(), 2);
        let ab = f.iter().find(|a| a.package == "com.a.b").unwrap();
        assert_eq!(
            (ab.version_code, ab.version_name.as_deref(), ab.enabled),
            (Some(12), Some("1.2"), true)
        );
        let old = f.iter().find(|a| a.package == "com.old.app").unwrap();
        assert!(!old.enabled && !old.system);
        assert!(ab.system);
        assert_eq!(old.version_name.as_deref(), Some("0.3"));
        assert!(parse("").is_empty());
    }
}
