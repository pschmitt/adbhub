//! Forwarding the device's vibrations.
//!
//! adbhub runs [`CLASS`] (helper/vibwatch/) on the device with `app_process`,
//! like scrcpy-server. It registers a vibrator state listener per vibrator
//! (Android 12+, the shell user may) and prints one line per state change.
//! This module pushes the jar, parses the lines and turns them into
//! [`Event`]s: only the timing is known (on, off), not the strength or the
//! app. The hub sends the events to one web viewer, `adbhub vibrations`
//! prints them, and the TUI shows an indicator.

use std::collections::BTreeSet;

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use tracing::{debug, info};

use crate::adb::AdbClient;
use crate::connect::Session;
use crate::style::{Glyph, Paint, Style};

/// Built from helper/vibwatch/ by `nix run .#update-helper`.
pub const JAR: &[u8] = include_bytes!("../helper/vibwatch.jar");
/// Where the jar is pushed.
pub const REMOTE_JAR: &str = "/data/local/tmp/adbhub-vibwatch.jar";
/// The class run with `app_process`.
pub const CLASS: &str = "dev.adbhub.VibWatch";

/// One line of the watcher's output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// `# ready N`: N vibrators are watched.
    Ready(usize),
    /// `# unsupported REASON`: nothing can be watched.
    Unsupported(String),
    /// `EPOCH_MS MONO_MS ID 0|1`: a vibrator started or stopped.
    State {
        vibrator: i32,
        on: bool,
        mono_ms: u64,
    },
}

/// Parses a watcher line; `None` for anything else (blank, other `#` lines).
pub fn parse_line(line: &str) -> Option<Line> {
    let line = line.trim();
    if let Some(rest) = line.strip_prefix('#') {
        let rest = rest.trim();
        if let Some(n) = rest.strip_prefix("ready") {
            return n.trim().parse().ok().map(Line::Ready);
        }
        return rest
            .strip_prefix("unsupported")
            .map(|r| Line::Unsupported(r.trim().to_owned()));
    }
    let mut it = line.split_whitespace();
    let _epoch: u64 = it.next()?.parse().ok()?;
    let mono_ms = it.next()?.parse().ok()?;
    let vibrator = it.next()?.parse().ok()?;
    let on = match it.next()? {
        "1" => true,
        "0" => false,
        _ => return None,
    };
    it.next().is_none().then_some(Line::State {
        vibrator,
        on,
        mono_ms,
    })
}

/// A device that vibrates: it started, or it stopped after `ms`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    On,
    Off { ms: u64 },
}

/// Turns the per-vibrator states into events. The device is "vibrating"
/// while any vibrator is on; the state each vibrator reports when the
/// listener registers (off) is no event.
#[derive(Debug, Default)]
pub struct Pairer {
    active: BTreeSet<i32>,
    since: Option<u64>,
}

impl Pairer {
    pub fn feed(&mut self, vibrator: i32, on: bool, mono_ms: u64) -> Option<Event> {
        if on {
            let was_idle = self.active.is_empty();
            self.active.insert(vibrator);
            if was_idle {
                self.since = Some(mono_ms);
                return Some(Event::On);
            }
        } else if self.active.remove(&vibrator) && self.active.is_empty() {
            let since = self.since.take().unwrap_or(mono_ms);
            return Some(Event::Off {
                ms: mono_ms.saturating_sub(since),
            });
        }
        None
    }
}

/// What a watcher reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    Event(Event),
    /// Vibrations cannot be watched (reason for the user); the watcher ends.
    Unavailable(String),
}

/// The next update a line causes, if any.
pub fn update_for(pairer: &mut Pairer, line: &str) -> Option<Update> {
    match parse_line(line)? {
        Line::Unsupported(reason) => Some(Update::Unavailable(reason)),
        Line::Ready(_) => None,
        Line::State {
            vibrator,
            on,
            mono_ms,
        } => pairer.feed(vibrator, on, mono_ms).map(Update::Event),
    }
}

/// The reason shown when the watcher ends without saying why.
pub const EXITED: &str = "the watcher on the device stopped";

fn jar_sha256() -> String {
    Sha256::digest(JAR)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Pushes the jar unless the device has this exact one.
pub async fn ensure_jar(adb: &AdbClient, serial: &str) -> Result<()> {
    let out = adb
        .shell(serial, &format!("sha256sum {REMOTE_JAR} 2>/dev/null"))
        .await?;
    if out.split_whitespace().next() == Some(jar_sha256().as_str()) {
        return Ok(());
    }
    adb.push_bytes(serial, REMOTE_JAR, JAR)
        .await
        .context("pushing the vibration watcher")
}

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
            debug!(%serial, "vibration watcher: {err:#}");
            let _ = tx.send(Update::Unavailable(format!("{err:#}")));
        }
    });
    Watcher { rx, task }
}

async fn watch(adb: &AdbClient, serial: &str, tx: &mpsc::UnboundedSender<Update>) -> Result<()> {
    debug!(%serial, "vibration watcher: checking the jar");
    ensure_jar(adb, serial).await?;
    debug!(%serial, "vibration watcher: jar in place, starting it");
    let mut shell = adb
        .open_device_service(
            serial,
            &format!("shell:CLASSPATH={REMOTE_JAR} app_process / {CLASS}"),
        )
        .await
        .context("starting the vibration watcher")?;
    info!(%serial, "vibration watcher started");
    let mut pairer = Pairer::default();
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
            debug!(%serial, line = %text.trim(), "vibration watcher output");
            let Some(update) = update_for(&mut pairer, &text) else {
                continue;
            };
            debug!(%serial, ?update, "vibration update");
            said_why |= matches!(update, Update::Unavailable(_));
            if tx.send(update).is_err() {
                return Ok(());
            }
        }
    }
    info!(%serial, said_why, "vibration watcher stopped: the device closed the stream");
    if !said_why {
        let _ = tx.send(Update::Unavailable(EXITED.to_owned()));
    }
    Ok(())
}

// ---- `adbhub vibrations` -----------------------------------------------------------------

/// One event as terminal text: `12:34:56.789 on` or `... off (120 ms)`.
pub fn format_event(event: Event, time: &str, st: &Style) -> String {
    let (paint, text) = match event {
        Event::On => (Paint::Green, "on".to_owned()),
        Event::Off { ms } => (Paint::Dim, format!("off ({ms} ms)")),
    };
    format!(
        "{} {}",
        st.paint(Paint::Dim, time),
        st.paint(paint, &st.with_icon(Glyph::Vibrate, &text))
    )
}

/// One event as a JSON line: `{"ts":<epoch ms>,"on":true}`, an off event
/// adds `"ms"`.
pub fn event_json(event: Event, epoch_ms: i64) -> String {
    match event {
        Event::On => serde_json::json!({ "ts": epoch_ms, "on": true }),
        Event::Off { ms } => serde_json::json!({ "ts": epoch_ms, "on": false, "ms": ms }),
    }
    .to_string()
}

/// `adbhub vibrations DEVICE`: prints the device's vibrations until
/// interrupted.
pub async fn run(session: &Session, id: &str, json: bool, st: &Style) -> Result<()> {
    use std::io::Write;
    let serial = session.connect(id).await?;
    let mut watcher = spawn(session.adb().clone(), serial);
    if !json {
        eprintln!("watching the vibrations of {id} (Ctrl-C stops)");
    }
    // Never hold the stdout lock across an await: the log subscriber writes to
    // stdout too, so the watcher task would block on it forever.
    let mut out = std::io::stdout();
    while let Some(update) = watcher.rx.recv().await {
        let now = chrono::Local::now();
        let line = match update {
            Update::Event(event) if json => event_json(event, now.timestamp_millis()),
            Update::Event(event) => {
                format_event(event, &now.format("%H:%M:%S%.3f").to_string(), st)
            }
            Update::Unavailable(reason) => anyhow::bail!("vibration unavailable: {reason}"),
        };
        if writeln!(out, "{line}").is_err() || out.flush().is_err() {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_parse() {
        assert_eq!(parse_line("# ready 2"), Some(Line::Ready(2)));
        assert_eq!(
            parse_line("# unsupported Android 11 (API 31, Android 12, is needed)"),
            Some(Line::Unsupported(
                "Android 11 (API 31, Android 12, is needed)".into()
            ))
        );
        assert_eq!(
            parse_line("1781000000000 123456 0 1\r"),
            Some(Line::State {
                vibrator: 0,
                on: true,
                mono_ms: 123456
            })
        );
        for junk in [
            "",
            "# something else",
            "# ready x",
            "1 2 3",
            "1 2 3 2",
            "a b c d",
            "1 2 3 1 extra",
        ] {
            assert_eq!(parse_line(junk), None, "{junk:?}");
        }
    }

    #[test]
    fn the_initial_state_is_no_event_and_pairs_make_durations() {
        let mut p = Pairer::default();
        assert_eq!(p.feed(0, false, 10), None, "initial off");
        assert_eq!(p.feed(0, true, 100), Some(Event::On));
        assert_eq!(p.feed(0, true, 110), None, "repeated on");
        assert_eq!(p.feed(0, false, 400), Some(Event::Off { ms: 300 }));
        assert_eq!(p.feed(0, false, 410), None, "repeated off");
        assert_eq!(p.feed(0, true, 500), Some(Event::On));
        assert_eq!(p.feed(0, false, 520), Some(Event::Off { ms: 20 }));
    }

    #[test]
    fn several_vibrators_are_one_vibration() {
        let mut p = Pairer::default();
        assert_eq!(p.feed(0, true, 100), Some(Event::On));
        assert_eq!(p.feed(1, true, 120), None);
        assert_eq!(p.feed(0, false, 200), None, "one still runs");
        assert_eq!(p.feed(1, false, 250), Some(Event::Off { ms: 150 }));
    }

    #[test]
    fn a_vibration_that_runs_at_start_is_on() {
        let mut p = Pairer::default();
        assert_eq!(p.feed(0, true, 5), Some(Event::On));
    }

    #[test]
    fn lines_become_updates() {
        let mut p = Pairer::default();
        assert_eq!(update_for(&mut p, "# ready 1"), None);
        assert_eq!(update_for(&mut p, "1 10 0 0"), None);
        assert_eq!(
            update_for(&mut p, "1 20 0 1"),
            Some(Update::Event(Event::On))
        );
        assert_eq!(
            update_for(&mut p, "1 70 0 0"),
            Some(Update::Event(Event::Off { ms: 50 }))
        );
        assert_eq!(update_for(&mut p, "garbage"), None);
        assert_eq!(
            update_for(&mut p, "# unsupported no vibrator"),
            Some(Update::Unavailable("no vibrator".into()))
        );
    }

    #[test]
    fn the_embedded_jar_is_a_dex_jar() {
        assert_eq!(&JAR[..2], b"PK");
        assert!(JAR.windows(11).any(|w| w == b"classes.dex"));
        assert_eq!(jar_sha256().len(), 64);
    }

    /// A fake adb server: every connection reads `host:transport:..` and a
    /// `shell:` request; the sha256sum query gets the jar's hash, the watcher
    /// start gets `lines` and then the connection closes.
    async fn fake_adb(lines: &'static str) -> String {
        use tokio::io::AsyncWriteExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    for _ in 0..2 {
                        let mut len = [0u8; 4];
                        sock.read_exact(&mut len).await.unwrap();
                        let n =
                            usize::from_str_radix(std::str::from_utf8(&len).unwrap(), 16).unwrap();
                        let mut req = vec![0u8; n];
                        sock.read_exact(&mut req).await.unwrap();
                        sock.write_all(b"OKAY").await.unwrap();
                        let req = String::from_utf8(req).unwrap();
                        if req.contains("sha256sum") {
                            let reply = format!("{}  {REMOTE_JAR}\n", jar_sha256());
                            sock.write_all(reply.as_bytes()).await.unwrap();
                            return;
                        }
                    }
                    sock.write_all(lines.as_bytes()).await.unwrap();
                });
            }
        });
        addr
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_watcher_turns_the_adb_stream_into_updates() {
        let addr = fake_adb("# ready 1\n1 10 0 0\n1 20 0 1\n1 70 0 0\n").await;
        let mut w = spawn(AdbClient::new(addr), "dev".into());
        let mut got = Vec::new();
        while let Ok(Some(u)) =
            tokio::time::timeout(std::time::Duration::from_secs(5), w.rx.recv()).await
        {
            got.push(u);
        }
        assert_eq!(
            got,
            vec![
                Update::Event(Event::On),
                Update::Event(Event::Off { ms: 50 }),
                Update::Unavailable(EXITED.into()),
            ]
        );
    }

    #[test]
    fn events_print_as_text_and_json() {
        let st = crate::style::Style::plain();
        assert_eq!(
            format_event(Event::On, "12:00:00.000", &st),
            "12:00:00.000 on"
        );
        assert_eq!(
            format_event(Event::Off { ms: 120 }, "12:00:00.120", &st),
            "12:00:00.120 off (120 ms)"
        );
        assert_eq!(event_json(Event::On, 5), r#"{"on":true,"ts":5}"#);
        assert_eq!(
            event_json(Event::Off { ms: 7 }, 9),
            r#"{"ms":7,"on":false,"ts":9}"#
        );
    }
}
