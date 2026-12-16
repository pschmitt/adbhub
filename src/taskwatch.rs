//! Learning instantly when an app's task changes.
//!
//! adbhub runs [`CLASS`] (helper/vibwatch/, the jar VibWatch lives in) on the
//! device with `app_process`, like the vibration watcher. It registers an
//! `ITaskStackListener` with the activity task manager (the adb shell user
//! may, Android 13+) and prints the change of the task list per display on
//! every callback. This module pushes the jar, parses the lines
//! ([`parse_line`]) and decides from them whether a remote app has left its
//! virtual display ([`AppTracker`]); `crate::web::stream` tells the viewers.
//!
//! The device speaks of tasks:
//!
//! ```text
//! # ready 37
//! task DISPLAY TASK PACKAGE front|back|removed EPOCH_MS [home]
//! ```
//!
//! `front`: the task is now the top one of the display; `back`: it is on the
//! display but not on top; `removed`: it is gone from the display (finished or
//! moved elsewhere); `home` marks a launcher task.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tracing::{debug, info};

use crate::adb::AdbClient;
use crate::vibration::{REMOTE_JAR, ensure_jar};

/// The class run with `app_process`.
pub const CLASS: &str = "dev.adbhub.TaskWatch";

/// How a task changed on a display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Front,
    Back,
    Removed,
}

/// One `task` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskEvent {
    pub display: u32,
    pub task: u32,
    pub package: String,
    pub kind: Kind,
    /// A launcher task.
    pub home: bool,
}

/// One line of the watcher's output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// `# ready SDK`: the registration is in place and the tasks of the
    /// moment have been reported.
    Ready,
    /// `# unsupported REASON`: nothing can be watched.
    Unsupported(String),
    Task(TaskEvent),
}

/// Parses a watcher line; `None` for anything else (blank, `# error`, ...).
pub fn parse_line(line: &str) -> Option<Line> {
    let line = line.trim();
    if let Some(rest) = line.strip_prefix('#') {
        let rest = rest.trim();
        if rest.starts_with("ready") {
            return Some(Line::Ready);
        }
        return rest
            .strip_prefix("unsupported")
            .map(|r| Line::Unsupported(r.trim().to_owned()));
    }
    let mut it = line.split_whitespace();
    if it.next()? != "task" {
        return None;
    }
    let display = it.next()?.parse().ok()?;
    let task = it.next()?.parse().ok()?;
    let package = it.next()?.to_owned();
    let kind = match it.next()? {
        "front" => Kind::Front,
        "back" => Kind::Back,
        "removed" => Kind::Removed,
        _ => return None,
    };
    let _epoch_ms: u64 = it.next()?.parse().ok()?;
    let home = match it.next() {
        None => false,
        Some("home") => true,
        Some(_) => return None,
    };
    Some(Line::Task(TaskEvent {
        display,
        task,
        package,
        kind,
        home,
    }))
}

/// How long the app must be missing before it counts as gone: its task is
/// momentarily absent while the app restarts itself (a trampoline task is
/// replaced by the real one within milliseconds).
pub const GRACE: Duration = Duration::from_millis(150);

#[derive(Debug, Clone)]
struct TaskState {
    package: String,
    top: bool,
    home: bool,
}

/// What a change of the task list means for the watched app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The app left its display (see [`AppTracker`]).
    Gone,
    /// The app, judged gone, is shown again.
    Returned,
}

/// Follows the tasks of one display and decides whether the remote app on it
/// is still shown. The app is **gone** when, for [`GRACE`], it has no task on
/// the display, or its tasks are covered by a home task (its task went to the
/// back and the launcher shows). Another app's task on top (a custom tab, a
/// share target) is not an exit. An app that was never seen is never gone, so
/// a slow start is no exit; a root activity that moves its task to the back on
/// a display with no launcher stays the only task and so stays shown (checked
/// with Calculator on Android 17: the task is re-fronted within a
/// millisecond).
#[derive(Debug)]
pub struct AppTracker {
    display: u32,
    package: String,
    tasks: BTreeMap<u32, TaskState>,
    seen: bool,
    gone: bool,
    /// The task list is being re-read (the watcher restarted): no verdict until `ready`.
    resync: bool,
    missing_since: Option<Instant>,
}

impl AppTracker {
    pub fn new(display: u32, package: &str) -> Self {
        Self {
            display,
            package: package.to_owned(),
            tasks: BTreeMap::new(),
            seen: false,
            gone: false,
            resync: false,
            missing_since: None,
        }
    }

    fn shown(&self) -> bool {
        let has_app = self.tasks.values().any(|t| t.package == self.package);
        let home_on_top = self.tasks.values().any(|t| t.top && t.home);
        has_app && !home_on_top
    }

    /// Feeds one task event (other displays are ignored).
    pub fn apply(&mut self, ev: &TaskEvent, now: Instant) -> Option<Verdict> {
        if ev.display != self.display {
            return None;
        }
        match ev.kind {
            Kind::Removed => {
                self.tasks.remove(&ev.task);
            }
            Kind::Front | Kind::Back => {
                if ev.kind == Kind::Front {
                    for t in self.tasks.values_mut() {
                        t.top = false;
                    }
                }
                self.tasks.insert(
                    ev.task,
                    TaskState {
                        package: ev.package.clone(),
                        top: ev.kind == Kind::Front,
                        home: ev.home,
                    },
                );
            }
        }
        self.evaluate(now)
    }

    /// Re-judges the current tasks (at `now`).
    pub fn evaluate(&mut self, now: Instant) -> Option<Verdict> {
        if self.resync {
            return None;
        }
        if self.shown() {
            self.seen = true;
            self.missing_since = None;
            if self.gone {
                self.gone = false;
                return Some(Verdict::Returned);
            }
        } else if self.seen && !self.gone && self.missing_since.is_none() {
            self.missing_since = Some(now);
        }
        None
    }

    /// When [`Self::tick`] has something to say, if nothing else happens.
    pub fn deadline(&self) -> Option<Instant> {
        self.missing_since.map(|t| t + GRACE)
    }

    /// The grace time may be over.
    pub fn tick(&mut self, now: Instant) -> Option<Verdict> {
        match self.missing_since {
            Some(t) if now >= t + GRACE && !self.gone => {
                self.gone = true;
                self.missing_since = None;
                Some(Verdict::Gone)
            }
            _ => None,
        }
    }

    /// The app is being started again: it is not gone until it was seen again.
    pub fn restart(&mut self) {
        self.seen = self.shown();
        self.gone = false;
        self.missing_since = None;
    }

    /// The watcher was restarted: forget the tasks and judge again when its
    /// first report is complete ([`Self::evaluate`] after `ready`).
    pub fn resync(&mut self) {
        self.tasks.clear();
        self.missing_since = None;
        self.resync = true;
    }

    /// The first report of a (re)started watcher is complete.
    pub fn ready(&mut self, now: Instant) -> Option<Verdict> {
        self.resync = false;
        self.evaluate(now)
    }

    #[cfg(test)]
    pub fn is_gone(&self) -> bool {
        self.gone
    }
}

/// What a watcher reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    /// The tasks of the moment were reported; changes follow.
    Ready,
    Task(TaskEvent),
    /// Tasks cannot be watched (reason); the watcher ends.
    Unavailable(String),
}

/// The reason given when the watcher ends without saying why.
pub const EXITED: &str = "the task watcher on the device stopped";

/// A running watcher; dropping it closes the shell stream, which stops the
/// process on the device.
pub struct Watcher {
    pub rx: mpsc::UnboundedReceiver<Update>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Starts watching `serial`. Never fails: a problem is an
/// [`Update::Unavailable`], after which the channel closes.
pub fn spawn(adb: AdbClient, serial: String) -> Watcher {
    let (tx, rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        if let Err(err) = watch(&adb, &serial, &tx).await {
            debug!(%serial, "task watcher: {err:#}");
            let _ = tx.send(Update::Unavailable(format!("{err:#}")));
        }
    });
    Watcher { rx, task }
}

async fn watch(adb: &AdbClient, serial: &str, tx: &mpsc::UnboundedSender<Update>) -> Result<()> {
    ensure_jar(adb, serial).await?;
    let mut shell = adb
        .open_device_service(
            serial,
            &format!("shell:CLASSPATH={REMOTE_JAR} app_process / {CLASS}"),
        )
        .await
        .context("starting the task watcher")?;
    info!(%serial, "task watcher started");
    let mut buf = vec![0u8; 1024];
    let mut line: Vec<u8> = Vec::new();
    let mut said_why = false;
    loop {
        let n = match shell.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        for &b in &buf[..n] {
            if b != b'\n' {
                if line.len() < 4096 {
                    line.push(b);
                }
                continue;
            }
            let text = String::from_utf8_lossy(&line).into_owned();
            line.clear();
            debug!(%serial, line = %text.trim(), "task watcher output");
            let update = match parse_line(&text) {
                Some(Line::Ready) => Update::Ready,
                Some(Line::Task(ev)) => Update::Task(ev),
                Some(Line::Unsupported(reason)) => {
                    said_why = true;
                    Update::Unavailable(reason)
                }
                None => continue,
            };
            if tx.send(update).is_err() {
                return Ok(());
            }
        }
    }
    info!(%serial, said_why, "task watcher stopped: the device closed the stream");
    if !said_why {
        let _ = tx.send(Update::Unavailable(EXITED.to_owned()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(display: u32, task: u32, package: &str, kind: Kind) -> TaskEvent {
        TaskEvent {
            display,
            task,
            package: package.to_owned(),
            kind,
            home: false,
        }
    }

    fn home(display: u32, task: u32, kind: Kind) -> TaskEvent {
        TaskEvent {
            home: true,
            ..ev(display, task, "com.android.launcher3", kind)
        }
    }

    #[test]
    fn lines_parse() {
        assert_eq!(parse_line("# ready 37"), Some(Line::Ready));
        assert_eq!(
            parse_line("# unsupported Android 12 (API 33, Android 13, is needed)"),
            Some(Line::Unsupported(
                "Android 12 (API 33, Android 13, is needed)".into()
            ))
        );
        assert_eq!(
            parse_line("task 254 281 com.android.documentsui removed 1797435472668\r"),
            Some(Line::Task(ev(
                254,
                281,
                "com.android.documentsui",
                Kind::Removed
            )))
        );
        assert_eq!(
            parse_line("task 0 75 com.android.launcher3 front 1797435553308 home"),
            Some(Line::Task(home(0, 75, Kind::Front)))
        );
        assert_eq!(
            parse_line("task 0 209 dev.example.term back 1797435553308"),
            Some(Line::Task(ev(0, 209, "dev.example.term", Kind::Back)))
        );
    }

    #[test]
    fn other_lines_are_not_events() {
        for l in [
            "",
            "# error NullPointerException: x",
            "# event stack 1797435483730",
            "# task 0 75 com.android.launcher3 top 1",
            "task 0 75 pkg sideways 1",
            "task x 75 pkg front 1",
            "task 0 75 pkg front",
            "task 0 75 pkg front 1 launcher",
            "1797 12 0 1",
        ] {
            assert_eq!(parse_line(l), None, "{l:?}");
        }
    }

    const APP: &str = "com.android.documentsui";
    const D: u32 = 254;

    fn tracker() -> (AppTracker, Instant) {
        (AppTracker::new(D, APP), Instant::now())
    }

    /// Feeds events at `t0`; the last verdict.
    fn feed(t: &mut AppTracker, now: Instant, events: &[TaskEvent]) -> Option<Verdict> {
        events.iter().filter_map(|e| t.apply(e, now)).last()
    }

    /// The lines of a real Back at Files' root on a display without launcher
    /// (Pixel 5, Android 17): its trampoline task is replaced, the real one
    /// is removed on Back.
    #[test]
    fn a_finishing_app_is_gone_after_the_grace_time() {
        let (mut t, t0) = tracker();
        let start = [
            ev(D, 280, APP, Kind::Front),
            ev(D, 281, APP, Kind::Front),
            ev(D, 280, APP, Kind::Back),
            ev(D, 280, APP, Kind::Removed),
        ];
        assert_eq!(feed(&mut t, t0, &start), None);
        assert_eq!(t.deadline(), None);
        assert_eq!(t.apply(&ev(D, 281, APP, Kind::Removed), t0), None);
        let due = t.deadline().expect("a deadline is set");
        assert_eq!(due, t0 + GRACE);
        assert_eq!(t.tick(t0 + GRACE / 2), None);
        assert_eq!(t.tick(due), Some(Verdict::Gone));
        assert!(t.is_gone());
        // Said once.
        assert_eq!(t.tick(due + GRACE), None);
        assert_eq!(t.deadline(), None);
    }

    #[test]
    fn a_trampoline_replaced_within_the_grace_time_is_no_exit() {
        let (mut t, t0) = tracker();
        feed(&mut t, t0, &[ev(D, 1, APP, Kind::Front)]);
        // The only task goes, the real one is there 20 ms later.
        assert_eq!(t.apply(&ev(D, 1, APP, Kind::Removed), t0), None);
        assert!(t.deadline().is_some());
        let later = t0 + Duration::from_millis(20);
        assert_eq!(t.apply(&ev(D, 2, APP, Kind::Front), later), None);
        assert_eq!(t.deadline(), None);
        assert_eq!(t.tick(t0 + GRACE * 2), None);
    }

    #[test]
    fn an_app_that_never_showed_up_is_not_gone() {
        let (mut t, t0) = tracker();
        assert_eq!(t.apply(&ev(D, 9, "other.app", Kind::Front), t0), None);
        assert_eq!(t.apply(&ev(D, 9, "other.app", Kind::Removed), t0), None);
        assert_eq!(t.deadline(), None);
        assert_eq!(t.tick(t0 + GRACE * 10), None);
    }

    #[test]
    fn other_displays_are_ignored() {
        let (mut t, t0) = tracker();
        feed(&mut t, t0, &[ev(D, 1, APP, Kind::Front)]);
        // The same package on the phone's own display coming and going.
        assert_eq!(t.apply(&ev(0, 5, APP, Kind::Front), t0), None);
        assert_eq!(t.apply(&ev(0, 5, APP, Kind::Removed), t0), None);
        assert_eq!(t.deadline(), None);
        // And an exit there does not hide ours leaving.
        assert_eq!(t.apply(&ev(D, 1, APP, Kind::Removed), t0), None);
        assert_eq!(t.tick(t0 + GRACE), Some(Verdict::Gone));
    }

    #[test]
    fn another_app_on_top_is_not_an_exit() {
        let (mut t, t0) = tracker();
        feed(&mut t, t0, &[ev(D, 1, APP, Kind::Front)]);
        // A custom tab opens in its own task over the app.
        let events = [
            ev(D, 2, "org.mozilla.firefox", Kind::Front),
            ev(D, 1, APP, Kind::Back),
        ];
        assert_eq!(feed(&mut t, t0, &events), None);
        assert_eq!(t.deadline(), None);
    }

    #[test]
    fn a_task_sent_to_the_back_behind_the_launcher_is_an_exit() {
        let (mut t, t0) = tracker();
        // A display with a launcher: the app shows over it.
        let events = [
            home(D, 10, Kind::Front),
            ev(D, 1, APP, Kind::Front),
            home(D, 10, Kind::Back),
        ];
        assert_eq!(feed(&mut t, t0, &events), None);
        // moveTaskToBack at the root: the launcher comes up, the app stays as a task.
        let events = [home(D, 10, Kind::Front), ev(D, 1, APP, Kind::Back)];
        assert_eq!(feed(&mut t, t0, &events), None);
        assert_eq!(t.tick(t0 + GRACE), Some(Verdict::Gone));
    }

    /// Calculator's Back on a display without launcher: it is the only task, so
    /// the device reports nothing (the task is on top before and after).
    #[test]
    fn move_task_to_back_without_a_launcher_changes_nothing() {
        let (mut t, t0) = tracker();
        feed(&mut t, t0, &[ev(D, 1, APP, Kind::Front)]);
        assert_eq!(t.deadline(), None);
        assert_eq!(t.tick(t0 + GRACE * 10), None);
    }

    #[test]
    fn an_exited_app_that_comes_back_is_returned_once() {
        let (mut t, t0) = tracker();
        feed(&mut t, t0, &[ev(D, 1, APP, Kind::Front)]);
        t.apply(&ev(D, 1, APP, Kind::Removed), t0);
        assert_eq!(t.tick(t0 + GRACE), Some(Verdict::Gone));
        assert_eq!(
            t.apply(&ev(D, 3, APP, Kind::Front), t0 + GRACE * 4),
            Some(Verdict::Returned)
        );
        assert!(!t.is_gone());
        assert_eq!(t.apply(&ev(D, 3, APP, Kind::Back), t0 + GRACE * 5), None);
    }

    #[test]
    fn restarting_the_app_watches_from_scratch() {
        let (mut t, t0) = tracker();
        feed(&mut t, t0, &[ev(D, 1, APP, Kind::Front)]);
        t.apply(&ev(D, 1, APP, Kind::Removed), t0);
        assert_eq!(t.tick(t0 + GRACE), Some(Verdict::Gone));
        t.restart();
        assert!(!t.is_gone());
        // Still starting: absence is not an exit yet.
        assert_eq!(t.deadline(), None);
        assert_eq!(t.apply(&ev(D, 2, "x.y", Kind::Front), t0), None);
        assert_eq!(t.deadline(), None);
        assert_eq!(t.apply(&ev(D, 3, APP, Kind::Front), t0), None);
        assert_eq!(t.apply(&ev(D, 3, APP, Kind::Removed), t0), None);
        assert!(t.deadline().is_some());
    }

    #[test]
    fn a_restarted_watcher_is_trusted_only_after_its_report() {
        let (mut t, t0) = tracker();
        feed(&mut t, t0, &[ev(D, 1, APP, Kind::Front)]);
        t.resync();
        // The report arrives: the app is still there, no exit.
        assert_eq!(t.apply(&ev(D, 1, APP, Kind::Front), t0), None);
        assert_eq!(t.ready(t0 + GRACE * 4), None);
        assert_eq!(t.deadline(), None);
        // A report without the app: it left while the watcher was away.
        t.resync();
        assert_eq!(t.deadline(), None);
        assert_eq!(t.ready(t0 + GRACE * 8), None);
        assert_eq!(t.tick(t0 + GRACE * 9), Some(Verdict::Gone));
    }
}
