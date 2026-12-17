//! Keeps each device's app list current.
//!
//! For every online device whose list was read before, a task follows the
//! device:
//!
//! - when it comes online the list is read again (anything may have changed
//!   while it was away);
//! - a package watcher ([`crate::pkgwatch`], running on the device) names the
//!   packages that were installed, removed, updated, enabled or disabled; a
//!   burst of those is batched and only the affected entries are refreshed;
//! - every `apps.refresh_interval` (15 minutes) a cheap fingerprint of the
//!   device's packages is compared with the last one and the list is read
//!   again when it differs. That is the fallback for a device that cannot run
//!   the watcher (Android 7 and older, a watcher that keeps dying), and it
//!   covers changes the watcher cannot see;
//! - a watcher that ended is started again after a growing pause, and the
//!   list is checked against the fingerprint first, so nothing it missed
//!   stays missed.
//!
//! Every refresh tells the viewers (`AppCatalog::subscribe`: the web UI's
//! events socket; the TUI polls the generation).

use std::collections::HashMap;
use std::future::pending;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until};
use tracing::{debug, info, warn};

use crate::adb::DeviceView;
use crate::apps::refresh;
use crate::pkgwatch::{self, Coalescer, Update, Watcher};
use crate::web::AppState;

/// What the list is checked against every, unless configured.
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(15 * 60);
/// First pause before a dead watcher is started again; it doubles up to
/// [`RETRY_MAX`] and starts over once a watcher reports itself ready.
const RETRY_MIN: Duration = Duration::from_secs(15);
const RETRY_MAX: Duration = Duration::from_secs(30 * 60);

/// What follows one device.
pub trait Backend {
    /// Reads the whole list again.
    async fn refresh_all(&self) -> Result<()>;
    /// Refreshes the entries of these packages.
    async fn refresh_packages(&self, packages: &[String]) -> Result<()>;
    /// A value that changes when the device's packages do.
    async fn fingerprint(&self) -> Result<String>;
    /// Starts the package watcher.
    fn watch(&self) -> Watcher;
}

async fn until(t: Option<Instant>) {
    match t {
        Some(t) => sleep_until(t).await,
        None => pending().await,
    }
}

async fn next_update(w: &mut Option<Watcher>) -> Option<Update> {
    match w {
        Some(w) => w.rx.recv().await,
        None => pending().await,
    }
}

/// Follows one device until the task is dropped. `period`: the fingerprint
/// check (`None`: never).
pub async fn run_device<B: Backend>(b: &B, period: Option<Duration>) {
    // The fingerprint of the packages the list was last made from.
    let mut fp: Option<String> = None;
    let mut watcher: Option<Watcher> = None;
    let mut retry_at: Option<Instant> = Some(Instant::now());
    let mut backoff = RETRY_MIN;
    let mut batch = Coalescer::default();
    let mut next_check = period.map(|p| Instant::now() + p);
    let mut first = true;
    loop {
        tokio::select! {
            update = next_update(&mut watcher) => match update {
                Some(Update::Ready) => backoff = RETRY_MIN,
                Some(Update::Changed(p)) => batch.push(&p, Instant::now()),
                Some(Update::Unavailable(why)) => {
                    debug!("package watcher unavailable: {why}");
                    watcher = None;
                    retry_at = Some(Instant::now() + backoff);
                    backoff = (backoff * 2).min(RETRY_MAX);
                }
                None => {
                    watcher = None;
                    retry_at = Some(Instant::now() + backoff);
                    backoff = (backoff * 2).min(RETRY_MAX);
                }
            },
            () = until(batch.deadline()) => {
                if let Some(packages) = batch.take_due(Instant::now()) {
                    // The fingerprint first: a change during the refresh then
                    // shows up at the next check instead of being hidden.
                    let before = b.fingerprint().await.ok();
                    match b.refresh_packages(&packages).await {
                        Ok(()) => fp = before,
                        Err(err) => {
                            warn!("refreshing {} package(s): {err:#}", packages.len());
                            fp = None;
                        }
                    }
                }
            }
            () = until(retry_at) => {
                retry_at = None;
                // On the first start (the device just came online) the list is
                // read at once; after a watcher ended, only if something differs.
                if first {
                    first = false;
                    full(b, &mut fp).await;
                } else {
                    check(b, &mut fp).await;
                }
                watcher = Some(b.watch());
            }
            () = until(next_check) => {
                next_check = period.map(|p| Instant::now() + p);
                check(b, &mut fp).await;
            }
        }
    }
}

/// Reads the list again and remembers what it was made from.
async fn full<B: Backend>(b: &B, fp: &mut Option<String>) {
    let before = b.fingerprint().await.ok();
    match b.refresh_all().await {
        Ok(()) => *fp = before,
        Err(err) => {
            warn!("refreshing the app list: {err:#}");
            *fp = None;
        }
    }
}

/// Reads the list again when the device's packages are not what it was made from.
async fn check<B: Backend>(b: &B, fp: &mut Option<String>) {
    match b.fingerprint().await {
        Ok(now) if fp.as_deref() == Some(now.as_str()) => {}
        Ok(_) => full(b, fp).await,
        Err(err) => debug!("package fingerprint: {err:#}"),
    }
}

struct Device {
    state: Arc<AppState>,
    id: String,
    serial: String,
    adb: crate::adb::AdbClient,
}

impl Backend for Device {
    async fn refresh_all(&self) -> Result<()> {
        let diff = self
            .state
            .apps
            .refresh_all(&self.adb, &self.id, &self.serial)
            .await?;
        if let Some(d) = diff.filter(|d| !d.is_empty()) {
            info!(device = %self.id, added = d.added.len(), removed = d.removed.len(), updated = d.updated.len(), "app list refreshed");
        }
        Ok(())
    }

    async fn refresh_packages(&self, packages: &[String]) -> Result<()> {
        let diff = self
            .state
            .apps
            .refresh_packages(&self.adb, &self.id, &self.serial, packages)
            .await?;
        if let Some(d) = diff {
            info!(device = %self.id, packages = packages.len(), added = d.added.len(), removed = d.removed.len(), updated = d.updated.len(), "app list updated");
        }
        Ok(())
    }

    async fn fingerprint(&self) -> Result<String> {
        refresh::fingerprint(&self.adb, &self.serial).await
    }

    fn watch(&self) -> Watcher {
        pkgwatch::spawn(self.adb.clone(), self.serial.clone())
    }
}

/// Starts following the devices as they come online.
pub fn spawn(state: Arc<AppState>, period: Option<Duration>) {
    tokio::spawn(async move {
        // device id -> (serial it runs for, its task)
        let mut running: HashMap<String, (String, JoinHandle<()>)> = HashMap::new();
        let mut rx = state.registry.subscribe();
        let mut recheck = tokio::time::interval(Duration::from_secs(60));
        loop {
            let views = tokio::select! {
                got = rx.recv() => match got {
                    Ok(v) => v,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => state.registry.snapshot().await,
                    Err(_) => return,
                },
                // A list read for the first time makes its device known.
                _ = recheck.tick() => state.registry.snapshot().await,
            };
            reconcile(&state, period, &mut running, &views).await;
        }
    });
}

async fn reconcile(
    state: &Arc<AppState>,
    period: Option<Duration>,
    running: &mut HashMap<String, (String, JoinHandle<()>)>,
    views: &[DeviceView],
) {
    let wanted: HashMap<&str, &str> = views
        .iter()
        .filter(|v| v.online)
        .filter_map(|v| Some((v.id.as_str(), v.serial.as_deref()?)))
        .collect();
    running.retain(|id, (serial, task)| {
        let keep = wanted.get(id.as_str()) == Some(&serial.as_str()) && !task.is_finished();
        if !keep {
            task.abort();
        }
        keep
    });
    for (id, serial) in wanted {
        if running.contains_key(id) || !state.apps.is_known(id) {
            continue;
        }
        let Ok(dev) = state.registry.resolve(id).await else {
            continue;
        };
        let backend = Device {
            state: state.clone(),
            id: id.to_owned(),
            serial: serial.to_owned(),
            adb: state.registry.adb_for(&dev).clone(),
        };
        let task = tokio::spawn(async move { run_device(&backend, period).await });
        running.insert(id.to_owned(), (serial.to_owned(), task));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tokio::sync::mpsc;

    /// Records what the loop asks for; the fingerprint is whatever the test sets.
    struct Fake {
        calls: Mutex<Vec<String>>,
        fingerprint: Mutex<String>,
        senders: Mutex<Vec<mpsc::UnboundedSender<Update>>>,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                fingerprint: Mutex::new("fp1".to_owned()),
                senders: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }

        fn send(&self, watcher: usize, u: Update) {
            self.senders.lock().unwrap()[watcher].send(u).unwrap();
        }

        /// The watcher ends (the stream closed).
        fn end(&self, watcher: usize) {
            let _ = self.senders.lock().unwrap().remove(watcher);
        }
    }

    impl Backend for Fake {
        async fn refresh_all(&self) -> Result<()> {
            self.calls.lock().unwrap().push("all".into());
            Ok(())
        }

        async fn refresh_packages(&self, packages: &[String]) -> Result<()> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("packages {}", packages.join(",")));
            Ok(())
        }

        async fn fingerprint(&self) -> Result<String> {
            Ok(self.fingerprint.lock().unwrap().clone())
        }

        fn watch(&self) -> Watcher {
            let (tx, rx) = mpsc::unbounded_channel();
            self.calls.lock().unwrap().push("watch".into());
            self.senders.lock().unwrap().push(tx);
            Watcher::for_test(rx)
        }
    }

    /// Lets the loop run until it waits for time or input.
    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    async fn step(ms: u64) {
        // What was sent is taken in before the clock moves.
        settle().await;
        tokio::time::advance(Duration::from_millis(ms)).await;
        settle().await;
    }

    #[tokio::test(start_paused = true)]
    async fn reads_the_list_when_the_device_comes_online_and_starts_the_watcher() {
        let f = Fake::new();
        let run = run_device(&f, None);
        tokio::pin!(run);
        tokio::select! { () = &mut run => {}, () = settle() => {} }
        assert_eq!(f.calls(), ["all", "watch"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_burst_of_changes_is_one_partial_refresh() {
        let f = Fake::new();
        let run = run_device(&f, None);
        tokio::pin!(run);
        let drive = async {
            settle().await;
            f.send(0, Update::Ready);
            // An update: removed + added + replaced, the same package.
            for _ in 0..3 {
                f.send(0, Update::Changed("org.a".into()));
                step(100).await;
            }
            f.send(0, Update::Changed("org.b".into()));
            step(1000).await;
            // Still within the quiet time: nothing yet.
            assert_eq!(f.calls(), ["all", "watch"]);
            step(1000).await;
        };
        tokio::select! { () = &mut run => {}, () = drive => {} }
        assert_eq!(f.calls(), ["all", "watch", "packages org.a,org.b"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_restarted_watcher_reads_the_list_only_if_packages_changed_meanwhile() {
        let f = Fake::new();
        let run = run_device(&f, None);
        tokio::pin!(run);
        let drive = async {
            settle().await;
            f.end(0);
            settle().await;
            // Nothing changed while the watcher was away: it is restarted, no read.
            step(16_000).await;
            assert_eq!(f.calls(), ["all", "watch", "watch"]);
            // It dies again, and this time a package changed in the meantime.
            f.end(0);
            settle().await;
            *f.fingerprint.lock().unwrap() = "fp2".into();
            step(31_000).await;
        };
        tokio::select! { () = &mut run => {}, () = drive => {} }
        assert_eq!(f.calls(), ["all", "watch", "watch", "all", "watch"]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_periodic_check_reads_the_list_when_the_fingerprint_moved() {
        let f = Fake::new();
        let run = run_device(&f, Some(Duration::from_secs(900)));
        tokio::pin!(run);
        let drive = async {
            settle().await;
            // Nothing changed: the check costs one fingerprint, no read.
            step(900_000).await;
            assert_eq!(f.calls(), ["all", "watch"]);
            // Something changed that the watcher did not report.
            *f.fingerprint.lock().unwrap() = "fp2".into();
            step(900_000).await;
            // And now it is up to date again.
            step(900_000).await;
        };
        tokio::select! { () = &mut run => {}, () = drive => {} }
        assert_eq!(f.calls(), ["all", "watch", "all"]);
    }
}
