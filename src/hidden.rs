//! What each device's notification view hides, kept by the hub so the web
//! UI, the TUI and the CLI agree and it survives reloads. Hiding is a view
//! setting: the notification stays on the device.
//!
//! Single notifications are remembered by the key Android gives them (it
//! survives updates of the notification) and forgotten once the notification
//! is gone from the device (`prune`, `forget`). Apps and channels are rules
//! and stay until they are removed.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Result, bail};
use tokio::sync::broadcast;
use tracing::warn;

use crate::notifications::{HiddenBy, HiddenRules};

/// Most hidden notifications, apps or channels per device each.
const MAX_ENTRIES: usize = 2000;

/// What to hide or show again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Notification(String),
    App(String),
    /// `package:channel`
    Channel(String),
}

impl Target {
    #[cfg(test)]
    pub fn channel(pkg: &str, channel: &str) -> Self {
        Self::Channel(crate::notifications::channel_rule(pkg, channel))
    }
}

pub struct HiddenStore {
    path: Option<PathBuf>,
    devices: Mutex<HashMap<String, HiddenRules>>,
    /// The device whose rules changed.
    changed: broadcast::Sender<String>,
}

impl HiddenStore {
    /// Loads `<cache_dir>/hidden-notifications.json` (empty when missing).
    pub fn load(cache_dir: &Path) -> Self {
        let path = cache_dir.join("hidden-notifications.json");
        let devices = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Self::with(Some(path), devices)
    }

    /// A store that is not saved.
    #[cfg(test)]
    pub fn in_memory() -> Self {
        Self::with(None, HashMap::new())
    }

    fn with(path: Option<PathBuf>, devices: HashMap<String, HiddenRules>) -> Self {
        Self {
            path,
            devices: Mutex::new(devices),
            changed: broadcast::channel(32).0,
        }
    }

    /// Changes, as the id of the device they concern.
    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.changed.subscribe()
    }

    pub fn rules(&self, device: &str) -> HiddenRules {
        self.lock().get(device).cloned().unwrap_or_default()
    }

    /// Why a notification is hidden on `device`.
    pub fn reason(
        &self,
        device: &str,
        key: &str,
        pkg: &str,
        channel: Option<&str>,
    ) -> Option<HiddenBy> {
        self.lock().get(device)?.reason(key, pkg, channel)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, HiddenRules>> {
        self.devices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Hides (`hide`) or shows again `target`; whether anything changed.
    pub fn set(&self, device: &str, target: &Target, hide: bool) -> Result<bool> {
        let changed = {
            let mut all = self.lock();
            let rules = all.entry(device.to_owned()).or_default();
            let set = match target {
                Target::Notification(_) => &mut rules.notifications,
                Target::App(_) => &mut rules.apps,
                Target::Channel(_) => &mut rules.channels,
            };
            let value = match target {
                Target::Notification(v) | Target::App(v) | Target::Channel(v) => v,
            };
            let changed = if hide {
                if !set.contains(value) && set.len() >= MAX_ENTRIES {
                    bail!("too many hidden entries");
                }
                set.insert(value.clone())
            } else {
                set.remove(value)
            };
            if rules.is_empty() {
                all.remove(device);
            }
            changed
        };
        if changed {
            self.save_and_announce(device);
        }
        Ok(changed)
    }

    /// Forgets hidden notifications that are not in `present` (the keys the
    /// device has now); how many were dropped. Apps and channels stay.
    pub fn prune(&self, device: &str, present: &HashSet<String>) -> usize {
        let dropped = {
            let mut all = self.lock();
            let Some(rules) = all.get_mut(device) else {
                return 0;
            };
            let before = rules.notifications.len();
            rules.notifications.retain(|k| present.contains(k));
            let dropped = before - rules.notifications.len();
            if rules.is_empty() {
                all.remove(device);
            }
            dropped
        };
        if dropped > 0 {
            self.save_and_announce(device);
        }
        dropped
    }

    /// The device removed a notification: forget its hide.
    pub fn forget(&self, device: &str, key: &str) {
        let _ = self.set(device, &Target::Notification(key.to_owned()), false);
    }

    fn save_and_announce(&self, device: &str) {
        if let Some(path) = &self.path {
            let json = serde_json::to_string_pretty(&*self.lock()).unwrap_or_default();
            let tmp = path.with_extension("json.tmp");
            if let Err(e) = std::fs::write(&tmp, json).and_then(|()| std::fs::rename(&tmp, path)) {
                warn!(path = %path.display(), "saving hidden notifications: {e}");
            }
        }
        let _ = self.changed.send(device.to_owned());
    }

    #[cfg(test)]
    fn devices(&self) -> Vec<String> {
        self.lock().keys().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(k: &str) -> Target {
        Target::Notification(k.into())
    }

    #[test]
    fn hides_and_unhides_each_kind() {
        let s = HiddenStore::in_memory();
        assert!(s.set("d", &n("k"), true).unwrap());
        assert!(!s.set("d", &n("k"), true).unwrap());
        assert!(s.set("d", &Target::App("a.b".into()), true).unwrap());
        assert!(s.set("d", &Target::channel("a.b", "promo"), true).unwrap());
        let r = s.rules("d");
        assert_eq!(r.notifications.len() + r.apps.len() + r.channels.len(), 3);
        assert_eq!(s.reason("d", "x", "a.b", Some("c")), Some(HiddenBy::App));
        assert!(s.set("d", &Target::App("a.b".into()), false).unwrap());
        assert_eq!(
            s.reason("d", "x", "a.b", Some("promo")),
            Some(HiddenBy::Channel)
        );
        assert_eq!(s.reason("other", "k", "a.b", None), None);
        assert!(!s.set("d", &n("zz"), false).unwrap());
    }

    #[test]
    fn pruning_drops_gone_notifications_but_keeps_rules() {
        let s = HiddenStore::in_memory();
        s.set("d", &n("gone"), true).unwrap();
        s.set("d", &n("here"), true).unwrap();
        s.set("d", &Target::App("a.b".into()), true).unwrap();
        let present: HashSet<String> = ["here".to_owned()].into();
        assert_eq!(s.prune("d", &present), 1);
        let r = s.rules("d");
        assert_eq!(r.notifications.iter().collect::<Vec<_>>(), ["here"]);
        assert!(r.apps.contains("a.b"));
        assert_eq!(s.prune("d", &present), 0);
        s.forget("d", "here");
        s.set("d", &Target::App("a.b".into()), false).unwrap();
        // Nothing left: the device's entry goes away entirely.
        assert!(s.devices().is_empty());
    }

    #[test]
    fn announces_changes_and_persists() {
        let dir = std::env::temp_dir().join(format!("adbhub-hidden-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = HiddenStore::load(&dir);
        let mut rx = s.subscribe();
        s.set("d", &n("k"), true).unwrap();
        assert_eq!(rx.try_recv().unwrap(), "d");
        // A no-op change stays quiet.
        s.set("d", &n("k"), true).unwrap();
        assert!(rx.try_recv().is_err());
        let again = HiddenStore::load(&dir);
        assert!(again.rules("d").notifications.contains("k"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn is_bounded() {
        let s = HiddenStore::in_memory();
        for i in 0..MAX_ENTRIES {
            s.set("d", &n(&format!("k{i}")), true).unwrap();
        }
        assert!(s.set("d", &n("one-more"), true).is_err());
        assert!(s.set("d", &n("k1"), false).unwrap());
        assert!(s.set("d", &n("one-more"), true).is_ok());
    }
}
