//! Forwarding the device's vibrations.
//!
//! adbhub runs [`CLASS`] (helper/vibwatch/) on the device with `app_process`,
//! like scrcpy-server. The same jar holds the task watcher (`crate::taskwatch`). It registers a vibrator state listener per vibrator
//! (Android 12+, the shell user may) and prints one line per state change.
//! This module pushes the jar, parses the lines and turns them into
//! [`Event`]s: the timing (a short tick is one pulse, a long vibration is on
//! and off) and, for long ones, what plays (usage, strength) to leave out the
//! system's own hardware feedback. The hub sends the events to one web viewer, `adbhub vibrations`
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

/// What the vibrator service says it plays, for a long vibration (the `I`
/// line of the watcher). `None` fields are unknown.
#[derive(Debug, Clone, PartialEq)]
pub struct Info {
    pub usage: Option<String>,
    pub package: Option<String>,
    /// The strongest amplitude of the waveform, 0 to 1 (`None` for a
    /// prebaked effect, which has no amplitudes).
    pub peak: Option<f32>,
}

/// Peaks below this are not worth a browser vibration.
const MIN_PEAK: f32 = 0.2;

impl Info {
    /// Whether the vibration is worth forwarding. The system's own haptics
    /// for hardware events (`HARDWARE_FEEDBACK`: SystemUI's feedback when a
    /// key wakes the device, fingerprint, ...) are not app content, nor are
    /// SystemUI's long touch haptics: the volume panel ramps its slider
    /// haptics after a volume or mute key, a burst of effects that supersede
    /// each other (forwarded, it buzzed the browser for seconds). A waveform
    /// that never gets strong is inaudible on the device already.
    pub fn worth_forwarding(&self) -> bool {
        let system_ui_touch = self.usage.as_deref() == Some("TOUCH")
            && self.package.as_deref() == Some("com.android.systemui");
        self.usage.as_deref() != Some("HARDWARE_FEEDBACK")
            && !system_ui_touch
            && self.peak.is_none_or(|p| p >= MIN_PEAK)
    }
}

/// One line of the watcher's output.
#[derive(Debug, Clone, PartialEq)]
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
    /// `L MONO_MS`: the vibration that began at `mono_ms` still runs after
    /// the hold time; an `Info` follows.
    Long { mono_ms: u64 },
    /// `I MONO_MS USAGE PKG PEAK MS` for that vibration.
    Info { mono_ms: u64, info: Info },
}

fn unknown(token: &str) -> Option<String> {
    (token != "-").then(|| token.to_owned())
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
    let first = it.next()?;
    match first {
        "L" => {
            let mono_ms = it.next()?.parse().ok()?;
            return it.next().is_none().then_some(Line::Long { mono_ms });
        }
        "I" => {
            let mono_ms = it.next()?.parse().ok()?;
            let usage = unknown(it.next()?);
            let package = unknown(it.next()?);
            let peak = unknown(it.next()?).and_then(|p| p.parse().ok());
            return Some(Line::Info {
                mono_ms,
                info: Info {
                    usage,
                    package,
                    peak,
                },
            });
        }
        _ => {}
    }
    let _epoch: u64 = first.parse().ok()?;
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

/// A device that vibrates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// A short vibration (an app's haptic tick) that is over: it lasted `ms`.
    /// Reported when it ends, as one pulse, because a browser cannot cancel
    /// such a short vibration reliably.
    Pulse { ms: u64 },
    /// A long vibration started.
    On,
    /// The long vibration stopped after `ms`.
    Off { ms: u64 },
}

/// Where the current vibration is on its way to an [`Event`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    /// Running, not yet "long".
    Short,
    /// Long, waiting for the `I` line that says whether to forward it.
    Awaiting,
    /// It ended while waiting for the `I` line; it lasted `ms`.
    Ended { ms: u64 },
    /// `On` was sent.
    Forwarded,
    /// Not worth forwarding: its end is no event.
    Dropped,
}

/// Turns the watcher's lines into events. The device is "vibrating" while any
/// vibrator is on (the state each vibrator reports when the listener
/// registers, off, is no event). Vibrations that end within the watcher's
/// hold time (25 ms) are one [`Event::Pulse`]; longer ones wait for the
/// watcher's `I` line (what plays: usage, strength) and are dropped when
/// [`Info::worth_forwarding`] says no, else [`Event::On`] then [`Event::Off`].
#[derive(Debug, Default)]
pub struct Pairer {
    active: BTreeSet<i32>,
    since: u64,
    phase: Phase,
}

impl Pairer {
    pub fn feed(&mut self, line: &Line) -> Option<Event> {
        match *line {
            Line::State {
                vibrator,
                on,
                mono_ms,
            } => self.state(vibrator, on, mono_ms),
            Line::Long { mono_ms } => {
                if self.phase == Phase::Short && mono_ms == self.since {
                    self.phase = Phase::Awaiting;
                }
                None
            }
            Line::Info { mono_ms, ref info } => self.info(mono_ms, info),
            Line::Ready(_) | Line::Unsupported(_) => None,
        }
    }

    fn state(&mut self, vibrator: i32, on: bool, mono_ms: u64) -> Option<Event> {
        if on {
            let was_idle = self.active.is_empty();
            self.active.insert(vibrator);
            if was_idle {
                self.since = mono_ms;
                self.phase = Phase::Short;
            }
        } else if self.active.remove(&vibrator) && self.active.is_empty() {
            let ms = mono_ms.saturating_sub(self.since);
            let (phase, event) = match self.phase {
                Phase::Short => (Phase::Idle, Some(Event::Pulse { ms })),
                Phase::Awaiting => (Phase::Ended { ms }, None),
                Phase::Forwarded => (Phase::Idle, Some(Event::Off { ms })),
                // Idle and Ended cannot be active; Dropped ends silently.
                _ => (Phase::Idle, None),
            };
            self.phase = phase;
            return event;
        }
        None
    }

    fn info(&mut self, mono_ms: u64, info: &Info) -> Option<Event> {
        if mono_ms != self.since {
            return None;
        }
        let forward = info.worth_forwarding();
        match self.phase {
            Phase::Awaiting if forward => {
                self.phase = Phase::Forwarded;
                Some(Event::On)
            }
            Phase::Awaiting => {
                self.phase = Phase::Dropped;
                None
            }
            Phase::Ended { ms } => {
                self.phase = Phase::Idle;
                forward.then_some(Event::Pulse { ms })
            }
            _ => None,
        }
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
        other => pairer.feed(&other).map(Update::Event),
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

/// One push at a time: the vibration and the task watcher share the jar, and
/// both may find it missing at once.
static PUSH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Pushes the jar unless the device has this exact one.
pub async fn ensure_jar(adb: &AdbClient, serial: &str) -> Result<()> {
    let _one_at_a_time = PUSH.lock().await;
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

/// One event as terminal text: `12:34:56.789 on`, `... off (120 ms)` or
/// `... pulse (12 ms)`.
pub fn format_event(event: Event, time: &str, st: &Style) -> String {
    let (paint, text) = match event {
        Event::Pulse { ms } => (Paint::Green, format!("pulse ({ms} ms)")),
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
/// adds `"ms"`, a pulse is `{"ts":...,"pulse_ms":12}`.
pub fn event_json(event: Event, epoch_ms: i64) -> String {
    match event {
        Event::Pulse { ms } => serde_json::json!({ "ts": epoch_ms, "pulse_ms": ms }),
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

    fn st(on: bool, mono: u64) -> Line {
        Line::State {
            vibrator: 0,
            on,
            mono_ms: mono,
        }
    }

    fn info(usage: &str, peak: Option<f32>) -> Info {
        Info {
            usage: Some(usage.into()),
            package: Some("pkg".into()),
            peak,
        }
    }

    #[test]
    fn info_lines_parse() {
        assert_eq!(parse_line("L 123"), Some(Line::Long { mono_ms: 123 }));
        assert_eq!(parse_line("L"), None);
        assert_eq!(
            parse_line("I 123 TOUCH de.app 0.78 31"),
            Some(Line::Info {
                mono_ms: 123,
                info: Info {
                    usage: Some("TOUCH".into()),
                    package: Some("de.app".into()),
                    peak: Some(0.78),
                }
            })
        );
        assert_eq!(
            parse_line("I 5 - - - 140"),
            Some(Line::Info {
                mono_ms: 5,
                info: Info {
                    usage: None,
                    package: None,
                    peak: None
                }
            })
        );
    }

    #[test]
    fn a_short_vibration_is_one_pulse() {
        let mut p = Pairer::default();
        assert_eq!(p.feed(&st(false, 10)), None, "initial off");
        assert_eq!(p.feed(&st(true, 100)), None, "no event at the start");
        assert_eq!(p.feed(&st(true, 105)), None, "repeated on");
        assert_eq!(p.feed(&st(false, 111)), Some(Event::Pulse { ms: 11 }));
        assert_eq!(p.feed(&st(false, 120)), None, "repeated off");
        assert_eq!(p.feed(&st(true, 500)), None);
        assert_eq!(p.feed(&st(false, 520)), Some(Event::Pulse { ms: 20 }));
    }

    #[test]
    fn a_long_vibration_waits_for_its_info_then_is_on_and_off() {
        let mut p = Pairer::default();
        assert_eq!(p.feed(&st(true, 100)), None);
        assert_eq!(p.feed(&Line::Long { mono_ms: 100 }), None);
        assert_eq!(
            p.feed(&Line::Info {
                mono_ms: 100,
                info: info("TOUCH", None)
            }),
            Some(Event::On)
        );
        assert_eq!(p.feed(&st(false, 400)), Some(Event::Off { ms: 300 }));
    }

    #[test]
    fn a_long_vibration_that_ends_before_its_info_is_a_pulse() {
        let mut p = Pairer::default();
        p.feed(&st(true, 100));
        p.feed(&Line::Long { mono_ms: 100 });
        assert_eq!(p.feed(&st(false, 130)), None, "waits for the info");
        assert_eq!(
            p.feed(&Line::Info {
                mono_ms: 100,
                info: info("TOUCH", Some(1.0))
            }),
            Some(Event::Pulse { ms: 30 })
        );
    }

    #[test]
    fn hardware_feedback_and_weak_waveforms_are_dropped() {
        for (usage, peak) in [("HARDWARE_FEEDBACK", Some(1.0)), ("TOUCH", Some(0.1))] {
            let mut p = Pairer::default();
            p.feed(&st(true, 100));
            p.feed(&Line::Long { mono_ms: 100 });
            let i = Line::Info {
                mono_ms: 100,
                info: info(usage, peak),
            };
            assert_eq!(p.feed(&i), None, "{usage}");
            assert_eq!(p.feed(&st(false, 194)), None, "its end is no event");
            // ... and the same when it ended before the info came.
            p.feed(&st(true, 300));
            p.feed(&Line::Long { mono_ms: 300 });
            p.feed(&st(false, 330));
            let i = Line::Info {
                mono_ms: 300,
                info: info(usage, peak),
            };
            assert_eq!(p.feed(&i), None, "{usage}");
            assert_eq!(p.feed(&st(true, 400)), None);
            assert_eq!(p.feed(&st(false, 410)), Some(Event::Pulse { ms: 10 }));
        }
    }

    #[test]
    fn system_ui_touch_haptics_are_dropped_app_touch_is_not() {
        let ui = |package: &str| Info {
            usage: Some("TOUCH".into()),
            package: Some(package.into()),
            peak: Some(1.0),
        };
        assert!(!ui("com.android.systemui").worth_forwarding());
        assert!(ui("de.app").worth_forwarding());
        let mut p = Pairer::default();
        p.feed(&st(true, 100));
        p.feed(&Line::Long { mono_ms: 100 });
        let i = Line::Info {
            mono_ms: 100,
            info: ui("com.android.systemui"),
        };
        assert_eq!(p.feed(&i), None);
        assert_eq!(
            p.feed(&st(false, 360)),
            None,
            "the volume panel's ramp is no event"
        );
    }

    #[test]
    fn an_unknown_or_stale_info_forwards_or_is_ignored() {
        let mut p = Pairer::default();
        p.feed(&st(true, 100));
        p.feed(&Line::Long { mono_ms: 100 });
        let unknown = Info {
            usage: None,
            package: None,
            peak: None,
        };
        assert_eq!(
            p.feed(&Line::Info {
                mono_ms: 7,
                info: info("HARDWARE_FEEDBACK", None)
            }),
            None,
            "an info of another vibration changes nothing"
        );
        assert_eq!(
            p.feed(&Line::Info {
                mono_ms: 100,
                info: unknown
            }),
            Some(Event::On),
            "unknown is forwarded"
        );
    }

    #[test]
    fn several_vibrators_are_one_vibration() {
        let mut p = Pairer::default();
        let on = |id, mono| Line::State {
            vibrator: id,
            on: true,
            mono_ms: mono,
        };
        let off = |id, mono| Line::State {
            vibrator: id,
            on: false,
            mono_ms: mono,
        };
        assert_eq!(p.feed(&on(0, 100)), None);
        assert_eq!(p.feed(&on(1, 102)), None);
        assert_eq!(p.feed(&off(0, 105)), None, "one still runs");
        assert_eq!(p.feed(&off(1, 110)), Some(Event::Pulse { ms: 10 }));
    }

    #[test]
    fn lines_become_updates() {
        let mut p = Pairer::default();
        assert_eq!(update_for(&mut p, "# ready 1"), None);
        assert_eq!(update_for(&mut p, "1 10 0 0"), None);
        assert_eq!(update_for(&mut p, "1 20 0 1"), None);
        assert_eq!(
            update_for(&mut p, "1 31 0 0"),
            Some(Update::Event(Event::Pulse { ms: 11 }))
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
        let addr = fake_adb(
            "# ready 1\n1 10 0 0\n1 20 0 1\nL 20\nI 20 TOUCH app 1.00 30\n1 70 0 0\n1 80 0 1\n1 90 0 0\n",
        )
        .await;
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
                Update::Event(Event::Pulse { ms: 10 }),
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
        assert_eq!(
            format_event(Event::Pulse { ms: 11 }, "12:00:00.011", &st),
            "12:00:00.011 pulse (11 ms)"
        );
        assert_eq!(
            event_json(Event::Pulse { ms: 11 }, 3),
            r#"{"pulse_ms":11,"ts":3}"#
        );
        assert_eq!(event_json(Event::On, 5), r#"{"on":true,"ts":5}"#);
        assert_eq!(
            event_json(Event::Off { ms: 7 }, 9),
            r#"{"ms":7,"on":false,"ts":9}"#
        );
    }
}
