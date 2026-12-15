//! `GET /api/devices/{id}/apps/{pkg}/details`: what Android's "App info"
//! page shows (version, install source and dates, sizes, state, permissions),
//! read from `dumpsys package` so the web UI can show it.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::json;

use super::AppState;
use crate::apps::admin::is_valid_package;

const TIMEOUT: Duration = Duration::from_secs(20);

/// Prints `@@key=value` facts, then the package's `dumpsys package` section.
fn script(pkg: &str) -> String {
    format!(
        r#"u=$(am get-current-user 2>/dev/null); u=${{u:-0}}
echo "@@user=$u"
cp=$(pm path {pkg} 2>/dev/null | head -1 | sed 's/^package://; s|/[^/]*$||')
[ -n "$cp" ] && echo "@@apk_kb=$(du -sk "$cp" 2>/dev/null | cut -f1)"
if [ "$(timeout 3 su -c 'id -u' </dev/null 2>/dev/null)" = 0 ]; then
  echo "@@data_kb=$(timeout 8 su -c "du -sk /data/user/$u/{pkg}" </dev/null 2>/dev/null | cut -f1)"
  echo "@@cache_kb=$(timeout 8 su -c "du -sk /data/user/$u/{pkg}/cache" </dev/null 2>/dev/null | cut -f1)"
  echo "@@ext_kb=$(timeout 8 su -c "du -sk /sdcard/Android/data/{pkg}" </dev/null 2>/dev/null | cut -f1)"
fi
dumpsys package {pkg} 2>/dev/null | sed -n '/^Packages:/,/^Queries:/p'"#
    )
}

#[derive(Debug, Default, Serialize, PartialEq)]
pub struct Permission {
    pub name: String,
    /// `None` for a requested permission the system never granted or denied.
    pub granted: Option<bool>,
    /// Shown to the user as a runtime ("dangerous") permission.
    pub runtime: bool,
}

#[derive(Debug, Default, Serialize, PartialEq)]
pub struct AppDetails {
    pub package: String,
    pub version_name: Option<String>,
    pub version_code: Option<String>,
    pub min_sdk: Option<u32>,
    pub target_sdk: Option<u32>,
    pub first_install: Option<String>,
    pub last_update: Option<String>,
    pub installer: Option<String>,
    pub uid: Option<u32>,
    pub code_path: Option<String>,
    pub data_dir: Option<String>,
    pub abi: Option<String>,
    pub splits: Vec<String>,
    pub system: bool,
    pub updated_system: bool,
    pub installed: bool,
    /// `default`, `enabled`, `disabled`, `disabled_user`, `disabled_until_used`.
    pub enabled: Option<&'static str>,
    pub stopped: bool,
    pub suspended: bool,
    pub hidden: bool,
    pub apk_bytes: Option<u64>,
    /// These need root.
    pub data_bytes: Option<u64>,
    pub cache_bytes: Option<u64>,
    pub external_bytes: Option<u64>,
    pub permissions: Vec<Permission>,
}

fn kv<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.split_whitespace()
        .find_map(|w| w.strip_prefix(key)?.strip_prefix('='))
}

fn rest<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.trim()
        .strip_prefix(key)?
        .strip_prefix('=')
        .map(str::trim)
}

fn some(v: Option<&str>) -> Option<String> {
    v.filter(|s| !s.is_empty() && *s != "null")
        .map(str::to_owned)
}

fn kb(v: &str) -> Option<u64> {
    v.trim().parse::<u64>().ok().map(|k| k * 1024)
}

pub fn parse(pkg: &str, out: &str) -> Option<AppDetails> {
    let mut d = AppDetails {
        package: pkg.to_owned(),
        ..Default::default()
    };
    let mut user = "0".to_owned();
    for line in out.lines() {
        if let Some(v) = line.strip_prefix("@@user=") {
            user = v.trim().to_owned();
        } else if let Some(v) = line.strip_prefix("@@apk_kb=") {
            d.apk_bytes = kb(v);
        } else if let Some(v) = line.strip_prefix("@@data_kb=") {
            d.data_bytes = kb(v);
        } else if let Some(v) = line.strip_prefix("@@cache_kb=") {
            d.cache_bytes = kb(v);
        } else if let Some(v) = line.strip_prefix("@@ext_kb=") {
            d.external_bytes = kb(v);
        }
    }
    // The package's own block: from "  Package [pkg]" to the next one.
    let head = format!("  Package [{pkg}]");
    let start = out.find(&head)?;
    let block = &out[start + head.len()..];
    let block = block
        .find("\n  Package [")
        .or_else(|| block.find("\nQueries:"))
        .map_or(block, |e| &block[..e]);

    #[derive(PartialEq)]
    enum Sec {
        None,
        Requested,
        Install,
        Runtime,
    }
    let mut sec = Sec::None;
    let mut in_user = false;
    let mut perms: Vec<Permission> = Vec::new();
    let user_head = format!("User {user}:");
    for line in block.lines() {
        let t = line.trim();
        let indent = line.len() - line.trim_start().len();
        if indent <= 4 && t.starts_with("User ") {
            in_user = t.starts_with(&user_head);
            sec = Sec::None;
            if in_user {
                d.installed = kv(t, "installed") == Some("true");
                d.stopped = kv(t, "stopped") == Some("true");
                d.suspended = kv(t, "suspended") == Some("true");
                d.hidden = kv(t, "hidden") == Some("true");
                d.enabled = kv(t, "enabled").map(|e| match e {
                    "1" => "enabled",
                    "2" => "disabled",
                    "3" => "disabled_user",
                    "4" => "disabled_until_used",
                    _ => "default",
                });
            }
            continue;
        }
        match t {
            "requested permissions:" => {
                sec = Sec::Requested;
                continue;
            }
            "install permissions:" => {
                sec = Sec::Install;
                continue;
            }
            "runtime permissions:" => {
                sec = Sec::Runtime;
                continue;
            }
            _ => {}
        }
        let is_entry = match sec {
            Sec::Requested | Sec::Install => indent >= 6 && !t.ends_with(':'),
            Sec::Runtime => indent >= 8,
            Sec::None => false,
        };
        if sec != Sec::None && !is_entry {
            sec = Sec::None;
        }
        if is_entry {
            let (name, state) = t.split_once(':').unwrap_or((t, ""));
            let granted = state
                .split([',', ' '])
                .find_map(|w| w.strip_prefix("granted="))
                .map(|g| g == "true");
            let runtime = sec == Sec::Runtime;
            // Another user's grants are not ours.
            if !runtime || in_user {
                match perms.iter_mut().find(|p| p.name == name) {
                    Some(p) => {
                        if granted.is_some() {
                            p.granted = granted;
                        }
                        p.runtime |= runtime;
                    }
                    None => perms.push(Permission {
                        name: name.to_owned(),
                        granted,
                        runtime,
                    }),
                }
            }
            continue;
        }
        if let Some(v) = kv(t, "versionCode") {
            d.version_code = some(Some(v));
            d.min_sdk = kv(t, "minSdk").and_then(|v| v.parse().ok());
            d.target_sdk = kv(t, "targetSdk").and_then(|v| v.parse().ok());
        } else if let Some(v) = rest(t, "versionName") {
            d.version_name = some(Some(v));
        } else if let Some(v) = rest(t, "appId").or_else(|| rest(t, "userId")) {
            d.uid = d.uid.or(v.parse().ok());
        } else if let Some(v) = rest(t, "codePath") {
            d.code_path = some(Some(v));
        } else if let Some(v) = rest(t, "primaryCpuAbi") {
            d.abi = some(Some(v));
        } else if let Some(v) = rest(t, "splits") {
            d.splits = v
                .trim_matches(['[', ']'])
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "base")
                .map(str::to_owned)
                .collect();
        } else if let Some(v) = rest(t, "lastUpdateTime") {
            d.last_update = some(Some(v));
        } else if let Some(v) = rest(t, "installerPackageName") {
            d.installer = some(Some(v));
        } else if let Some(v) = rest(t, "pkgFlags") {
            d.system = v.contains(" SYSTEM ");
            d.updated_system = v.contains("UPDATED_SYSTEM_APP");
        } else if in_user {
            if let Some(v) = rest(t, "dataDir") {
                d.data_dir = some(Some(v));
            } else if let Some(v) = rest(t, "firstInstallTime") {
                d.first_install = some(Some(v));
            }
        }
    }
    perms.sort_by(|a, b| b.runtime.cmp(&a.runtime).then_with(|| a.name.cmp(&b.name)));
    d.permissions = perms;
    Some(d)
}

pub(super) async fn app_details(
    State(state): State<Arc<AppState>>,
    Path((id, pkg)): Path<(String, String)>,
) -> Response {
    let err =
        |status: StatusCode, msg: String| (status, Json(json!({ "error": msg }))).into_response();
    if !is_valid_package(&pkg) {
        return err(StatusCode::BAD_REQUEST, "invalid package name".into());
    }
    let dev = match state.registry.resolve(&id).await {
        Ok(d) => d,
        Err(e) => return err(StatusCode::NOT_FOUND, e.to_string()),
    };
    let out = match tokio::time::timeout(
        TIMEOUT,
        state
            .registry
            .adb_for(&dev)
            .shell(&dev.serial, &script(&pkg)),
    )
    .await
    {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return err(StatusCode::BAD_GATEWAY, e.to_string()),
        Err(_) => {
            return err(
                StatusCode::GATEWAY_TIMEOUT,
                "device did not answer in time".into(),
            );
        }
    };
    match parse(&pkg, &out) {
        Some(d) => Json(d).into_response(),
        None => err(StatusCode::NOT_FOUND, format!("{pkg} is not installed")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "@@user=0
@@apk_kb=100
@@data_kb=2048
@@cache_kb=
Packages:
  Package [com.example.app] (1a2b):
    appId=10256
    codePath=/data/app/~~x==/com.example.app-y==
    primaryCpuAbi=arm64-v8a
    versionCode=3040299 minSdk=26 targetSdk=36
    versionName=3.4.2
    splits=[base, config.arm64_v8a, config.de]
    timeStamp=2026-12-11 14:50:33
    lastUpdateTime=2026-12-11 14:50:34
    installerPackageName=com.android.vending
    pkgFlags=[ HAS_CODE ALLOW_CLEAR_USER_DATA ]
    declared permissions:
      com.example.app.OWN: prot=signature
    requested permissions:
      android.permission.INTERNET
      android.permission.CAMERA
      android.permission.READ_CONTACTS
    install permissions:
      android.permission.INTERNET: granted=true
    User 0: ceDataInode=1 installed=true hidden=false suspended=false stopped=true notLaunched=true enabled=0 instant=false
      installReason=0
      dataDir=/data/user/0/com.example.app
      firstInstallTime=2026-12-11 14:50:34
      gids=[3003]
      runtime permissions:
        android.permission.CAMERA: granted=false, flags=[ USER_SENSITIVE_WHEN_GRANTED]
        android.permission.READ_CONTACTS: granted=true, flags=[ ]
    User 10: ceDataInode=2 installed=false hidden=false suspended=false stopped=false enabled=2
      dataDir=/data/user/10/com.example.app
      runtime permissions:
        android.permission.CAMERA: granted=true, flags=[ ]

Queries:
";

    #[test]
    fn parses_dumpsys() {
        let d = parse("com.example.app", SAMPLE).unwrap();
        assert_eq!(d.version_name.as_deref(), Some("3.4.2"));
        assert_eq!(d.version_code.as_deref(), Some("3040299"));
        assert_eq!((d.min_sdk, d.target_sdk), (Some(26), Some(36)));
        assert_eq!(d.uid, Some(10256));
        assert_eq!(d.installer.as_deref(), Some("com.android.vending"));
        assert_eq!(d.first_install.as_deref(), Some("2026-12-11 14:50:34"));
        assert_eq!(d.data_dir.as_deref(), Some("/data/user/0/com.example.app"));
        assert_eq!(d.splits, vec!["config.arm64_v8a", "config.de"]);
        assert!(d.installed && d.stopped && !d.system);
        assert_eq!(d.enabled, Some("default"));
        assert_eq!(d.apk_bytes, Some(100 * 1024));
        assert_eq!(d.data_bytes, Some(2048 * 1024));
        assert_eq!(d.cache_bytes, None);
        let p: Vec<_> = d
            .permissions
            .iter()
            .map(|p| (p.name.as_str(), p.granted, p.runtime))
            .collect();
        assert_eq!(
            p,
            vec![
                ("android.permission.CAMERA", Some(false), true),
                ("android.permission.READ_CONTACTS", Some(true), true),
                ("android.permission.INTERNET", Some(true), false),
            ]
        );
    }

    #[test]
    fn other_user_and_missing_package() {
        let d = parse("com.example.app", &SAMPLE.replace("@@user=0", "@@user=10")).unwrap();
        assert!(!d.installed);
        assert_eq!(d.enabled, Some("disabled"));
        assert!(parse("com.other", SAMPLE).is_none());
    }
}
