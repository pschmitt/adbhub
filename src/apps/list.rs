//! The app list the TUI and `adbhub apps` show: the launchable apps of the
//! hub's catalog joined with the device's inventory (versions, enabled
//! state), plus disabled apps (which leave the launcher) and, on request,
//! every other package.

use super::inventory::AppFacts;
use super::{RemoteApp, friendly_label_from_package};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppRow {
    pub label: String,
    pub package: String,
    pub version_name: Option<String>,
    pub version_code: Option<u64>,
    pub system: bool,
    pub enabled: bool,
    /// In the launcher (the catalog).
    pub launchable: bool,
    /// A plain uninstall can work.
    pub uninstallable: bool,
}

impl AppRow {
    pub fn version(&self) -> String {
        self.version_name
            .clone()
            .or_else(|| self.version_code.map(|c| c.to_string()))
            .unwrap_or_default()
    }

    /// Whether `text` is part of the label or the package (any case).
    pub fn matches(&self, text: &str) -> bool {
        let t = text.to_lowercase();
        t.is_empty()
            || self.label.to_lowercase().contains(&t)
            || self.package.to_lowercase().contains(&t)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    All,
    User,
    System,
}

impl Kind {
    pub fn next(self) -> Self {
        match self {
            Self::All => Self::User,
            Self::User => Self::System,
            Self::System => Self::All,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::All => "all apps",
            Self::User => "user apps",
            Self::System => "system apps",
        }
    }

    pub fn allows(self, row: &AppRow) -> bool {
        match self {
            Self::All => true,
            Self::User => !row.system,
            Self::System => row.system,
        }
    }
}

/// Joins the catalog with the inventory. `every` adds packages that are
/// neither launchable nor disabled.
pub fn merge(apps: &[RemoteApp], facts: &[AppFacts], every: bool) -> Vec<AppRow> {
    let by_pkg: std::collections::HashMap<&str, &AppFacts> =
        facts.iter().map(|f| (f.package.as_str(), f)).collect();
    let mut rows: Vec<AppRow> = apps
        .iter()
        .map(|a| {
            let f = by_pkg.get(a.package.as_str());
            AppRow {
                label: a.label.clone(),
                package: a.package.clone(),
                version_name: f.and_then(|f| f.version_name.clone()),
                version_code: f.and_then(|f| f.version_code),
                system: f.map_or(a.system, |f| f.system || a.system),
                enabled: f.is_none_or(|f| f.enabled),
                launchable: true,
                uninstallable: a.uninstallable,
            }
        })
        .collect();
    let known: std::collections::HashSet<&str> = apps.iter().map(|a| a.package.as_str()).collect();
    for f in facts {
        if known.contains(f.package.as_str()) || !(every || !f.enabled) {
            continue;
        }
        rows.push(AppRow {
            label: friendly_label_from_package(&f.package),
            package: f.package.clone(),
            version_name: f.version_name.clone(),
            version_code: f.version_code,
            system: f.system,
            enabled: f.enabled,
            launchable: false,
            uninstallable: !f.system,
        });
    }
    rows
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Label,
    Package,
    /// Disabled and system apps last, user apps first.
    State,
}

impl Sort {
    pub fn next(self) -> Self {
        match self {
            Self::Label => Self::Package,
            Self::Package => Self::State,
            Self::State => Self::Label,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Label => "label",
            Self::Package => "package",
            Self::State => "state",
        }
    }

    pub fn apply(self, rows: &mut [AppRow]) {
        match self {
            Self::Label => rows.sort_by_key(|r| (r.label.to_lowercase(), r.package.clone())),
            Self::Package => rows.sort_by(|a, b| a.package.cmp(&b.package)),
            Self::State => rows.sort_by_key(|r| (!r.enabled, r.system, r.label.to_lowercase())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(label: &str, package: &str, system: bool) -> RemoteApp {
        RemoteApp {
            package: package.into(),
            activity: None,
            label: label.into(),
            has_icon: false,
            secure: false,
            system,
            uninstallable: !system,
        }
    }

    fn fact(package: &str, enabled: bool, system: bool) -> AppFacts {
        AppFacts {
            package: package.into(),
            version_name: Some("1.0".into()),
            version_code: Some(1),
            enabled,
            system,
        }
    }

    #[test]
    fn joins_catalog_and_inventory() {
        let apps = [
            app("Zed", "org.zed.app", false),
            app("Alpha", "org.alpha.app", true),
        ];
        let facts = [
            fact("org.zed.app", true, false),
            fact("org.alpha.app", true, true),
            fact("com.old.app", false, false),
            fact("com.lib.thing", true, true),
        ];
        let rows = merge(&apps, &facts, false);
        assert_eq!(rows.len(), 3, "launchable plus disabled");
        let old = rows.iter().find(|r| r.package == "com.old.app").unwrap();
        assert!(!old.enabled && !old.launchable);
        assert_eq!(rows[0].version(), "1.0");
        assert_eq!(merge(&apps, &facts, true).len(), 4);
        // Without an inventory the catalog still lists.
        assert_eq!(merge(&apps, &[], false).len(), 2);
    }

    #[test]
    fn filters_and_sorts() {
        let apps = [
            app("Zed", "org.zed.app", false),
            app("alpha", "org.alpha.app", true),
        ];
        let mut rows = merge(&apps, &[], false);
        Sort::Label.apply(&mut rows);
        assert_eq!(rows[0].label, "alpha");
        Sort::State.apply(&mut rows);
        assert_eq!(rows[0].label, "Zed", "user apps before system apps");
        assert!(rows.iter().any(|r| r.matches("ZED")));
        assert!(Kind::User.allows(&rows[0]) && !Kind::System.allows(&rows[0]));
        assert_eq!(Kind::All.next().next().next(), Kind::All);
    }
}
