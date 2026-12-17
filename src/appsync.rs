//! Keeps each device's app list current.
//!
//! For every online device whose list was read before, a task follows the
//! device:
//!
//! - when it comes online the list is read again (anything may have changed
//!   while it was away);
//! - the packages that were installed, removed, updated, enabled or disabled
//!   are reported by one of two sources ([`crate::pkgwatch`]): the helper app,
//!   which receives the package broadcasts and sends the exact event over its
//!   `adbhub-pkgs` socket (preferred), or, while the helper's channel is not
//!   up (not installed, an older helper, no `QUERY_ALL_PACKAGES`), the polling
//!   watcher on the device. Only one runs at a time: the poller stops as soon
//!   as the helper's channel reports ready and starts when it is lost (and
//!   the packages are checked against the fingerprint then, for events
//!   missed in between). A burst of events is batched, the last event of a
//!   package decides (an update is removed + added while replacing, not a
//!   removal), and only the affected entries are refreshed;
//! - every `apps.refresh_interval` (15 minutes) a cheap fingerprint of the
//!   device's packages is compared with the last one and the list is read
//!   again when it differs. That is the fallback for a device that cannot run
//!   the watcher (Android 7 and older, a watcher that keeps dying), and it
//!   covers changes the watchers cannot see;
//! - a source that ended is started again after a growing pause, and the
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
/// The same for the helper app's channel, which is cheap to try (one adb
/// connection) and preferred, so it is retried more often.
const HELPER_RETRY_MIN: Duration = Duration::from_secs(10);
const HELPER_RETRY_MAX: Duration = Duration::from_secs(5 * 60);
/// How long a helper channel that was just started may take to report ready
/// before the polling watcher starts as well.
const HELPER_GRACE: Duration = Duration::from_secs(5);

/// What follows one device.
pub trait Backend {
    /// Reads the whole list again.
    async fn refresh_all(&self) -> Result<()>;
    /// Refreshes the entries of these packages.
    async fn refresh_packages(&self, packages: &[String]) -> Result<()>;
    /// A value that changes when the device's packages do.
    async fn fingerprint(&self) -> Result<String>;
    /// Starts the polling package watcher.
    fn watch(&self) -> Watcher;
    /// Starts following the helper app's package events.
    fn watch_helper(&self) -> Watcher;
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

/// A source of package changes, restarted after a growing pause.
struct Source {
    watcher: Option<Watcher>,
    retry_at: Option<Instant>,
    backoff: Duration,
    min: Duration,
    max: Duration,
}

impl Source {
    fn new(min: Duration, max: Duration) -> Self {
        Self {
            watcher: None,
            retry_at: None,
            backoff: min,
            min,
            max,
        }
    }

    /// It ended: start it again after the pause, which grows.
    fn ended(&mut self) {
        self.watcher = None;
        self.retry_at = Some(Instant::now() + self.backoff);
        self.backoff = (self.backoff * 2).min(self.max);
    }

    /// Not needed now.
    fn stop(&mut self) {
        self.watcher = None;
        self.retry_at = None;
    }
}

/// Follows one device until the task is dropped. `period`: the fingerprint
/// check (`None`: never).
pub async fn run_device<B: Backend>(b: &B, period: Option<Duration>) {
    // The fingerprint of the packages the list was last made from.
    let mut fp: Option<String> = None;
    let mut helper = Source::new(HELPER_RETRY_MIN, HELPER_RETRY_MAX);
    let mut poll = Source::new(RETRY_MIN, RETRY_MAX);
    // Whether the helper's channel is up: then the poller is not running.
    let mut helper_ready = false;
    let mut batch = Coalescer::default();
    let mut next_check = period.map(|p| Instant::now() + p);
    // The device just came online: read the list at once.
    full(b, &mut fp).await;
    helper.retry_at = Some(Instant::now());
    loop {
        tokio::select! {
            update = next_update(&mut helper.watcher) => match update {
                Some(Update::Ready) => {
                    helper.backoff = helper.min;
                    let was_polling = poll.watcher.is_some() || poll.retry_at.is_some();
                    helper_ready = true;
                    // One source at a time: no event arrives twice.
                    poll.stop();
                    poll.backoff = poll.min;
                    if was_polling {
                        // Changes between the two sources are not lost.
                        check(b, &mut fp).await;
                    }
                }
                Some(Update::Pkg(ev)) => batch.push_event(&ev, Instant::now()),
                Some(Update::Changed(_)) => {}
                Some(Update::Unavailable(why)) => {
                    debug!("helper package events unavailable: {why}");
                    helper_lost(&mut helper, &mut poll, &mut helper_ready);
                }
                None => helper_lost(&mut helper, &mut poll, &mut helper_ready),
            },
            update = next_update(&mut poll.watcher) => match update {
                Some(Update::Ready) => poll.backoff = poll.min,
                Some(Update::Changed(p)) => batch.push(&p, Instant::now()),
                Some(Update::Pkg(_)) => {}
                Some(Update::Unavailable(why)) => {
                    debug!("package watcher unavailable: {why}");
                    poll.ended();
                }
                None => poll.ended(),
            },
            () = until(batch.deadline()) => {
                if let Some(due) = batch.take_due(Instant::now()) {
                    // The fingerprint first: a change during the refresh then
                    // shows up at the next check instead of being hidden.
                    let before = b.fingerprint().await.ok();
                    debug!(packages = due.packages.len(), gone = due.gone.len(), "package changes");
                    match b.refresh_packages(&due.packages).await {
                        Ok(()) => fp = before,
                        Err(err) => {
                            warn!("refreshing {} package(s): {err:#}", due.packages.len());
                            fp = None;
                        }
                    }
                }
            }
            () = until(helper.retry_at) => {
                helper.retry_at = None;
                helper.watcher = Some(b.watch_helper());
                // The poller starts only if the helper does not report ready
                // in time (or was lost, see `helper_lost`).
                if !helper_ready && poll.watcher.is_none() && poll.retry_at.is_none() {
                    poll.retry_at = Some(Instant::now() + HELPER_GRACE);
                }
            }
            () = until(poll.retry_at) => {
                poll.retry_at = None;
                if helper_ready {
                    continue;
                }
                // Nothing the poller missed stays missed.
                check(b, &mut fp).await;
                poll.watcher = Some(b.watch());
            }
            () = until(next_check) => {
                next_check = period.map(|p| Instant::now() + p);
                check(b, &mut fp).await;
            }
        }
    }
}

/// The helper's channel is gone: follow by polling until it is back.
fn helper_lost(helper: &mut Source, poll: &mut Source, helper_ready: &mut bool) {
    *helper_ready = false;
    helper.ended();
    if poll.watcher.is_none() {
        // Soon, not after the poller's own pause: nothing else is watching.
        let at = Instant::now();
        poll.retry_at = Some(poll.retry_at.map_or(at, |r| r.min(at)));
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

    fn watch_helper(&self) -> Watcher {
        pkgwatch::spawn_helper(self.adb.clone(), self.serial.clone())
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
        helper: Mutex<Vec<mpsc::UnboundedSender<Update>>>,
        poll: Mutex<Vec<mpsc::UnboundedSender<Update>>>,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                fingerprint: Mutex::new("fp1".to_owned()),
                helper: Mutex::new(Vec::new()),
                poll: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }

        /// To the helper channel started last (`false`: nobody listens).
        fn helper_send(&self, u: Update) -> bool {
            self.helper.lock().unwrap().last().unwrap().send(u).is_ok()
        }

        /// To the poller started last.
        fn poll_send(&self, u: Update) -> bool {
            self.poll.lock().unwrap().last().unwrap().send(u).is_ok()
        }

        /// The helper channel's stream closed.
        fn helper_end(&self) {
            let _ = self.helper.lock().unwrap().pop();
        }

        /// The poller's stream closed.
        fn poll_end(&self) {
            let _ = self.poll.lock().unwrap().pop();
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
            self.poll.lock().unwrap().push(tx);
            Watcher::for_test(rx)
        }

        fn watch_helper(&self) -> Watcher {
            let (tx, rx) = mpsc::unbounded_channel();
            self.calls.lock().unwrap().push("helper".into());
            self.helper.lock().unwrap().push(tx);
            Watcher::for_test(rx)
        }
    }

    fn event(kind: pkgwatch::Kind, package: &str, replacing: bool) -> Update {
        Update::Pkg(pkgwatch::PkgEvent {
            kind,
            package: package.to_owned(),
            replacing,
            user: 0,
            info: None,
        })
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
    async fn reads_the_list_when_the_device_comes_online_and_tries_the_helper_first() {
        let f = Fake::new();
        let run = run_device(&f, None);
        tokio::pin!(run);
        tokio::select! { () = &mut run => {}, () = settle() => {} }
        assert_eq!(f.calls(), ["all", "helper"]);
    }

    #[tokio::test(start_paused = true)]
    async fn with_the_helper_connected_the_poller_never_runs() {
        let f = Fake::new();
        let run = run_device(&f, None);
        tokio::pin!(run);
        let drive = async {
            settle().await;
            f.helper_send(Update::Ready);
            step(60_000).await;
            // An update (removed + added while replacing, replaced) and a
            // neighbour: one partial refresh.
            f.helper_send(event(pkgwatch::Kind::Removed, "org.a", true));
            f.helper_send(event(pkgwatch::Kind::Added, "org.a", true));
            f.helper_send(event(pkgwatch::Kind::Replaced, "org.a", false));
            step(100).await;
            f.helper_send(event(pkgwatch::Kind::Added, "org.b", false));
            step(1000).await;
            assert_eq!(f.calls(), ["all", "helper"]);
            step(1000).await;
        };
        tokio::select! { () = &mut run => {}, () = drive => {} }
        assert_eq!(f.calls(), ["all", "helper", "packages org.a,org.b"]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_poller_starts_when_the_helper_is_not_ready_in_time() {
        let f = Fake::new();
        let run = run_device(&f, None);
        tokio::pin!(run);
        let drive = async {
            settle().await;
            step(4000).await;
            assert_eq!(f.calls(), ["all", "helper"]);
            step(2000).await;
        };
        tokio::select! { () = &mut run => {}, () = drive => {} }
        assert_eq!(f.calls(), ["all", "helper", "watch"]);
    }

    #[tokio::test(start_paused = true)]
    async fn an_unavailable_helper_means_polling_and_a_returning_one_stops_it() {
        let f = Fake::new();
        let run = run_device(&f, None);
        tokio::pin!(run);
        let drive = async {
            settle().await;
            // Not installed, or no QUERY_ALL_PACKAGES: the poller takes over at once.
            f.helper_send(Update::Unavailable("no helper".into()));
            step(100).await;
            assert_eq!(f.calls(), ["all", "helper", "watch"]);
            f.poll_send(Update::Ready);
            f.poll_send(Update::Changed("org.a".into()));
            step(2000).await;
            assert_eq!(f.calls(), ["all", "helper", "watch", "packages org.a"]);
            // The helper channel is tried again after its pause.
            step(10_000).await;
            assert_eq!(f.calls()[4], "helper");
            // It comes up: the poller is stopped (nobody receives from it)...
            f.helper_send(Update::Ready);
            step(100).await;
            assert!(!f.poll_send(Update::Changed("org.dup".into())));
            // ... and the events come from the helper alone.
            f.helper_send(event(pkgwatch::Kind::Changed, "org.b", false));
            step(2000).await;
        };
        tokio::select! { () = &mut run => {}, () = drive => {} }
        assert_eq!(
            f.calls(),
            [
                "all",
                "helper",
                "watch",
                "packages org.a",
                "helper",
                "packages org.b"
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn losing_the_helper_checks_what_was_missed_and_polls() {
        let f = Fake::new();
        let run = run_device(&f, None);
        tokio::pin!(run);
        let drive = async {
            settle().await;
            f.helper_send(Update::Ready);
            settle().await;
            // The channel drops, and a package changed meanwhile.
            f.helper_end();
            *f.fingerprint.lock().unwrap() = "fp2".into();
            step(100).await;
        };
        tokio::select! { () = &mut run => {}, () = drive => {} }
        assert_eq!(f.calls(), ["all", "helper", "all", "watch"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_restarted_poller_reads_the_list_only_if_packages_changed_meanwhile() {
        let f = Fake::new();
        let run = run_device(&f, None);
        tokio::pin!(run);
        let drive = async {
            settle().await;
            f.helper_send(Update::Unavailable("no helper".into()));
            step(100).await;
            assert_eq!(f.calls(), ["all", "helper", "watch"]);
            f.poll_end();
            settle().await;
            // Nothing changed while the poller was away: it is restarted, no read.
            step(16_000).await;
            let calls = f.calls();
            assert_eq!(calls.iter().filter(|c| *c == "watch").count(), 2);
            assert_eq!(calls.iter().filter(|c| *c == "all").count(), 1);
            // It dies again, and this time a package changed in the meantime.
            f.poll_end();
            settle().await;
            *f.fingerprint.lock().unwrap() = "fp2".into();
            step(31_000).await;
        };
        tokio::select! { () = &mut run => {}, () = drive => {} }
        let calls = f.calls();
        assert_eq!(calls.iter().filter(|c| *c == "all").count(), 2);
        assert_eq!(calls.last().map(String::as_str), Some("watch"));
    }

    #[tokio::test(start_paused = true)]
    async fn the_periodic_check_reads_the_list_when_the_fingerprint_moved() {
        let f = Fake::new();
        let run = run_device(&f, Some(Duration::from_secs(900)));
        tokio::pin!(run);
        let drive = async {
            settle().await;
            f.helper_send(Update::Ready);
            // Nothing changed: the check costs one fingerprint, no read.
            step(900_000).await;
            assert_eq!(f.calls(), ["all", "helper"]);
            // Something changed that nothing reported.
            *f.fingerprint.lock().unwrap() = "fp2".into();
            step(900_000).await;
            // And now it is up to date again.
            step(900_000).await;
        };
        tokio::select! { () = &mut run => {}, () = drive => {} }
        assert_eq!(f.calls(), ["all", "helper", "all"]);
    }
}
