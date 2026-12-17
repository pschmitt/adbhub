//! Learning when a package is installed, removed, updated, enabled or disabled.
//!
//! adbhub runs [`CLASS`] (helper/vibwatch/, the jar VibWatch and TaskWatch live
//! in) on the device with `app_process`. It polls the package manager's change
//! log (`getChangedPackages`, Android 8+) every two seconds and prints one line
//! per package that changed:
//!
//! ```text
//! # ready 37
//! pkg changed PACKAGE EPOCH_MS
//! ```
//!
//! The log says that something happened to a package, not what; `appsync`
//! asks the device what is there now. This module pushes the jar, parses the
//! lines ([`parse_line`]) and batches bursts ([`Coalescer`]): an update shows
//! as several changes of the same package within a moment.
//!
//! There is a second, preferred source: the helper app (a real installed app)
//! registers a broadcast receiver and streams the exact events on its abstract
//! socket `adbhub-pkgs` ([`spawn_helper`], [`parse_helper_line`]): added,
//! removed (with the replacing flag), replaced, changed, fully removed,
//! suspended, unsuspended, with the package's info where it is still there.
//! `appsync` uses it while it is connected and falls back to the polling
//! watcher otherwise; both end up in the same [`Coalescer`], so nothing is
//! handled twice.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tracing::{debug, info, warn};

use crate::adb::AdbClient;
use crate::helper;
use crate::vibration::{REMOTE_JAR, ensure_jar};

/// The class run with `app_process`.
pub const CLASS: &str = "dev.adbhub.PkgWatch";

/// One line of the watcher's output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// `# ready SDK`: changes from now on are reported.
    Ready,
    /// `# unsupported REASON`: nothing can be watched.
    Unsupported(String),
    /// `pkg changed PACKAGE EPOCH_MS`.
    Changed(String),
}

/// Whether `name` can be a package name: it ends up in a shell command.
pub fn is_package_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
}

/// Parses a watcher line; `None` for anything else (blank, `# seq`, ...).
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
    if it.next()? != "pkg" || it.next()? != "changed" {
        return None;
    }
    let package = it.next()?;
    let _epoch_ms: u64 = it.next()?.parse().ok()?;
    if it.next().is_some() || !is_package_name(package) {
        return None;
    }
    Some(Line::Changed(package.to_owned()))
}

/// Quiet time that ends a burst of changes.
pub const QUIET: Duration = Duration::from_millis(1500);
/// The longest a batch waits, however long the changes keep coming (a bulk
/// update of many apps).
pub const MAX_WAIT: Duration = Duration::from_secs(10);

/// What the helper app reports about a package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Added,
    Removed,
    Replaced,
    Changed,
    FullyRemoved,
    Suspended,
    Unsuspended,
}

/// What a package's last event of a burst leaves to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// It is (or may be) there: read what it is now.
    Present,
    /// It was uninstalled and nothing came after.
    Gone,
}

impl Kind {
    /// What an event means for the package: an uninstall is a removal that is
    /// not [`replacing`](PkgEvent::replacing) it (an update sends removed and
    /// added with the flag set); everything else leaves it installed.
    pub fn change(self, replacing: bool) -> Change {
        match self {
            Self::FullyRemoved => Change::Gone,
            Self::Removed if !replacing => Change::Gone,
            _ => Change::Present,
        }
    }
}

/// The package manager's view of a package, as the helper app sends it when
/// the package is still installed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct PkgInfo {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub version_name: String,
    #[serde(default)]
    pub version_code: i64,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub system: bool,
    #[serde(default)]
    pub launchable: bool,
}

/// One package event from the helper app.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PkgEvent {
    pub kind: Kind,
    pub package: String,
    #[serde(default)]
    pub replacing: bool,
    /// The Android user the package changed for.
    #[serde(default)]
    pub user: u32,
    #[serde(default)]
    pub info: Option<PkgInfo>,
}

/// A line of the helper's `adbhub-pkgs` stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperLine {
    Ready,
    Event(PkgEvent),
}

#[derive(Deserialize)]
struct RawHelperLine {
    event: String,
    #[serde(flatten)]
    rest: serde_json::Value,
}

/// Parses a helper line; `None` for anything else (including an event that
/// names no valid package).
pub fn parse_helper_line(line: &str) -> Option<HelperLine> {
    let raw: RawHelperLine = serde_json::from_str(line.trim()).ok()?;
    match raw.event.as_str() {
        "ready" => Some(HelperLine::Ready),
        "pkg" => {
            let ev: PkgEvent = serde_json::from_value(raw.rest).ok()?;
            is_package_name(&ev.package).then_some(HelperLine::Event(ev))
        }
        _ => None,
    }
}

/// A batch that is due.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    /// Every package named, sorted, each once.
    pub packages: Vec<String>,
    /// Those of them whose last event was an uninstall.
    pub gone: Vec<String>,
}

/// Gathers the packages named by a burst of changes, so that one batch is
/// handled once: it is due when no change came for [`QUIET`], or [`MAX_WAIT`]
/// after the first one. The last event of a package decides: an update
/// (removed + added, both replacing) is a change, an uninstall followed by an
/// install too, an uninstall alone is a removal.
#[derive(Debug, Default)]
pub struct Coalescer {
    packages: BTreeMap<String, Change>,
    first: Option<Instant>,
    last: Option<Instant>,
}

impl Coalescer {
    /// A change of unknown kind (the polling watcher).
    pub fn push(&mut self, package: &str, now: Instant) {
        self.push_change(package, Change::Present, now);
    }

    /// An exact event from the helper app.
    pub fn push_event(&mut self, ev: &PkgEvent, now: Instant) {
        self.push_change(&ev.package, ev.kind.change(ev.replacing), now);
    }

    fn push_change(&mut self, package: &str, change: Change, now: Instant) {
        self.packages.insert(package.to_owned(), change);
        self.first.get_or_insert(now);
        self.last = Some(now);
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.packages.is_empty()
    }

    /// When the batch is due, if nothing else comes.
    pub fn deadline(&self) -> Option<Instant> {
        Some((self.last? + QUIET).min(self.first? + MAX_WAIT))
    }

    /// The batch, once it is due.
    pub fn take_due(&mut self, now: Instant) -> Option<Batch> {
        if self.deadline()? > now {
            return None;
        }
        self.first = None;
        self.last = None;
        let all = std::mem::take(&mut self.packages);
        let gone = all
            .iter()
            .filter(|(_, c)| **c == Change::Gone)
            .map(|(p, _)| p.clone())
            .collect();
        Some(Batch {
            packages: all.into_keys().collect(),
            gone,
        })
    }
}

/// What a watcher reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    /// Watching; changes follow.
    Ready,
    Changed(String),
    /// An exact event from the helper app.
    Pkg(PkgEvent),
    /// Packages cannot be watched (reason); the watcher ends.
    Unavailable(String),
}

/// The reason given when the watcher ends without saying why.
pub const EXITED: &str = "the package watcher on the device stopped";

/// A running watcher; dropping it closes the shell stream, which stops the
/// process on the device.
pub struct Watcher {
    pub rx: mpsc::UnboundedReceiver<Update>,
    task: tokio::task::JoinHandle<()>,
}

impl Watcher {
    /// A watcher fed by the test.
    #[cfg(test)]
    pub fn for_test(rx: mpsc::UnboundedReceiver<Update>) -> Self {
        Self {
            rx,
            task: tokio::spawn(async {}),
        }
    }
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
            debug!(%serial, "package watcher: {err:#}");
            let _ = tx.send(Update::Unavailable(format!("{err:#}")));
        }
    });
    Watcher { rx, task }
}

/// Calls `f` with each line of `stream` until it ends or `f` says stop.
async fn read_lines<R: AsyncRead + Unpin>(mut stream: R, mut f: impl FnMut(String) -> bool) {
    let mut buf = vec![0u8; 4096];
    let mut line: Vec<u8> = Vec::new();
    loop {
        let n = match stream.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        for &b in &buf[..n] {
            if b != b'\n' {
                // Helper lines carry a label and versions: allow more than the poller's.
                if line.len() < 16 * 1024 {
                    line.push(b);
                }
                continue;
            }
            let text = String::from_utf8_lossy(&line).into_owned();
            line.clear();
            if !f(text) {
                return;
            }
        }
    }
}

async fn watch(adb: &AdbClient, serial: &str, tx: &mpsc::UnboundedSender<Update>) -> Result<()> {
    ensure_jar(adb, serial).await?;
    let shell = adb
        .open_device_service(
            serial,
            &format!("shell:CLASSPATH={REMOTE_JAR} app_process / {CLASS}"),
        )
        .await
        .context("starting the package watcher")?;
    info!(%serial, "package watcher started");
    let mut said_why = false;
    read_lines(shell, |text| {
        debug!(%serial, line = %text.trim(), "package watcher output");
        let update = match parse_line(&text) {
            Some(Line::Ready) => Update::Ready,
            Some(Line::Changed(p)) => Update::Changed(p),
            Some(Line::Unsupported(reason)) => {
                said_why = true;
                Update::Unavailable(reason)
            }
            None => return true,
        };
        tx.send(update).is_ok()
    })
    .await;
    info!(%serial, said_why, "package watcher stopped: the device closed the stream");
    if !said_why {
        let _ = tx.send(Update::Unavailable(EXITED.to_owned()));
    }
    Ok(())
}

/// The reason given when the helper's stream ends.
pub const HELPER_EXITED: &str = "the helper app's package event stream closed";

/// Follows `serial` through the helper app's package events. Like [`spawn`]
/// it never fails: no helper (not installed, an older one without the
/// socket), or one that cannot see all packages, is an
/// [`Update::Unavailable`], after which the channel closes.
pub fn spawn_helper(adb: AdbClient, serial: String) -> Watcher {
    let (tx, rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        if let Err(err) = watch_helper(&adb, &serial, &tx).await {
            debug!(%serial, "helper package events: {err:#}");
            let _ = tx.send(Update::Unavailable(format!("{err:#}")));
        }
    });
    Watcher { rx, task }
}

async fn watch_helper(
    adb: &AdbClient,
    serial: &str,
    tx: &mpsc::UnboundedSender<Update>,
) -> Result<()> {
    if !helper::sees_all_packages(adb, serial).await? {
        warn!(%serial, "the helper app lacks QUERY_ALL_PACKAGES; polling for package changes instead");
        anyhow::bail!("the helper app is not granted QUERY_ALL_PACKAGES");
    }
    let stream = adb
        .open_device_service(serial, helper::PKGS_SOCKET)
        .await
        .context("connecting to the helper's package events")?;
    read_lines(stream, |text| {
        let update = match parse_helper_line(&text) {
            Some(HelperLine::Ready) => {
                info!(%serial, "package events from the helper app");
                Update::Ready
            }
            Some(HelperLine::Event(ev)) => {
                debug!(%serial, package = %ev.package, kind = ?ev.kind, replacing = ev.replacing, "package event");
                Update::Pkg(ev)
            }
            None => return true,
        };
        tx.send(update).is_ok()
    })
    .await;
    let _ = tx.send(Update::Unavailable(HELPER_EXITED.to_owned()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_parse() {
        assert_eq!(parse_line("# ready 37"), Some(Line::Ready));
        assert_eq!(
            parse_line("# unsupported Android 7 (API 26, Android 8, is needed)"),
            Some(Line::Unsupported(
                "Android 7 (API 26, Android 8, is needed)".into()
            ))
        );
        assert_eq!(
            parse_line("pkg changed org.mozilla.firefox 1797435472668\r"),
            Some(Line::Changed("org.mozilla.firefox".into()))
        );
    }

    #[test]
    fn other_lines_are_not_changes() {
        for l in [
            "",
            "# seq 12",
            "# error NullPointerException: x",
            "pkg changed",
            "pkg changed org.x",
            "pkg changed org.x soon",
            "pkg changed org.x 1 extra",
            "pkg gone org.x 1",
            "pkg changed a;reboot 1",
            "pkg changed $(id) 1",
            "task 0 75 pkg front 1",
        ] {
            assert_eq!(parse_line(l), None, "{l:?}");
        }
    }

    #[test]
    fn package_names_are_shell_safe() {
        assert!(is_package_name("com.example.app_2"));
        for bad in ["", "a b", "a;b", "a/b", "a`b", "a'b", "a\nb"] {
            assert!(!is_package_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_burst_is_one_batch_after_the_quiet_time() {
        let t0 = Instant::now();
        let mut c = Coalescer::default();
        assert!(c.deadline().is_none() && c.is_empty());
        // An update: the same package several times, then its neighbours.
        c.push("org.a", t0);
        c.push("org.a", t0 + Duration::from_millis(200));
        c.push("org.b", t0 + Duration::from_millis(900));
        assert_eq!(c.deadline(), Some(t0 + Duration::from_millis(900) + QUIET));
        assert_eq!(c.take_due(t0 + Duration::from_millis(2000)), None);
        assert_eq!(
            c.take_due(t0 + Duration::from_millis(2400)),
            Some(Batch {
                packages: vec!["org.a".to_owned(), "org.b".to_owned()],
                gone: vec![]
            })
        );
        assert!(c.is_empty() && c.deadline().is_none());
        assert_eq!(c.take_due(t0 + Duration::from_secs(60)), None);
    }

    #[test]
    fn a_steady_stream_is_cut_after_the_longest_wait() {
        let t0 = Instant::now();
        let mut c = Coalescer::default();
        for i in 0..30u32 {
            c.push(
                &format!("org.p{i}"),
                t0 + Duration::from_millis(500 * u64::from(i)),
            );
        }
        // The last change came at 14.5 s; the batch was due at 10 s already.
        assert_eq!(c.deadline(), Some(t0 + MAX_WAIT));
        assert_eq!(
            c.take_due(t0 + MAX_WAIT).map(|b| b.packages.len()),
            Some(30)
        );
        // A new burst starts afresh.
        c.push("org.z", t0 + Duration::from_secs(20));
        assert_eq!(c.deadline(), Some(t0 + Duration::from_secs(20) + QUIET));
    }

    fn ev(kind: Kind, package: &str, replacing: bool) -> PkgEvent {
        PkgEvent {
            kind,
            package: package.to_owned(),
            replacing,
            user: 0,
            info: None,
        }
    }

    #[test]
    fn helper_lines_parse() {
        assert_eq!(
            parse_helper_line("{\"event\":\"ready\"}"),
            Some(HelperLine::Ready)
        );
        let line = r#"{"event":"pkg","kind":"replaced","package":"org.mozilla.firefox","replacing":false,"uid":10201,"user":0,"t":1797435472668,"info":{"label":"Firefox","version_name":"130.0","version_code":2015900000,"enabled":true,"system":false,"launchable":true}}"#;
        let Some(HelperLine::Event(e)) = parse_helper_line(line) else {
            panic!("not an event");
        };
        assert_eq!(e.kind, Kind::Replaced);
        assert_eq!(e.package, "org.mozilla.firefox");
        let info = e.info.expect("info");
        assert_eq!(info.label, "Firefox");
        assert_eq!(info.version_code, 2_015_900_000);
        assert!(info.enabled && info.launchable && !info.system);
        // Without info, flags default.
        let Some(HelperLine::Event(e)) =
            parse_helper_line(r#"{"event":"pkg","kind":"fully_removed","package":"org.x"}"#)
        else {
            panic!("not an event");
        };
        assert_eq!(
            (e.kind, e.replacing, e.user, e.info),
            (Kind::FullyRemoved, false, 0, None)
        );
    }

    #[test]
    fn other_helper_lines_are_ignored() {
        for l in [
            "",
            "not json",
            r#"{"event":"posted","key":"k"}"#,
            r#"{"event":"pkg","kind":"exploded","package":"org.x"}"#,
            r#"{"event":"pkg","kind":"added","package":"a;reboot"}"#,
            r#"{"event":"pkg","kind":"added"}"#,
        ] {
            assert_eq!(parse_helper_line(l), None, "{l:?}");
        }
    }

    #[test]
    fn an_update_is_not_a_removal_but_an_uninstall_is() {
        let t0 = Instant::now();
        let mut c = Coalescer::default();
        // Update of org.a: removed(replacing), added(replacing), replaced.
        c.push_event(&ev(Kind::Removed, "org.a", true), t0);
        c.push_event(&ev(Kind::Added, "org.a", true), t0);
        c.push_event(&ev(Kind::Replaced, "org.a", false), t0);
        // Uninstall of org.b.
        c.push_event(&ev(Kind::Removed, "org.b", false), t0);
        c.push_event(&ev(Kind::FullyRemoved, "org.b", false), t0);
        // Reinstall of org.c: removed, fully removed, added.
        c.push_event(&ev(Kind::Removed, "org.c", false), t0);
        c.push_event(&ev(Kind::FullyRemoved, "org.c", false), t0);
        c.push_event(&ev(Kind::Added, "org.c", false), t0);
        // Disabled.
        c.push_event(&ev(Kind::Changed, "org.d", false), t0);
        assert_eq!(
            c.take_due(t0 + QUIET),
            Some(Batch {
                packages: vec!["org.a", "org.b", "org.c", "org.d"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
                gone: vec!["org.b".to_owned()],
            })
        );
    }
}
