//! Keep-awake: adbhub, not scrcpy, owns the device's "stay awake while
//! plugged in" setting while a stream asks for it.
//!
//! scrcpy's own `stay_awake` reads the setting when its server starts and
//! restores that "original" when the server exits. With restarts and
//! overlapping sessions a new server reads the value an earlier one set and
//! restores it, so the device stayed on forever. Here the first keep-awake
//! session of a device saves the real value (once, in `keepawake.json` in the
//! cache directory), sets [`KEEP_VALUE`], and the last one puts the saved value
//! back and deletes the record. Records that outlive the process (a crash, a
//! device that was offline) are restored by [`KeepAwake::recover`].

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tracing::{info, warn};

use crate::adb::AdbClient;

/// `stay_on_while_plugged_in` bitmask: AC | USB | wireless.
pub const KEEP_VALUE: &str = "7";
const GET: &str = "settings get global stay_on_while_plugged_in";

/// The setting as the device reports it: a number, or `null` when unset.
fn normalize(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.parse::<u32>().is_ok() {
        Some(raw.to_owned())
    } else if raw == "null" {
        Some("null".to_owned())
    } else {
        None
    }
}

fn restore_cmd(original: &str) -> String {
    if original == "null" {
        "settings delete global stay_on_while_plugged_in".to_owned()
    } else {
        format!("settings put global stay_on_while_plugged_in {original}")
    }
}

/// The bookkeeping, without any I/O: saved original values per device and
/// how many keep-awake sessions hold each device.
#[derive(Debug, Default, PartialEq)]
pub struct Ledger {
    saved: BTreeMap<String, String>,
    holders: HashMap<String, usize>,
}

impl Ledger {
    pub fn from_saved(saved: BTreeMap<String, String>) -> Self {
        Self {
            saved,
            holders: HashMap::new(),
        }
    }

    /// A session takes hold of `id`. Returns whether the device still has to
    /// be engaged (no original saved yet).
    pub fn acquire(&mut self, id: &str) -> bool {
        *self.holders.entry(id.to_owned()).or_default() += 1;
        !self.saved.contains_key(id)
    }

    /// Saves `current` as the original of `id` unless one is saved already
    /// (a later value may be our own). Returns whether it was saved.
    pub fn save_original(&mut self, id: &str, current: &str) -> bool {
        if self.saved.contains_key(id) {
            return false;
        }
        self.saved.insert(id.to_owned(), current.to_owned());
        true
    }

    /// A session lets go. The last one returns the value to restore.
    pub fn release(&mut self, id: &str) -> Option<String> {
        let n = self.holders.get_mut(id)?;
        *n = n.saturating_sub(1);
        if *n > 0 {
            return None;
        }
        self.holders.remove(id);
        self.saved.get(id).cloned()
    }

    /// The restore succeeded: forget the record.
    pub fn settled(&mut self, id: &str) {
        if !self.holders.contains_key(id) {
            self.saved.remove(id);
        }
    }

    /// Records nobody holds: left over from a crash or a failed restore.
    pub fn orphans(&self) -> Vec<(String, String)> {
        self.saved
            .iter()
            .filter(|(id, _)| !self.holders.contains_key(*id))
            .map(|(id, v)| (id.clone(), v.clone()))
            .collect()
    }

    pub fn held(&self, id: &str) -> bool {
        self.holders.contains_key(id)
    }

    pub fn saved(&self) -> &BTreeMap<String, String> {
        &self.saved
    }
}

pub struct KeepAwake {
    path: PathBuf,
    ledger: tokio::sync::Mutex<Ledger>,
}

impl KeepAwake {
    pub fn load(cache_dir: &Path) -> Arc<Self> {
        let path = cache_dir.join("keepawake.json");
        let saved = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Arc::new(Self {
            path,
            ledger: tokio::sync::Mutex::new(Ledger::from_saved(saved)),
        })
    }

    fn persist(&self, ledger: &Ledger) {
        let result = if ledger.saved().is_empty() {
            match std::fs::remove_file(&self.path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        } else {
            serde_json::to_vec(ledger.saved())
                .map_err(std::io::Error::other)
                .and_then(|b| std::fs::write(&self.path, b))
        };
        if let Err(err) = result {
            warn!("could not store the keep-awake record: {err}");
        }
    }

    /// Whether adbhub currently keeps `id` awake.
    pub async fn active(&self, id: &str) -> bool {
        self.ledger.lock().await.held(id)
    }

    /// Takes hold of the device. A failure to read or set the value is
    /// logged, not fatal: the stream works without keep-awake.
    pub async fn acquire(self: &Arc<Self>, adb: &AdbClient, serial: &str, id: &str) -> Hold {
        let mut ledger = self.ledger.lock().await;
        if ledger.acquire(id) {
            match adb.shell(serial, GET).await.map(|o| normalize(&o)) {
                Ok(Some(current)) => {
                    ledger.save_original(id, &current);
                    self.persist(&ledger);
                    let cmd = format!("settings put global stay_on_while_plugged_in {KEEP_VALUE}");
                    if let Err(err) = adb.shell(serial, &cmd).await {
                        warn!(%id, "keep-awake: could not set the value: {err:#}");
                    }
                }
                Ok(None) => warn!(%id, "keep-awake: unexpected stay-on value"),
                Err(err) => warn!(%id, "keep-awake: could not read the value: {err:#}"),
            }
        }
        Hold {
            owner: self.clone(),
            adb: adb.clone(),
            serial: serial.to_owned(),
            id: id.to_owned(),
        }
    }

    async fn release(&self, adb: &AdbClient, serial: &str, id: &str) {
        let mut ledger = self.ledger.lock().await;
        let Some(original) = ledger.release(id) else {
            return;
        };
        match adb.shell(serial, &restore_cmd(&original)).await {
            Ok(_) => {
                ledger.settled(id);
                self.persist(&ledger);
                info!(%id, "keep-awake: restored the stay-on setting");
            }
            Err(err) => warn!(%id, "keep-awake: restore failed, will retry: {err:#}"),
        }
    }

    /// Restores every record nobody holds whose device is reachable:
    /// `target` maps a device id to its adb client and serial, `None` when
    /// it is offline (it is retried on the next call).
    pub async fn recover<F, Fut>(&self, target: F)
    where
        F: Fn(String) -> Fut,
        Fut: std::future::Future<Output = Option<(AdbClient, String)>>,
    {
        let orphans = self.ledger.lock().await.orphans();
        for (id, original) in orphans {
            let Some((adb, serial)) = target(id.clone()).await else {
                continue;
            };
            let mut ledger = self.ledger.lock().await;
            if ledger.held(&id) {
                continue;
            }
            match adb.shell(&serial, &restore_cmd(&original)).await {
                Ok(_) => {
                    ledger.settled(&id);
                    self.persist(&ledger);
                    info!(%id, "keep-awake: recovered the stay-on setting");
                }
                Err(err) => warn!(%id, "keep-awake: recovery failed: {err:#}"),
            }
        }
    }
}

/// One keep-awake session. Dropping it lets go of the device; the last one
/// puts the original value back.
pub struct Hold {
    owner: Arc<KeepAwake>,
    adb: AdbClient,
    serial: String,
    id: String,
}

impl Drop for Hold {
    fn drop(&mut self) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (owner, adb, serial, id) = (
            self.owner.clone(),
            self.adb.clone(),
            self.serial.clone(),
            self.id.clone(),
        );
        rt.spawn(async move { owner.release(&adb, &serial, &id).await });
    }
}

/// Spawns the recovery loop: once at start and then every half minute, so a
/// device that was offline gets its value back when it returns.
pub fn spawn_recovery(state: Arc<crate::web::AppState>) {
    tokio::spawn(async move {
        loop {
            let s = state.clone();
            state
                .keep_awake
                .recover(move |id| {
                    let s = s.clone();
                    async move {
                        let dev = s.registry.resolve(&id).await.ok()?;
                        dev.is_online()
                            .then(|| (s.registry.adb_for(&dev).clone(), dev.serial.clone()))
                    }
                })
                .await;
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_session_saves_the_original() {
        let mut l = Ledger::default();
        assert!(l.acquire("tv"));
        assert!(l.save_original("tv", "0"));
        assert_eq!(l.saved().get("tv").map(String::as_str), Some("0"));
    }

    #[test]
    fn nested_sessions_do_not_overwrite_it() {
        let mut l = Ledger::default();
        assert!(l.acquire("tv"));
        l.save_original("tv", "0");
        // The second session finds a record: nothing to engage, and even a
        // read of our own value would not replace it.
        assert!(!l.acquire("tv"));
        assert!(!l.save_original("tv", KEEP_VALUE));
        assert_eq!(l.saved()["tv"], "0");
        assert_eq!(l.release("tv"), None, "one session is left");
    }

    #[test]
    fn the_last_session_restores_and_forgets() {
        let mut l = Ledger::default();
        l.acquire("tv");
        l.save_original("tv", "2");
        l.acquire("tv");
        assert_eq!(l.release("tv"), None);
        assert_eq!(l.release("tv").as_deref(), Some("2"));
        l.settled("tv");
        assert!(l.saved().is_empty());
        // The next round saves afresh.
        assert!(l.acquire("tv"));
    }

    #[test]
    fn a_failed_restore_keeps_the_record() {
        let mut l = Ledger::default();
        l.acquire("tv");
        l.save_original("tv", "0");
        assert_eq!(l.release("tv").as_deref(), Some("0"));
        // No `settled`: the device was offline.
        assert_eq!(l.orphans(), vec![("tv".to_owned(), "0".to_owned())]);
    }

    #[test]
    fn startup_recovery_finds_records_without_sessions() {
        let l = Ledger::from_saved(BTreeMap::from([("tv".to_owned(), "0".to_owned())]));
        assert_eq!(l.orphans().len(), 1);
        let mut l = l;
        // A session that starts first owns the record: not an orphan.
        assert!(!l.acquire("tv"));
        assert!(l.orphans().is_empty());
        assert_eq!(l.release("tv").as_deref(), Some("0"));
    }

    #[test]
    fn a_leftover_record_beats_the_value_on_the_device() {
        // After a crash the device still shows our 7; the record has the truth.
        let mut l = Ledger::from_saved(BTreeMap::from([("tv".to_owned(), "0".to_owned())]));
        assert!(
            !l.acquire("tv"),
            "a record exists: nothing is read or saved"
        );
        assert!(!l.save_original("tv", KEEP_VALUE));
        assert_eq!(l.release("tv").as_deref(), Some("0"));
    }

    #[test]
    fn devices_are_independent() {
        let mut l = Ledger::default();
        l.acquire("a");
        l.save_original("a", "1");
        l.acquire("b");
        l.save_original("b", "null");
        assert_eq!(l.release("a").as_deref(), Some("1"));
        assert!(l.held("b"));
    }

    #[test]
    fn values_are_normalized() {
        assert_eq!(normalize("7\n").as_deref(), Some("7"));
        assert_eq!(normalize("null\n").as_deref(), Some("null"));
        assert_eq!(normalize("Error: x; rm"), None);
        assert!(restore_cmd("null").contains("delete"));
        assert!(restore_cmd("3").ends_with(" 3"));
    }
}
