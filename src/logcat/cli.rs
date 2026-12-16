//! `adbhub logcat`: colored output and the command's logic.

use std::io::Write;

use anyhow::{Context, Result, bail};
use tokio::sync::mpsc;

use super::model::{Entry, Level};
use super::procs;
use super::query::Query;
use super::stream::{self, Item};
use crate::connect::Session;
use crate::style::{Glyph, Paint, Style};

/// `--level` values (letters are accepted too, and not offered).
pub fn level_values() -> clap::builder::PossibleValuesParser {
    use clap::builder::PossibleValue;
    const LEVELS: [(&str, &str, &str); 6] = [
        ("verbose", "V", "v"),
        ("debug", "D", "d"),
        ("info", "I", "i"),
        ("warn", "W", "w"),
        ("error", "E", "e"),
        ("fatal", "F", "f"),
    ];
    clap::builder::PossibleValuesParser::new(
        LEVELS.map(|(n, up, low)| PossibleValue::new(n).aliases([up, low])),
    )
}

/// `--buffer` values.
pub fn buffer_values() -> clap::builder::PossibleValuesParser {
    clap::builder::PossibleValuesParser::new(super::query::BUFFERS)
}

/// The color of a level: gray, blue, green, yellow, red, bold magenta.
pub fn level_paint(level: Level) -> Paint {
    match level {
        Level::V => Paint::Gray,
        Level::D => Paint::Blue,
        Level::I => Paint::Green,
        Level::W => Paint::Yellow,
        Level::E => Paint::Red,
        Level::F | Level::A => Paint::BoldMagenta,
    }
}

/// A stable color per tag (FNV-1a of the name).
pub fn tag_paint(tag: &str) -> Paint {
    const PALETTE: [Paint; 5] = [
        Paint::Cyan,
        Paint::Blue,
        Paint::Magenta,
        Paint::Yellow,
        Paint::Green,
    ];
    let mut h: u32 = 0x811c_9dc5;
    for b in tag.bytes() {
        h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
    }
    PALETTE[h as usize % PALETTE.len()]
}

/// One entry as terminal text: `12:34:56.789 W com.x/Tag: message`; the lines
/// of a multi-line message follow, indented.
pub fn format_entry(e: &Entry, st: &Style) -> String {
    let who = match (&e.pkg, e.pid) {
        (Some(p), _) => p.clone(),
        (None, 0) => String::new(),
        (None, pid) => pid.to_string(),
    };
    let mut lines = e.msg.lines();
    let first = lines.next().unwrap_or("");
    let body = |text: &str| st.paint(level_paint(e.level), text);
    let mut out = String::new();
    if e.ts.year != 0 {
        out.push_str(&st.paint(Paint::Dim, &e.ts.time()));
        out.push(' ');
    }
    out.push_str(&st.paint(level_paint(e.level), &e.level.to_string()));
    out.push(' ');
    if e.crash && st.icons {
        out.push_str(&st.paint(Paint::Red, Glyph::Bug.icon()));
        out.push(' ');
    }
    if !who.is_empty() {
        out.push_str(&st.paint(Paint::Dim, &who));
        out.push('/');
    }
    out.push_str(&st.paint(tag_paint(&e.tag), &e.tag));
    out.push_str(": ");
    out.push_str(&body(first));
    for l in lines {
        out.push_str("\n    ");
        out.push_str(&body(l));
    }
    out
}

/// Turn `--app` values into package names using `catalog` (`(label, package)`):
/// a package, a label, or part of either. A dotted name unknown to the catalog
/// is taken as a package (it may be a system app).
pub fn resolve_apps(args: &[String], catalog: &[(String, String)]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for arg in args {
        let low = arg.to_lowercase();
        let mut hits: Vec<&str> = catalog
            .iter()
            .filter(|(_, p)| p == arg)
            .map(|(_, p)| p.as_str())
            .collect();
        if hits.is_empty() {
            hits = catalog
                .iter()
                .filter(|(l, _)| l.to_lowercase() == low)
                .map(|(_, p)| p.as_str())
                .collect();
        }
        if hits.is_empty() {
            hits = catalog
                .iter()
                .filter(|(l, p)| l.to_lowercase().contains(&low) || p.to_lowercase().contains(&low))
                .map(|(_, p)| p.as_str())
                .collect();
        }
        if hits.is_empty() {
            if arg.contains('.') {
                hits.push(arg.as_str());
            } else {
                bail!("no app matches {arg:?}");
            }
        }
        for h in hits {
            if !out.iter().any(|o| o == h) {
                out.push(h.to_owned());
            }
        }
    }
    Ok(out)
}

/// `(label, package)` of the apps of a device: the hub's list (labels) or, on a
/// node, the installed packages with a label made from the name.
pub async fn catalog(session: &Session, id: &str, serial: &str) -> Vec<(String, String)> {
    if !session.client.is_node()
        && let Ok(apps) = session.client.apps(id, false).await
    {
        return apps.into_iter().map(|a| (a.label, a.package)).collect();
    }
    match procs::fetch_packages(session.adb(), serial).await {
        Ok(pkgs) => pkgs
            .into_iter()
            .map(|p| (crate::apps::friendly_label_from_package(&p), p))
            .collect(),
        Err(_) => Vec::new(),
    }
}

pub struct Args {
    pub apps: Vec<String>,
    pub foreground: bool,
    pub query: Query,
    pub json: bool,
    pub clear: bool,
}

/// Run `adbhub logcat` for the device `id`.
pub async fn run(session: &Session, id: &str, mut args: Args, st: &Style) -> Result<()> {
    let serial = session.connect(id).await?;
    let adb = session.adb().clone();
    if args.clear {
        let buffers = args.query.buffer.clone().unwrap_or_default();
        let cmd = if buffers.is_empty() {
            "logcat -c".to_owned()
        } else {
            // Validated by the query compiler for the stream; here directly.
            for b in buffers.split(',') {
                anyhow::ensure!(super::query::BUFFERS.contains(&b), "unknown buffer {b:?}");
            }
            format!("logcat -b {buffers} -c")
        };
        let out = adb.shell(&serial, &cmd).await?;
        let out = out.trim();
        anyhow::ensure!(out.is_empty(), "{out}");
        crate::style::success("log buffers cleared");
        return Ok(());
    }
    let mut apps = args.apps.clone();
    if !apps.is_empty() {
        let cat = catalog(session, id, &serial).await;
        apps = resolve_apps(&apps, &cat)?;
    }
    if args.foreground {
        match procs::foreground(&adb, &serial).await? {
            Some(p) => apps.push(p),
            None => bail!("cannot tell which app is in the foreground"),
        }
    }
    if !apps.is_empty() {
        args.query.app = Some(apps.join(","));
    }
    let clock = stream::device_clock(&adb, &serial).await;
    let plan = args.query.compile(&clock)?;
    let (tx, mut rx) = mpsc::channel(64);
    let task = tokio::spawn(stream::run(adb, serial, plan, clock, tx, false));
    let stdout = std::io::stdout();
    let mut w = std::io::BufWriter::new(stdout.lock());
    let mut result = Ok(());
    'outer: while let Some(item) = rx.recv().await {
        match item {
            Item::Entries(batch) => {
                for e in batch {
                    let line = if args.json {
                        serde_json::to_string(&e)?
                    } else {
                        format_entry(&e, st)
                    };
                    if writeln!(w, "{line}").is_err() {
                        break 'outer;
                    }
                }
                if w.flush().is_err() {
                    break;
                }
            }
            Item::Dropped(n) => crate::style::warn(&format!("{n} lines dropped")),
            Item::Error(err) => {
                result = Err(anyhow::anyhow!(err)).context("logcat");
                break;
            }
            Item::End => break,
        }
    }
    let _ = w.flush();
    task.abort();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logcat::model::Stamp;

    fn entry(level: Level, tag: &str, msg: &str) -> Entry {
        Entry {
            seq: 1,
            ts: Stamp {
                year: 2026,
                month: 12,
                day: 16,
                hour: 12,
                min: 34,
                sec: 56,
                ms: 789,
            },
            pid: 1234,
            tid: 1,
            uid: None,
            level,
            tag: tag.into(),
            msg: msg.into(),
            pkg: Some("com.x".into()),
            crash: false,
        }
    }

    #[test]
    fn level_colors() {
        assert_eq!(level_paint(Level::V), Paint::Gray);
        assert_eq!(level_paint(Level::D), Paint::Blue);
        assert_eq!(level_paint(Level::I), Paint::Green);
        assert_eq!(level_paint(Level::W), Paint::Yellow);
        assert_eq!(level_paint(Level::E), Paint::Red);
        assert_eq!(level_paint(Level::F), Paint::BoldMagenta);
        assert_eq!(level_paint(Level::A), Paint::BoldMagenta);
    }

    #[test]
    fn tag_colors_are_stable() {
        assert_eq!(tag_paint("ActivityManager"), tag_paint("ActivityManager"));
        let distinct: std::collections::HashSet<_> =
            ["a", "b", "Foo", "Bar", "Wifi", "chatty", "x1"]
                .iter()
                .map(|t| format!("{:?}", tag_paint(t)))
                .collect();
        assert!(distinct.len() > 1);
    }

    #[test]
    fn plain_and_colored_lines() {
        let e = entry(Level::W, "Tag", "hello\nsecond");
        let plain = format_entry(&e, &Style::plain());
        assert_eq!(plain, "12:34:56.789 W com.x/Tag: hello\n    second");
        let colored = format_entry(
            &e,
            &Style {
                color: true,
                icons: false,
            },
        );
        assert!(colored.contains("\x1b[33mW\x1b[0m"), "{colored:?}");
        assert!(colored.contains("\x1b[33mhello\x1b[0m"));
        let mut c = entry(Level::E, "AndroidRuntime", "FATAL EXCEPTION");
        c.crash = true;
        c.pkg = None;
        let icons = format_entry(
            &c,
            &Style {
                color: false,
                icons: true,
            },
        );
        assert!(
            icons.contains(Glyph::Bug.icon()) && icons.contains("1234/AndroidRuntime"),
            "{icons}"
        );
    }

    fn catalog() -> Vec<(String, String)> {
        vec![
            ("Firefox".into(), "org.mozilla.firefox".into()),
            ("Settings".into(), "com.android.settings".into()),
            ("Firefox Focus".into(), "org.mozilla.focus".into()),
        ]
    }

    #[test]
    fn apps_by_package_label_or_part() {
        let c = catalog();
        let r = |a: &[&str]| resolve_apps(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &c);
        assert_eq!(
            r(&["org.mozilla.firefox"]).unwrap(),
            ["org.mozilla.firefox"]
        );
        assert_eq!(r(&["settings"]).unwrap(), ["com.android.settings"]);
        assert_eq!(
            r(&["Firefox"]).unwrap(),
            ["org.mozilla.firefox"],
            "exact label wins"
        );
        assert_eq!(r(&["mozilla"]).unwrap().len(), 2);
        assert_eq!(r(&["com.unknown.system"]).unwrap(), ["com.unknown.system"]);
        assert!(r(&["nothing"]).is_err());
        assert_eq!(
            r(&["settings", "Settings"]).unwrap().len(),
            1,
            "deduplicated"
        );
    }
}
