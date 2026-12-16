//! The scan service of a daemon: this host's scanner and the stored results.
//!
//! The hub and a cluster node both have one. The node answers the hub's `SCAN`
//! requests with it; the hub also keeps the results of the nodes in its store,
//! under the node's name.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::Result;

use super::api::{HostView, Outcome};
use super::model::Found;
use super::scanner::{
    BACKGROUND_CONCURRENCY, MANUAL_CONCURRENCY, Progress, ScanOpts, ScanReply, Scanner,
};
use super::store::{Entry, ScanStore};
use crate::adb::DeviceView;
use crate::config::Config;

/// The name of this host: results of a scan of its own networks are kept under it.
pub fn local_hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|h| h.trim().to_owned())
        .filter(|h| !h.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok().filter(|h| !h.is_empty()))
        .unwrap_or_else(|| "local".to_owned())
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub struct ScanService {
    scanner: Scanner,
    host: String,
    path: PathBuf,
    store: Mutex<ScanStore>,
}

impl ScanService {
    /// The service for `cfg`; `None` when scanning is switched off (`scan.enable`).
    pub fn new(cfg: &Config) -> Option<Arc<Self>> {
        if !cfg.scan.enable {
            return None;
        }
        let path = cfg.cache_dir.join("scan.json");
        Some(Arc::new(Self {
            scanner: Scanner::new(cfg.scan.clone()),
            host: local_hostname(),
            store: Mutex::new(ScanStore::load(&path)),
            path,
        }))
    }

    /// The name this host's own results are kept under.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Whether a scan runs here right now.
    pub fn busy(&self) -> bool {
        self.scanner.busy()
    }

    /// Look at or change the store; it is written to disk afterwards.
    pub fn with_store<R>(&self, f: impl FnOnce(&mut ScanStore) -> R) -> R {
        let mut store = self.store.lock().unwrap_or_else(|e| e.into_inner());
        let out = f(&mut store);
        if let Err(err) = store.save(&self.path) {
            tracing::warn!("cannot save the scan results: {err:#}");
        }
        out
    }

    /// A copy of the store.
    pub fn snapshot(&self) -> ScanStore {
        self.store.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Keep `found` as the latest results of `host`; returns the entries that were
    /// not in its previous scan.
    pub fn record(&self, host: &str, found: Vec<Found>) -> Vec<Entry> {
        self.with_store(|s| s.update_host(host, found, unix_now()))
    }

    /// The results of `host` with their status against `devices`, as the `result`
    /// event carries them.
    pub fn outcome(&self, host: &str, devices: &[DeviceView], problems: Vec<String>) -> Outcome {
        let store = self.snapshot();
        let results = store.rows(host, devices);
        Outcome {
            scanned_at: store.hosts.get(host).map_or(0, |h| h.scanned_at),
            new: Outcome::new_count(&results),
            host: host.to_owned(),
            results,
            problems,
        }
    }

    /// This host's own results.
    pub fn local_view(&self, devices: &[DeviceView]) -> HostView {
        let store = self.snapshot();
        HostView {
            host: self.host.clone(),
            local: true,
            online: true,
            scanned_at: store.hosts.get(&self.host).map(|h| h.scanned_at),
            scanning: self.busy(),
            results: store.rows(&self.host, devices),
        }
    }

    /// Scan this host's networks and keep the results. `manual`: somebody waits for
    /// it (more probes at once).
    pub async fn run_local(
        &self,
        opts: &ScanOpts,
        manual: bool,
        progress: &(dyn Fn(Progress) + Send + Sync),
    ) -> Result<ScanReply> {
        let concurrency = if manual {
            MANUAL_CONCURRENCY
        } else {
            BACKGROUND_CONCURRENCY
        };
        let reply = self.scanner.run(opts, concurrency, progress).await?;
        let host = self.host.clone();
        self.record(&host, reply.found.clone());
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_scanning_has_no_service() {
        let mut cfg = Config::default();
        cfg.scan.enable = false;
        assert!(ScanService::new(&cfg).is_none());
    }

    #[test]
    fn results_are_kept_on_disk() {
        let dir = std::env::temp_dir().join(format!("adbhub-svc-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = Config {
            cache_dir: dir.clone(),
            ..Config::default()
        };
        let svc = ScanService::new(&cfg).unwrap();
        let f = Found::new(
            "10.0.0.2".parse().unwrap(),
            5555,
            crate::scan::model::Source::Probe,
            crate::scan::model::ScanState::Connectable,
        );
        assert_eq!(svc.record("gk4", vec![f]).len(), 1);
        let again = ScanService::new(&cfg).unwrap();
        assert_eq!(again.snapshot().hosts["gk4"].results.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
