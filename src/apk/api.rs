//! The shapes the hub's install API speaks (`/api/apk/inspect`, the staged
//! install) and the one-line summaries the CLI and the TUI print from them.

use serde::{Deserialize, Serialize};

use super::bundle::{Kind, Package, Plan};
use super::select::DeviceProfile;
use crate::apps::installed::{Installed, Relation};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartInfo {
    pub name: String,
    pub size: u64,
    pub split: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObbInfo {
    pub name: Option<String>,
    pub size: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanInfo {
    pub parts: Vec<String>,
    pub skipped: Vec<Skipped>,
    pub bytes: u64,
}

/// How the app compares with one device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: String,
    pub sdk: Option<u32>,
    pub abis: Vec<String>,
    pub installed: Option<Installed>,
    pub relation: Relation,
    pub warnings: Vec<String>,
    pub problems: Vec<String>,
    pub plan: PlanInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageInfo {
    pub package: String,
    pub label: Option<String>,
    pub version_name: Option<String>,
    pub version_code: Option<u64>,
    pub min_sdk: Option<u32>,
    pub target_sdk: Option<u32>,
    pub abis: Vec<String>,
    pub permissions: Vec<String>,
    pub kind: Kind,
    /// A `data:image/png;base64,` URL.
    pub icon: Option<String>,
    pub parts: Vec<PartInfo>,
    pub obbs: Vec<ObbInfo>,
    pub notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadInfo {
    pub token: String,
    pub name: String,
    pub size: u64,
    pub packages: Vec<PackageInfo>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallResultInfo {
    #[serde(default)]
    pub package: String,
    #[serde(default)]
    pub label: Option<String>,
    pub ok: bool,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub retry: Option<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub parts: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallResponse {
    pub results: Vec<InstallResultInfo>,
}

/// Everything the dialog shows about `pkg`; `dev` is the device it is for.
pub fn describe(
    pkg: &Package,
    dev: Option<(&str, &DeviceProfile, Option<&Installed>)>,
    icon: Option<String>,
) -> PackageInfo {
    let i = &pkg.info;
    let device = dev.map(|(id, profile, installed)| {
        let plan: Plan = pkg.plan(profile);
        let relation = Relation::of(installed, i.version_code);
        let mut warnings = plan.warnings.clone();
        if relation == Relation::Downgrade {
            warnings.push(format!(
                "older than the installed {}: installing it needs a downgrade",
                installed
                    .and_then(|x| x.version_name.clone())
                    .unwrap_or_else(|| "version".into())
            ));
        }
        DeviceInfo {
            id: id.to_owned(),
            sdk: profile.sdk,
            abis: profile.abis.clone(),
            installed: installed.cloned(),
            relation,
            warnings,
            problems: plan.problems.clone(),
            plan: PlanInfo {
                parts: plan
                    .chosen
                    .iter()
                    .map(|&n| pkg.parts[n].name.clone())
                    .collect(),
                skipped: plan
                    .skipped
                    .iter()
                    .map(|(n, why)| Skipped {
                        name: pkg.parts[*n].name.clone(),
                        reason: why.clone(),
                    })
                    .collect(),
                bytes: plan.bytes,
            },
        }
    });
    PackageInfo {
        package: i.package.clone(),
        label: i.label.clone(),
        version_name: i.version_name.clone(),
        version_code: i.version_code,
        min_sdk: i.min_sdk,
        target_sdk: i.target_sdk,
        abis: i.abis.clone(),
        permissions: i.permissions.clone(),
        kind: pkg.kind,
        icon,
        parts: pkg
            .parts
            .iter()
            .map(|p| PartInfo {
                name: p.name.clone(),
                size: p.size,
                split: p.info.split.clone(),
            })
            .collect(),
        obbs: pkg
            .obbs
            .iter()
            .map(|o| ObbInfo {
                name: o.dest.rsplit('/').next().map(str::to_owned),
                size: o.size,
            })
            .collect(),
        notes: pkg.notes.clone(),
        device,
    }
}

fn version(name: Option<&str>, code: Option<u64>) -> String {
    match (name, code) {
        (Some(n), Some(c)) => format!("{n} ({c})"),
        (Some(n), None) => n.to_owned(),
        (None, Some(c)) => format!("({c})"),
        (None, None) => "unknown version".to_owned(),
    }
}

impl PackageInfo {
    /// `Label (package)`.
    pub fn title(&self) -> String {
        match &self.label {
            Some(l) => format!("{l} ({})", self.package),
            None => self.package.clone(),
        }
    }

    pub fn version_text(&self) -> String {
        version(self.version_name.as_deref(), self.version_code)
    }

    /// `update 1.1 (40) -> 1.2 (42)`, `new install`, `same version`,
    /// `downgrade ...`; `None` without a device.
    pub fn relation_text(&self) -> Option<String> {
        let d = self.device.as_ref()?;
        let have = d
            .installed
            .as_ref()
            .map(|i| version(i.version_name.as_deref(), i.version_code))
            .unwrap_or_default();
        let new = self.version_text();
        Some(match d.relation {
            Relation::New => format!("new install of {new}"),
            Relation::Update => format!("update {have} -> {new}"),
            Relation::Same => format!("same version as installed ({new})"),
            Relation::Downgrade => format!("downgrade {have} -> {new}"),
        })
    }

    /// What is installed: `3 APKs (base + 2 splits)`, `an .xapk with 1 expansion file`.
    pub fn contents_text(&self) -> String {
        let n = self
            .device
            .as_ref()
            .map_or(self.parts.len(), |d| d.plan.parts.len());
        let mut s = match n {
            1 => "1 APK".to_owned(),
            n => format!("{n} APKs"),
        };
        if self.parts.len() > n {
            s.push_str(&format!(" of {}", self.parts.len()));
        }
        if !self.obbs.is_empty() {
            s.push_str(&format!(
                ", {} expansion file{}",
                self.obbs.len(),
                if self.obbs.len() == 1 { "" } else { "s" }
            ));
        }
        s
    }

    /// Why this should not (or may not) be installed: problems first.
    pub fn issues(&self) -> Vec<String> {
        self.device
            .as_ref()
            .map(|d| d.problems.iter().chain(&d.warnings).cloned().collect())
            .unwrap_or_default()
    }

    pub fn blocked(&self) -> bool {
        self.device.as_ref().is_some_and(|d| !d.problems.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(relation: Option<(Relation, Option<Installed>)>) -> PackageInfo {
        PackageInfo {
            package: "com.x.app".into(),
            label: Some("X".into()),
            version_name: Some("1.2".into()),
            version_code: Some(42),
            min_sdk: Some(21),
            target_sdk: Some(34),
            abis: vec![],
            permissions: vec![],
            kind: Kind::Apks,
            icon: None,
            parts: vec![
                PartInfo {
                    name: "a".into(),
                    size: 1,
                    split: None,
                },
                PartInfo {
                    name: "b".into(),
                    size: 1,
                    split: Some("config.de".into()),
                },
                PartInfo {
                    name: "c".into(),
                    size: 1,
                    split: Some("config.fr".into()),
                },
            ],
            obbs: vec![ObbInfo {
                name: Some("m.obb".into()),
                size: 2,
            }],
            notes: vec![],
            device: relation.map(|(relation, installed)| DeviceInfo {
                id: "d".into(),
                sdk: Some(34),
                abis: vec![],
                installed,
                relation,
                warnings: vec!["w".into()],
                problems: vec![],
                plan: PlanInfo {
                    parts: vec!["a".into(), "b".into()],
                    skipped: vec![],
                    bytes: 2,
                },
            }),
        }
    }

    #[test]
    fn summaries() {
        let have = Installed {
            version_code: Some(40),
            version_name: Some("1.1".into()),
        };
        let u = info(Some((Relation::Update, Some(have.clone()))));
        assert_eq!(u.title(), "X (com.x.app)");
        assert_eq!(u.relation_text().unwrap(), "update 1.1 (40) -> 1.2 (42)");
        assert_eq!(u.contents_text(), "2 APKs of 3, 1 expansion file");
        assert_eq!(u.issues(), ["w"]);
        assert!(!u.blocked());
        assert_eq!(
            info(Some((Relation::New, None))).relation_text().unwrap(),
            "new install of 1.2 (42)"
        );
        assert!(
            info(Some((Relation::Downgrade, Some(have))))
                .relation_text()
                .unwrap()
                .starts_with("downgrade")
        );
        assert_eq!(info(None).relation_text(), None);
    }

    #[test]
    fn describes_a_package_against_a_device() {
        use crate::apk::bundle::load;
        use crate::apk::manifest::tests::apk;
        let dir = std::env::temp_dir().join(format!("adbhub-api-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.apk");
        std::fs::write(&f, apk("com.x.app", None, (42, "4.2"), true)).unwrap();
        let pkg = load(&f, "a.apk", &dir.join("s")).unwrap().remove(0);
        let profile = DeviceProfile {
            sdk: Some(19),
            abis: vec!["riscv64".into()],
            ..Default::default()
        };
        let have = Installed {
            version_code: Some(50),
            version_name: Some("5.0".into()),
        };
        let d = describe(&pkg, Some(("px5", &profile, Some(&have))), None);
        let dev = d.device.as_ref().unwrap();
        assert_eq!(dev.relation, Relation::Downgrade);
        let warns = dev.warnings.join(" | ");
        assert!(
            warns.contains("API 21")
                && warns.contains("native code")
                && warns.contains("downgrade"),
            "{warns}"
        );
        assert_eq!(d.label.as_deref(), Some("My App"));
        assert_eq!(
            describe(&pkg, Some(("px5", &profile, None)), None)
                .device
                .unwrap()
                .relation,
            Relation::New
        );
        assert!(describe(&pkg, None, None).device.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn roundtrips_through_json() {
        let i = info(Some((Relation::New, None)));
        let j = serde_json::to_string(&i).unwrap();
        assert_eq!(serde_json::from_str::<PackageInfo>(&j).unwrap(), i);
        let no_dev = serde_json::to_string(&info(None)).unwrap();
        assert!(!no_dev.contains("\"device\""));
    }
}
