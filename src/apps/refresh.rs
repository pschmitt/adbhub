//! Keeping the cached app list of a device current (see `crate::appsync` for
//! what triggers it): refresh only the packages that changed, or the whole
//! list, and tell the viewers what is different.
//!
//! The helper service can only list every launchable app, so a refresh for
//! some packages reads the full list and takes over just those packages
//! ([`merge`]): the other entries and their icons stay as they were. A
//! package that is no longer on the device is dropped without reading the
//! list at all.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Result, bail};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;

use super::{AppCatalog, CATALOG_FILE, RemoteApp};
use crate::adb::AdbClient;

/// An app in an [`AppsEvent`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppRef {
    pub package: String,
    pub label: String,
}

impl From<&RemoteApp> for AppRef {
    fn from(a: &RemoteApp) -> Self {
        Self {
            package: a.package.clone(),
            label: a.label.clone(),
        }
    }
}

/// What a refresh changed in the list of launchable apps.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Diff {
    pub added: Vec<AppRef>,
    pub removed: Vec<AppRef>,
    /// Still there, but changed (updated, new label or icon).
    pub updated: Vec<AppRef>,
}

impl Diff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.updated.is_empty()
    }
}

/// Sent to the viewers (web: `{"type":"apps", ...}`) when the list of
/// `device` was refreshed. With nothing itemised they only reload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppsEvent {
    pub device: String,
    /// Grows with every change: a viewer that polls compares it.
    pub generation: u64,
    #[serde(flatten)]
    pub diff: Diff,
}

/// What is different between `old` and `new`. A package in `touched` counts as
/// updated when it is in both; others only when their entry differs.
pub fn diff(old: &[RemoteApp], new: &[RemoteApp], touched: &BTreeSet<String>) -> Diff {
    let old_by: BTreeMap<&str, &RemoteApp> = old.iter().map(|a| (a.package.as_str(), a)).collect();
    let new_by: BTreeMap<&str, &RemoteApp> = new.iter().map(|a| (a.package.as_str(), a)).collect();
    let mut d = Diff::default();
    for (pkg, app) in &new_by {
        match old_by.get(pkg) {
            None => d.added.push((*app).into()),
            Some(prev)
                if touched.contains(*pkg)
                    || prev.label != app.label
                    || prev.activity != app.activity =>
            {
                d.updated.push((*app).into());
            }
            Some(_) => {}
        }
    }
    for (pkg, app) in &old_by {
        if !new_by.contains_key(pkg) {
            d.removed.push((*app).into());
        }
    }
    d
}

/// The list after a refresh for `affected` packages: `fresh` (the full list
/// read from the device) decides their entries, `gone` ones (no longer
/// installed) are dropped, every other entry stays as it was.
pub fn merge(
    old: &[RemoteApp],
    fresh: &[RemoteApp],
    affected: &BTreeSet<String>,
    gone: &BTreeSet<String>,
) -> Vec<RemoteApp> {
    let mut out: BTreeMap<String, RemoteApp> = old
        .iter()
        .filter(|a| !gone.contains(&a.package))
        .map(|a| (a.package.clone(), a.clone()))
        .collect();
    for app in fresh {
        if affected.contains(&app.package) || !out.contains_key(&app.package) {
            out.insert(app.package.clone(), app.clone());
        }
    }
    // An affected package the device no longer lists has no launcher entry
    // any more (disabled, or the update dropped it).
    for pkg in affected {
        if !fresh.iter().any(|a| &a.package == pkg) {
            out.remove(pkg);
        }
    }
    let mut apps: Vec<RemoteApp> = out.into_values().collect();
    apps.sort_by_key(|a| a.label.to_lowercase());
    apps
}

/// The `+package` / `-package` lines of [`PRESENT_SCRIPT`]: the packages that
/// are installed.
pub fn parse_present(out: &str) -> BTreeSet<String> {
    out.lines()
        .filter_map(|l| l.trim().strip_prefix('+'))
        .map(str::to_owned)
        .collect()
}

/// Shell snippet telling which of `packages` are installed (names must have
/// passed `pkgwatch::is_package_name`).
pub fn present_script(packages: &[String]) -> String {
    let list = packages.join(" ");
    format!(
        "for p in {list}; do if pm path $p 2>/dev/null | grep -q .; then echo +$p; else echo -$p; fi; done"
    )
}

/// Changes with a package's files (an update puts them in a new directory) or
/// its enabled state: a cheap check whether the list could have changed.
pub const FINGERPRINT_SCRIPT: &str =
    "pm list packages -f 2>/dev/null; echo @@disabled; pm list packages -d 2>/dev/null";

pub fn fingerprint_of(out: &str) -> Option<String> {
    if !out.lines().any(|l| l.starts_with("package:")) {
        return None;
    }
    Some(
        Sha256::digest(out.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

/// The fingerprint of the packages of `serial`.
pub async fn fingerprint(adb: &AdbClient, serial: &str) -> Result<String> {
    let out = adb.shell(serial, FINGERPRINT_SCRIPT).await?;
    match fingerprint_of(&out) {
        Some(f) => Ok(f),
        None => bail!("the device did not list its packages"),
    }
}

impl AppCatalog {
    pub fn subscribe(&self) -> broadcast::Receiver<AppsEvent> {
        self.events.subscribe()
    }

    /// How often the list of `device_id` changed since the hub started.
    pub fn generation(&self, device_id: &str) -> u64 {
        self.generations
            .lock()
            .map_or(0, |g| g.get(device_id).copied().unwrap_or(0))
    }

    /// Whether the app list of the device was ever read (a refresh keeps
    /// lists current; it does not make devices nobody looked at install the
    /// helper).
    pub fn is_known(&self, device_id: &str) -> bool {
        self.device_dir(device_id).exists()
    }

    fn publish(&self, device_id: &str, diff: Diff) {
        let generation = self.generations.lock().map_or(0, |mut g| {
            let n = g.entry(device_id.to_owned()).or_insert(0);
            *n += 1;
            *n
        });
        let _ = self.events.send(AppsEvent {
            device: device_id.to_owned(),
            generation,
            diff,
        });
    }

    fn device_lock(&self, device_id: &str) -> std::sync::Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.locks.lock().expect("lock map");
        locks.entry(device_id.to_owned()).or_default().clone()
    }

    pub(super) async fn read_catalog(&self, device_id: &str) -> Option<Vec<RemoteApp>> {
        let raw = tokio::fs::read_to_string(self.device_dir(device_id).join(CATALOG_FILE))
            .await
            .ok()?;
        serde_json::from_str(&raw).ok()
    }

    /// Replaces the file in one step: readers never see half a list.
    pub(super) async fn write_catalog(&self, device_id: &str, apps: &[RemoteApp]) -> Result<()> {
        let dir = self.device_dir(device_id);
        let tmp = dir.join(format!("{CATALOG_FILE}.tmp"));
        tokio::fs::write(&tmp, serde_json::to_string_pretty(apps)?).await?;
        tokio::fs::rename(&tmp, dir.join(CATALOG_FILE)).await?;
        Ok(())
    }

    /// Reads a device's list because an icon was asked for that the cache
    /// lacks: the first read when there is no list, else a full refresh. The
    /// viewers are told either way, so they ask for the icons again.
    pub async fn heal(&self, adb: &AdbClient, device_id: &str, serial: &str) -> Result<()> {
        if self.read_catalog(device_id).await.is_some() {
            self.refresh_all(adb, device_id, serial).await?;
            return Ok(());
        }
        {
            let lock = self.device_lock(device_id);
            let _guard = lock.lock().await;
            if self.read_catalog(device_id).await.is_none() {
                self.list_apps(adb, device_id, serial, false).await?;
            }
        }
        self.publish(device_id, Diff::default());
        Ok(())
    }

    /// Reads the whole list again. `Ok(None)`: there was no list to compare it
    /// with (dropped by [`Self::invalidate`]); it is read all the same, or the
    /// device would get no helper update until somebody opens its apps.
    pub async fn refresh_all(
        &self,
        adb: &AdbClient,
        device_id: &str,
        serial: &str,
    ) -> Result<Option<Diff>> {
        let lock = self.device_lock(device_id);
        let _guard = lock.lock().await;
        let Some(old) = self.read_catalog(device_id).await else {
            self.list_apps(adb, device_id, serial, false).await?;
            self.publish(device_id, Diff::default());
            return Ok(None);
        };
        let dir = self.device_dir(device_id);
        tokio::fs::create_dir_all(dir.join("icons")).await?;
        // The icons are written over, not wiped: viewers keep showing them.
        let fresh = self.fetch(adb, device_id, serial, &dir).await?;
        let d = diff(&old, &fresh, &BTreeSet::new());
        let kept: BTreeSet<&str> = fresh.iter().map(|a| a.package.as_str()).collect();
        for gone in old.iter().filter(|a| !kept.contains(a.package.as_str())) {
            remove_icons(&dir, &gone.package, true).await;
        }
        remove_rendered_icons(&dir).await;
        self.write_catalog(device_id, &fresh).await?;
        self.publish(device_id, d.clone());
        Ok(Some(d))
    }

    /// Refreshes the entries of `packages`. `Ok(None)`: the device has no list
    /// (the next viewer or full refresh reads it).
    pub async fn refresh_packages(
        &self,
        adb: &AdbClient,
        device_id: &str,
        serial: &str,
        packages: &[String],
    ) -> Result<Option<Diff>> {
        let lock = self.device_lock(device_id);
        let _guard = lock.lock().await;
        let Some(old) = self.read_catalog(device_id).await else {
            self.publish(device_id, Diff::default());
            return Ok(None);
        };
        let affected: BTreeSet<String> = packages.iter().cloned().collect();
        let present = parse_present(&adb.shell(serial, &present_script(packages)).await?);
        let gone: BTreeSet<String> = affected.difference(&present).cloned().collect();
        let dir = self.device_dir(device_id);
        let new = if affected.iter().any(|p| present.contains(p)) {
            tokio::fs::create_dir_all(dir.join("icons")).await?;
            let fresh = self.fetch(adb, device_id, serial, &dir).await?;
            merge(&old, &fresh, &affected, &gone)
        } else {
            // Only removals: nothing to read from the device.
            merge(&old, &[], &BTreeSet::new(), &gone)
        };
        for pkg in &affected {
            remove_icons(&dir, pkg, gone.contains(pkg)).await;
        }
        let d = diff(&old, &new, &affected);
        self.write_catalog(device_id, &new).await?;
        self.publish(device_id, d.clone());
        Ok(Some(d))
    }
}

/// Deletes the cached renderings of an icon, and with `original` the icon.
async fn remove_icons(dir: &Path, package: &str, original: bool) {
    let icons = dir.join("icons");
    let mut files = vec![format!("{package}.hub3.png"), format!("{package}.raw3.png")];
    if original {
        files.push(format!("{package}.png"));
    }
    for f in files {
        let _ = tokio::fs::remove_file(icons.join(f)).await;
    }
}

async fn remove_rendered_icons(dir: &Path) {
    let Ok(mut rd) = tokio::fs::read_dir(dir.join("icons")).await else {
        return;
    };
    while let Ok(Some(e)) = rd.next_entry().await {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.ends_with(".hub3.png") || name.ends_with(".raw3.png") {
            let _ = tokio::fs::remove_file(e.path()).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(package: &str, label: &str) -> RemoteApp {
        RemoteApp {
            package: package.to_owned(),
            activity: Some(".Main".to_owned()),
            label: label.to_owned(),
            has_icon: true,
            secure: false,
            system: false,
            uninstallable: true,
        }
    }

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    fn names(apps: &[RemoteApp]) -> Vec<&str> {
        apps.iter().map(|a| a.package.as_str()).collect()
    }

    #[test]
    fn merge_takes_over_only_the_affected_packages() {
        let old = vec![app("a", "Alpha"), app("b", "Beta"), app("c", "Gamma")];
        // The device lists everything, with a new label for b *and* for c.
        let fresh = vec![
            app("a", "Alpha"),
            app("b", "Beta 2"),
            app("c", "Gamma 2"),
            app("d", "Delta"),
        ];
        let merged = merge(&old, &fresh, &set(&["b", "d"]), &set(&[]));
        let labels: Vec<&str> = merged.iter().map(|a| a.label.as_str()).collect();
        // b and the new d come from the device; c keeps its old entry.
        assert_eq!(labels, ["Alpha", "Beta 2", "Delta", "Gamma"]);
    }

    #[test]
    fn merge_drops_gone_packages_and_ones_without_a_launcher() {
        let old = vec![app("a", "Alpha"), app("b", "Beta"), app("c", "Gamma")];
        let fresh = vec![app("a", "Alpha"), app("c", "Gamma")];
        // b was uninstalled; a is affected but still listed.
        let merged = merge(&old, &fresh, &set(&["a", "b"]), &set(&["b"]));
        assert_eq!(names(&merged), ["a", "c"]);
        // c lost its launcher entry (disabled): affected, absent from the list.
        let merged = merge(
            &old,
            &[app("a", "Alpha"), app("b", "Beta")],
            &set(&["c"]),
            &set(&[]),
        );
        assert_eq!(names(&merged), ["a", "b"]);
    }

    #[test]
    fn merge_without_a_list_only_removes() {
        let old = vec![app("a", "Alpha"), app("b", "Beta")];
        let merged = merge(&old, &[], &BTreeSet::new(), &set(&["a"]));
        assert_eq!(names(&merged), ["b"]);
    }

    #[test]
    fn diff_tells_added_removed_updated() {
        let old = vec![app("a", "Alpha"), app("b", "Beta"), app("c", "Gamma")];
        let new = vec![app("a", "Alpha"), app("c", "Gamma 2"), app("d", "Delta")];
        let d = diff(&old, &new, &set(&["a"]));
        let pkgs = |v: &[AppRef]| v.iter().map(|r| r.package.clone()).collect::<Vec<_>>();
        assert_eq!(pkgs(&d.added), ["d"]);
        assert_eq!(pkgs(&d.removed), ["b"]);
        // a: touched; c: its label changed.
        assert_eq!(pkgs(&d.updated), ["a", "c"]);
        assert!(diff(&old, &old, &BTreeSet::new()).is_empty());
    }

    #[test]
    fn presence_output_parses() {
        let out = "+org.a\n-org.b\n+org.c\r\n\n";
        assert_eq!(parse_present(out), set(&["org.a", "org.c"]));
        assert_eq!(
            present_script(&["org.a".into(), "org.b".into()]),
            "for p in org.a org.b; do if pm path $p 2>/dev/null | grep -q .; then echo +$p; else echo -$p; fi; done"
        );
    }

    #[test]
    fn fingerprints_follow_the_package_files() {
        let a = "package:/data/app/~~x/org.a-1/base.apk=org.a\n@@disabled\n";
        let b = "package:/data/app/~~y/org.a-2/base.apk=org.a\n@@disabled\n";
        let c = "package:/data/app/~~x/org.a-1/base.apk=org.a\n@@disabled\npackage:org.a\n";
        assert_eq!(fingerprint_of(a), fingerprint_of(a));
        assert_ne!(fingerprint_of(a), fingerprint_of(b));
        assert_ne!(fingerprint_of(a), fingerprint_of(c));
        // No package list at all (pm failed): no fingerprint, never "unchanged".
        assert_eq!(fingerprint_of("@@disabled\n"), None);
    }
}
