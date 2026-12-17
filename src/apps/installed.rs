//! The version of an app that is already on a device, and how an APK's
//! version relates to it (new install, update, same, downgrade).

use serde::{Deserialize, Serialize};

use crate::adb::AdbClient;
use crate::apps::admin::is_valid_package;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub version_code: Option<u64>,
    pub version_name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Relation {
    New,
    Update,
    Same,
    Downgrade,
}

impl Relation {
    pub fn of(installed: Option<&Installed>, apk_code: Option<u64>) -> Self {
        let Some(have) = installed.and_then(|i| i.version_code) else {
            return if installed.is_some() {
                Self::Update
            } else {
                Self::New
            };
        };
        match apk_code {
            Some(c) if c > have => Self::Update,
            Some(c) if c == have => Self::Same,
            Some(_) => Self::Downgrade,
            None => Self::Update,
        }
    }
}

fn script(pkg: &str) -> String {
    format!("dumpsys package {pkg} 2>/dev/null | grep -E '^ +(versionCode|versionName)=' | head -2")
}

/// `None`: the app is not installed.
pub fn parse(out: &str) -> Option<Installed> {
    let mut i = Installed::default();
    for line in out.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("versionCode=") {
            i.version_code = rest.split_whitespace().next().and_then(|n| n.parse().ok());
        } else if let Some(rest) = t.strip_prefix("versionName=") {
            i.version_name = Some(rest.trim().to_owned()).filter(|v| !v.is_empty() && v != "null");
        }
    }
    (i.version_code.is_some() || i.version_name.is_some()).then_some(i)
}

pub async fn query(adb: &AdbClient, serial: &str, pkg: &str) -> Option<Installed> {
    if !is_valid_package(pkg) {
        return None;
    }
    let out = adb.shell(serial, &script(pkg)).await.ok()?;
    parse(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_version_lines() {
        let i = parse("    versionCode=3040299 minSdk=26 targetSdk=36\n    versionName=3.4.2\n")
            .unwrap();
        assert_eq!(i.version_code, Some(3040299));
        assert_eq!(i.version_name.as_deref(), Some("3.4.2"));
        assert_eq!(parse(""), None);
        assert_eq!(parse("Unable to find package: x"), None);
    }

    #[test]
    fn relations() {
        let have = Installed {
            version_code: Some(10),
            version_name: None,
        };
        assert_eq!(Relation::of(None, Some(1)), Relation::New);
        assert_eq!(Relation::of(Some(&have), Some(11)), Relation::Update);
        assert_eq!(Relation::of(Some(&have), Some(10)), Relation::Same);
        assert_eq!(Relation::of(Some(&have), Some(9)), Relation::Downgrade);
        assert_eq!(Relation::of(Some(&have), None), Relation::Update);
    }
}
