//! Background jobs for the admin actions on apps.
//!
//! A request becomes a job that runs on the hub whether or not anyone
//! watches: a closed browser tab or TUI does not stop it. Clients follow it
//! through the event stream (or by polling) and still find it for a while
//! after it ended.

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use super::admin::AppAction;

/// How long a finished job stays listed.
pub const KEEP: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    Pending,
    Running,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobItem {
    pub package: String,
    pub state: ItemState,
    pub ok: bool,
    /// Already in the wanted state before the job ran (counts as done).
    #[serde(default)]
    pub already: bool,
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobView {
    pub id: String,
    pub device: String,
    pub action: AppAction,
    pub items: Vec<JobItem>,
    pub done: bool,
    /// Seconds since the epoch.
    pub started: u64,
}

impl JobView {
    pub fn ok_count(&self) -> usize {
        self.items.iter().filter(|i| i.ok).count()
    }

    pub fn finished_count(&self) -> usize {
        self.items
            .iter()
            .filter(|i| i.state == ItemState::Done)
            .count()
    }
}

struct Entry {
    view: JobView,
    ended: Option<Instant>,
}

/// The job registry; `subscribe` yields every change of a job.
pub struct AppJobs {
    jobs: Mutex<Vec<Entry>>,
    tx: broadcast::Sender<JobView>,
}

impl Default for AppJobs {
    fn default() -> Self {
        Self::new()
    }
}

/// Output that means the app already is in the wanted state.
///
/// `pm uninstall` of a package that is not installed fails with "Unknown
/// package" or "not installed for <user>"; the wish is fulfilled, so that is
/// a success. Disabling or enabling twice already reports success.
pub fn already_done(action: AppAction, output: &str) -> Option<&'static str> {
    let out = output.to_ascii_lowercase();
    match action {
        AppAction::Uninstall | AppAction::UninstallUser
            if out.contains("unknown package") || out.contains("not installed for") =>
        {
            Some("already uninstalled")
        }
        _ => None,
    }
}

impl AppJobs {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(256);
        Self {
            jobs: Mutex::new(Vec::new()),
            tx,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<JobView> {
        self.tx.subscribe()
    }

    /// Start a job, or return the running one that already does exactly this
    /// (same device and action, all these packages). The flag tells a new job.
    pub fn submit(&self, device: &str, action: AppAction, packages: &[String]) -> (JobView, bool) {
        let mut jobs = self.jobs.lock().unwrap();
        jobs.retain(|e| e.ended.is_none_or(|t| t.elapsed() < KEEP));
        let wanted: BTreeSet<&str> = packages.iter().map(String::as_str).collect();
        if let Some(e) = jobs.iter().find(|e| {
            !e.view.done && e.view.device == device && e.view.action == action && {
                let have: BTreeSet<&str> =
                    e.view.items.iter().map(|i| i.package.as_str()).collect();
                wanted.is_subset(&have)
            }
        }) {
            return (e.view.clone(), false);
        }
        let mut seen = BTreeSet::new();
        let items = packages
            .iter()
            .filter(|p| seen.insert(p.as_str()))
            .map(|p| JobItem {
                package: p.clone(),
                state: ItemState::Pending,
                ok: false,
                already: false,
                output: String::new(),
            })
            .collect();
        let view = JobView {
            id: format!("{:016x}", rand::random::<u64>()),
            device: device.to_owned(),
            action,
            items,
            done: false,
            started: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        };
        jobs.push(Entry {
            view: view.clone(),
            ended: None,
        });
        let _ = self.tx.send(view.clone());
        (view, true)
    }

    pub fn get(&self, id: &str) -> Option<JobView> {
        let jobs = self.jobs.lock().unwrap();
        jobs.iter()
            .find(|e| e.view.id == id)
            .map(|e| e.view.clone())
    }

    /// Recent and running jobs, oldest first; of one device when given.
    pub fn list(&self, device: Option<&str>) -> Vec<JobView> {
        let mut jobs = self.jobs.lock().unwrap();
        jobs.retain(|e| e.ended.is_none_or(|t| t.elapsed() < KEEP));
        jobs.iter()
            .filter(|e| device.is_none_or(|d| e.view.device == d))
            .map(|e| e.view.clone())
            .collect()
    }

    /// Mark an item as running.
    pub fn start_item(&self, id: &str, package: &str) {
        self.update(id, |v| {
            if let Some(i) = v.items.iter_mut().find(|i| i.package == package) {
                i.state = ItemState::Running;
            }
        });
    }

    /// Record the outcome of an item; the last one ends the job.
    pub fn finish_item(&self, id: &str, package: &str, ok: bool, output: &str, already: bool) {
        self.update(id, |v| {
            if let Some(i) = v.items.iter_mut().find(|i| i.package == package) {
                i.state = ItemState::Done;
                i.ok = ok;
                i.already = already;
                i.output = output.to_owned();
            }
            v.done = v.items.iter().all(|i| i.state == ItemState::Done);
        });
    }

    fn update(&self, id: &str, f: impl FnOnce(&mut JobView)) {
        let mut jobs = self.jobs.lock().unwrap();
        let Some(e) = jobs.iter_mut().find(|e| e.view.id == id) else {
            return;
        };
        f(&mut e.view);
        if e.view.done && e.ended.is_none() {
            e.ended = Some(Instant::now());
        }
        let _ = self.tx.send(e.view.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkgs(p: &[&str]) -> Vec<String> {
        p.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn missing_package_counts_as_uninstalled() {
        assert!(
            already_done(
                AppAction::Uninstall,
                "Failure [DELETE_FAILED_INTERNAL_ERROR]\nUnknown package: a.b"
            )
            .is_some()
        );
        assert!(already_done(AppAction::UninstallUser, "Failure [not installed for 0]").is_some());
        // A core package that Android refuses to remove is a real failure.
        assert!(
            already_done(
                AppAction::UninstallUser,
                "Failure [DELETE_FAILED_INTERNAL_ERROR]"
            )
            .is_none()
        );
        assert!(already_done(AppAction::Disable, "Unknown package: a.b").is_none());
        assert!(already_done(AppAction::ClearData, "Unknown package: a.b").is_none());
    }

    #[test]
    fn identical_concurrent_requests_share_one_job() {
        let jobs = AppJobs::new();
        let (a, new_a) = jobs.submit("p11", AppAction::Uninstall, &pkgs(&["a.b", "c.d"]));
        assert!(new_a);
        let (b, new_b) = jobs.submit("p11", AppAction::Uninstall, &pkgs(&["c.d"]));
        assert!(!new_b);
        assert_eq!(a.id, b.id);
        // Another action, another device, other packages: own jobs.
        assert!(jobs.submit("p11", AppAction::Disable, &pkgs(&["a.b"])).1);
        assert!(jobs.submit("zf10", AppAction::Uninstall, &pkgs(&["a.b"])).1);
        assert!(jobs.submit("p11", AppAction::Uninstall, &pkgs(&["e.f"])).1);
    }

    #[test]
    fn job_lifecycle_and_retention() {
        let jobs = AppJobs::new();
        let mut rx = jobs.subscribe();
        let (v, _) = jobs.submit("p11", AppAction::Uninstall, &pkgs(&["a.b", "a.b", "c.d"]));
        assert_eq!(v.items.len(), 2, "duplicates collapse");
        assert!(!v.done);
        jobs.start_item(&v.id, "a.b");
        jobs.finish_item(&v.id, "a.b", true, "Success", false);
        let mid = jobs.get(&v.id).unwrap();
        assert_eq!(
            (mid.ok_count(), mid.finished_count(), mid.done),
            (1, 1, false)
        );
        jobs.finish_item(&v.id, "c.d", true, "already uninstalled", true);
        let end = jobs.get(&v.id).unwrap();
        assert!(end.done && end.items[1].already);
        assert_eq!(jobs.list(Some("p11")).len(), 1);
        assert!(jobs.list(Some("zf10")).is_empty());
        // A finished job is not shared with a later request.
        assert!(jobs.submit("p11", AppAction::Uninstall, &pkgs(&["a.b"])).1);
        // Every change was announced.
        let mut n = 0;
        while rx.try_recv().is_ok() {
            n += 1;
        }
        assert!(n >= 5, "{n}");
        // Old finished jobs expire.
        jobs.jobs.lock().unwrap()[0].ended =
            Instant::now().checked_sub(KEEP + Duration::from_secs(1));
        assert_eq!(jobs.list(None).len(), 1);
    }
}
