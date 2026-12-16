//! The latest scan results per host, what was dismissed and what was announced,
//! kept as JSON in the state directory.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::model::{Found, known_device};
use crate::adb::DeviceView;

/// A result with the times it was first and last seen on its host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    #[serde(flatten)]
    pub found: Found,
    pub first_seen: u64,
    pub last_seen: u64,
}

/// The latest scan of one host.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostScan {
    pub scanned_at: u64,
    pub results: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dismissed {
    pub host: String,
    pub target: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanStore {
    #[serde(default)]
    pub hosts: BTreeMap<String, HostScan>,
    #[serde(default)]
    pub dismissed: Vec<Dismissed>,
    /// `host target` pairs a notification was sent for, so a device that drops out
    /// of the results and returns is not announced twice.
    #[serde(default)]
    pub announced: Vec<Dismissed>,
}

/// What a result means to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Not known and not dismissed: worth a look.
    New,
    /// Already one of the devices (see `Row::device`).
    Known,
    Dismissed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    #[serde(flatten)]
    pub entry: Entry,
    pub status: Status,
    /// The id of the device it is, when `status` is `known` (`device_id` in JSON:
    /// `device` is the flattened banner's own field).
    #[serde(default, rename = "device_id")]
    pub device: Option<String>,
    /// The known device's label, to show instead of the banner's name.
    #[serde(default)]
    pub device_label: Option<String>,
    /// The known device's form factor (`phone`, `tablet`, `tv`).
    #[serde(default)]
    pub device_kind: Option<String>,
    /// The known device is online in adbhub right now (a known but offline device
    /// is not connected: it may be worth reconnecting).
    #[serde(default)]
    pub connected: bool,
}

/// The rows to show: all of them, or without the connected ones; and how many of
/// the connected ones were left out.
pub fn visible_rows(rows: &[Row], show_connected: bool) -> (Vec<&Row>, usize) {
    let hidden = if show_connected {
        0
    } else {
        rows.iter().filter(|r| r.connected).count()
    };
    let shown = rows
        .iter()
        .filter(|r| show_connected || !r.connected)
        .collect();
    (shown, hidden)
}

impl Row {
    /// The name to show: the known device's label, else the best name of the result.
    pub fn title(&self) -> String {
        self.device_label
            .clone()
            .unwrap_or_else(|| self.entry.found.title())
    }
}

impl ScanStore {
    /// Replace `host`'s results with `found`; entries already there keep their
    /// `first_seen`. Returns the results that were not in the previous scan.
    pub fn update_host(&mut self, host: &str, found: Vec<Found>, now: u64) -> Vec<Entry> {
        let old = self.hosts.remove(host).unwrap_or_default();
        let mut appeared = Vec::new();
        let results = found
            .into_iter()
            .map(|f| {
                let first_seen = old
                    .results
                    .iter()
                    .find(|e| e.found.target() == f.target())
                    .map(|e| e.first_seen);
                let entry = Entry {
                    first_seen: first_seen.unwrap_or(now),
                    last_seen: now,
                    found: f,
                };
                if first_seen.is_none() {
                    appeared.push(entry.clone());
                }
                entry
            })
            .collect();
        self.hosts.insert(
            host.to_owned(),
            HostScan {
                scanned_at: now,
                results,
            },
        );
        appeared
    }

    fn has(list: &[Dismissed], host: &str, target: &str) -> bool {
        list.iter().any(|d| d.host == host && d.target == target)
    }

    pub fn is_dismissed(&self, host: &str, target: &str) -> bool {
        Self::has(&self.dismissed, host, target)
    }

    /// Returns whether it was not dismissed before.
    pub fn dismiss(&mut self, host: &str, target: &str) -> bool {
        if self.is_dismissed(host, target) {
            return false;
        }
        self.dismissed.push(Dismissed {
            host: host.to_owned(),
            target: target.to_owned(),
        });
        true
    }

    pub fn undismiss(&mut self, host: &str, target: &str) -> bool {
        let before = self.dismissed.len();
        self.dismissed
            .retain(|d| !(d.host == host && d.target == target));
        self.dismissed.len() != before
    }

    /// Mark `host`/`target` as announced; true the first time.
    pub fn announce(&mut self, host: &str, target: &str) -> bool {
        if Self::has(&self.announced, host, target) {
            return false;
        }
        self.announced.push(Dismissed {
            host: host.to_owned(),
            target: target.to_owned(),
        });
        true
    }

    /// The results of `host` with their status against `devices`.
    pub fn rows(&self, host: &str, devices: &[DeviceView]) -> Vec<Row> {
        let Some(scan) = self.hosts.get(host) else {
            return Vec::new();
        };
        scan.results
            .iter()
            .map(|e| {
                let device = known_device(&e.found, devices);
                let known = device
                    .as_deref()
                    .and_then(|id| devices.iter().find(|d| d.id == id));
                let status = if device.is_some() {
                    Status::Known
                } else if self.is_dismissed(host, &e.found.target()) {
                    Status::Dismissed
                } else {
                    Status::New
                };
                Row {
                    entry: e.clone(),
                    status,
                    device_label: known.map(|d| d.label.clone()),
                    device_kind: known.map(|d| d.form_factor.clone()),
                    connected: known.is_some_and(|d| d.online),
                    device,
                }
            })
            .collect()
    }

    /// How many results across all hosts are new.
    pub fn new_count(&self, devices: &[DeviceView]) -> usize {
        self.hosts
            .keys()
            .flat_map(|h| self.rows(h, devices))
            .filter(|r| r.status == Status::New)
            .count()
    }

    pub fn from_json(text: &str) -> Result<Self> {
        serde_json::from_str(text).context("parsing the scan results")
    }

    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string_pretty(self).context("encoding the scan results")
    }

    /// Load `path`; a missing or unreadable file is an empty store.
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| Self::from_json(&t).ok())
            .unwrap_or_default()
    }

    /// Write to `path` through a temporary file, so a crash keeps the old results.
    pub fn save(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, self.to_json()?)
            .with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::tests::view;
    use crate::scan::model::{ScanState, Source};

    fn found(ip: &str, port: u16) -> Found {
        Found::new(ip.parse().unwrap(), port, Source::Probe, ScanState::Open)
    }

    #[test]
    fn update_keeps_first_seen_and_reports_new_entries() {
        let mut store = ScanStore::default();
        let appeared = store.update_host("fnuc", vec![found("10.0.0.2", 5555)], 100);
        assert_eq!(appeared.len(), 1);
        let appeared = store.update_host(
            "fnuc",
            vec![found("10.0.0.2", 5555), found("10.0.0.3", 5555)],
            200,
        );
        assert_eq!(appeared.len(), 1);
        assert_eq!(appeared[0].found.ip, "10.0.0.3");
        let scan = &store.hosts["fnuc"];
        assert_eq!(scan.scanned_at, 200);
        assert_eq!(
            (scan.results[0].first_seen, scan.results[0].last_seen),
            (100, 200)
        );
        assert_eq!(
            (scan.results[1].first_seen, scan.results[1].last_seen),
            (200, 200)
        );
        // Gone devices drop out of the latest results.
        store.update_host("fnuc", vec![], 300);
        assert!(store.hosts["fnuc"].results.is_empty());
    }

    #[test]
    fn hosts_are_independent() {
        let mut store = ScanStore::default();
        store.update_host("fnuc", vec![found("10.0.0.2", 5555)], 1);
        let appeared = store.update_host("gk4", vec![found("10.0.0.2", 5555)], 2);
        assert_eq!(appeared.len(), 1);
    }

    #[test]
    fn diff_tells_new_known_and_dismissed_apart() {
        let mut store = ScanStore::default();
        store.update_host(
            "fnuc",
            vec![
                found("10.0.0.2", 5555),
                found("10.0.0.3", 5555),
                found("10.0.0.4", 5555),
            ],
            1,
        );
        store.dismiss("fnuc", "10.0.0.3:5555");
        let mut zf10 = view("zf10", "device", Some("tcp"), None);
        zf10.connect_targets = vec!["10.0.0.2:5555".into()];
        let rows = store.rows("fnuc", &[zf10.clone()]);
        assert_eq!(rows[0].status, Status::Known);
        assert_eq!(rows[0].device.as_deref(), Some("zf10"));
        assert_eq!(rows[1].status, Status::Dismissed);
        assert_eq!(rows[2].status, Status::New);
        assert_eq!(store.new_count(&[zf10]), 1);
        assert!(store.rows("gk4", &[]).is_empty());
        // Dismissal is per host and can be undone.
        assert!(!store.is_dismissed("gk4", "10.0.0.3:5555"));
        assert!(!store.dismiss("fnuc", "10.0.0.3:5555"));
        assert!(store.undismiss("fnuc", "10.0.0.3:5555"));
        assert!(!store.undismiss("fnuc", "10.0.0.3:5555"));
    }

    #[test]
    fn a_device_that_becomes_known_is_no_longer_new() {
        let mut store = ScanStore::default();
        store.update_host("fnuc", vec![found("10.0.0.2", 5555)], 1);
        assert_eq!(store.new_count(&[]), 1);
        let mut d = view("zf10", "device", Some("tcp"), None);
        d.serial = Some("10.0.0.2:5555".into());
        assert_eq!(store.new_count(&[d]), 0);
    }

    #[test]
    fn learned_addresses_turn_cached_results_known() {
        let mut store = ScanStore::default();
        store.update_host("fnuc", vec![found("192.0.2.20", 5555)], 1);
        store.update_host("gk4", vec![found("192.0.2.20", 5555)], 1);
        let mut d = view("px5", "device", Some("usb"), None);
        d.connect_targets = vec!["phone.example:5555".into()];
        assert_eq!(store.new_count(std::slice::from_ref(&d)), 2);
        // The hostname resolves, or the device reports the address: the results
        // already in the store flip to known without a new scan.
        d.addresses = vec!["192.0.2.20".into()];
        assert_eq!(store.new_count(std::slice::from_ref(&d)), 0);
        let rows = store.rows("fnuc", &[d]);
        assert_eq!(rows[0].status, Status::Known);
        assert_eq!(rows[0].device.as_deref(), Some("px5"));
    }

    #[test]
    fn announcements_happen_once() {
        let mut store = ScanStore::default();
        assert!(store.announce("fnuc", "10.0.0.2:5555"));
        assert!(!store.announce("fnuc", "10.0.0.2:5555"));
        assert!(store.announce("gk4", "10.0.0.2:5555"));
    }

    #[test]
    fn a_row_keeps_the_banner_device_and_the_known_device_apart() {
        let mut f = found("10.0.0.2", 5555);
        f.device = Some("flame".into());
        let row = Row {
            entry: Entry {
                found: f,
                first_seen: 1,
                last_seen: 2,
            },
            status: Status::Known,
            device: Some("zf10".into()),
            device_label: Some("Living room".into()),
            device_kind: Some("tv".into()),
            connected: false,
        };
        let json = serde_json::to_value(&row).unwrap();
        assert_eq!(json["device"], "flame");
        assert_eq!(json["device_id"], "zf10");
        assert_eq!(serde_json::from_value::<Row>(json).unwrap(), row);
    }

    #[test]
    fn persistence_round_trips() {
        let mut store = ScanStore::default();
        let mut f = found("10.0.0.2", 5555);
        f.model = Some("Pixel".into());
        f.tls = true;
        store.update_host("fnuc", vec![f], 42);
        store.dismiss("fnuc", "10.0.0.9:5555");
        store.announce("fnuc", "10.0.0.2:5555");
        let back = ScanStore::from_json(&store.to_json().unwrap()).unwrap();
        assert_eq!(back, store);

        let dir = std::env::temp_dir().join(format!("adbhub-scan-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("scan.json");
        assert_eq!(ScanStore::load(&path), ScanStore::default());
        store.save(&path).unwrap();
        assert_eq!(ScanStore::load(&path), store);
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(ScanStore::load(&path), ScanStore::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rows_serialize_flat_with_a_status_and_read_back() {
        let mut store = ScanStore::default();
        store.update_host("fnuc", vec![found("10.0.0.2", 5555)], 1);
        let mut d = view("zf10", "device", Some("tcp"), None);
        d.serial = Some("10.0.0.2:5555".into());
        let row = store.rows("fnuc", &[d]).remove(0);
        let json = serde_json::to_value(&row).unwrap();
        let back: Row = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(back, row);
        assert_eq!(json["ip"], "10.0.0.2");
        assert_eq!(json["status"], "known");
        assert_eq!(json["device_id"], "zf10");
        assert_eq!(json["first_seen"], 1);
    }

    #[test]
    fn connected_rows_are_known_and_online_and_can_be_hidden() {
        let mut store = ScanStore::default();
        store.update_host(
            "fnuc",
            vec![
                found("10.0.0.2", 5555),
                found("10.0.0.3", 5555),
                found("10.0.0.4", 5555),
            ],
            1,
        );
        let mut on = view("on", "device", Some("tcp"), None);
        on.serial = Some("10.0.0.2:5555".into());
        on.online = true;
        let mut off = view("off", "offline", Some("tcp"), None);
        off.serial = Some("10.0.0.3:5555".into());
        off.online = false;
        let rows = store.rows("fnuc", &[on, off]);
        assert_eq!(
            rows.iter().map(|r| r.connected).collect::<Vec<_>>(),
            [true, false, false]
        );
        assert_eq!(rows[1].status, Status::Known);
        let (shown, hidden) = visible_rows(&rows, false);
        assert_eq!(shown.len(), 2);
        assert_eq!(hidden, 1);
        let (shown, hidden) = visible_rows(&rows, true);
        assert_eq!((shown.len(), hidden), (3, 0));
        // The badge counts new results only, whatever is hidden.
        assert_eq!(rows.iter().filter(|r| r.status == Status::New).count(), 1);
        // Rows from before the field existed read as not connected.
        let mut json = serde_json::to_value(&rows[0]).unwrap();
        json.as_object_mut().unwrap().remove("connected");
        assert!(!serde_json::from_value::<Row>(json).unwrap().connected);
    }
}
