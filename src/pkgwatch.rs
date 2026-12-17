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

use std::collections::BTreeSet;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tracing::{debug, info};

use crate::adb::AdbClient;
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

/// Gathers the packages named by a burst of changes, so that one batch is
/// handled once: it is due when no change came for [`QUIET`], or [`MAX_WAIT`]
/// after the first one.
#[derive(Debug, Default)]
pub struct Coalescer {
    packages: BTreeSet<String>,
    first: Option<Instant>,
    last: Option<Instant>,
}

impl Coalescer {
    pub fn push(&mut self, package: &str, now: Instant) {
        self.packages.insert(package.to_owned());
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

    /// The batch, once it is due (sorted, each package once).
    pub fn take_due(&mut self, now: Instant) -> Option<Vec<String>> {
        if self.deadline()? > now {
            return None;
        }
        self.first = None;
        self.last = None;
        Some(std::mem::take(&mut self.packages).into_iter().collect())
    }
}

/// What a watcher reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    /// Watching; changes follow.
    Ready,
    Changed(String),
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

async fn watch(adb: &AdbClient, serial: &str, tx: &mpsc::UnboundedSender<Update>) -> Result<()> {
    ensure_jar(adb, serial).await?;
    let mut shell = adb
        .open_device_service(
            serial,
            &format!("shell:CLASSPATH={REMOTE_JAR} app_process / {CLASS}"),
        )
        .await
        .context("starting the package watcher")?;
    info!(%serial, "package watcher started");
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
            debug!(%serial, line = %text.trim(), "package watcher output");
            let update = match parse_line(&text) {
                Some(Line::Ready) => Update::Ready,
                Some(Line::Changed(p)) => Update::Changed(p),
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
    info!(%serial, said_why, "package watcher stopped: the device closed the stream");
    if !said_why {
        let _ = tx.send(Update::Unavailable(EXITED.to_owned()));
    }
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
            Some(vec!["org.a".to_owned(), "org.b".to_owned()])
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
        assert_eq!(c.take_due(t0 + MAX_WAIT).map(|b| b.len()), Some(30));
        // A new burst starts afresh.
        c.push("org.z", t0 + Duration::from_secs(20));
        assert_eq!(c.deadline(), Some(t0 + Duration::from_secs(20) + QUIET));
    }
}
