//! The device's media volume (`STREAM_MUSIC`): the level, its range and the
//! mute state, read with `cmd media_session` and `dumpsys audio`, set with
//! `cmd media_session volume --set` and the mute key. Shared by the web API
//! and the CLI.

use anyhow::{Context, Result, anyhow};
use serde::Serialize;

use crate::adb::AdbClient;

/// KEYCODE_VOLUME_MUTE: toggles the mute of the stream the volume keys control.
const KEY_MUTE: u32 = 164;

/// One round trip: the level and range, then the music stream's block of the
/// audio service dump (it holds the mute flag).
const READ_CMD: &str = "cmd media_session volume --stream 3 --get 2>&1; \
    echo '--dump--'; dumpsys audio 2>/dev/null | sed -n '/^- STREAM_MUSIC:/,/Volume Group/p'";

/// The media volume of a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Volume {
    pub level: u32,
    pub max: u32,
    pub muted: bool,
}

impl Volume {
    /// The level as a percentage of the range.
    pub fn percent(&self) -> u32 {
        (self.level * 100 + self.max / 2)
            .checked_div(self.max)
            .unwrap_or(0)
    }
}

/// Parses the output of [`READ_CMD`].
pub fn parse(out: &str) -> Option<Volume> {
    let (head, dump) = out.split_once("--dump--").unwrap_or((out, ""));
    let rest = head.split("volume is ").nth(1)?;
    let level = rest.split_whitespace().next()?.parse().ok()?;
    let max = rest
        .split_once("..")
        .and_then(|(_, r)| r.split(']').next())
        .and_then(|m| m.trim().parse().ok())?;
    // "Muted: true" (the user's mute); "Muted Internally" is the system's.
    let muted = dump
        .lines()
        .find_map(|l| l.trim().strip_prefix("Muted:"))
        .is_some_and(|v| v.trim() == "true");
    Some(Volume { level, max, muted })
}

/// Reads the media volume of `serial`.
pub async fn get(adb: &AdbClient, serial: &str) -> Result<Volume> {
    let out = adb.shell(serial, READ_CMD).await?;
    parse(&out).ok_or_else(|| anyhow!("cannot read the volume: {}", out.trim()))
}

/// Sets the level (clamped to the device's range), then returns the volume.
pub async fn set_level(adb: &AdbClient, serial: &str, level: u32) -> Result<Volume> {
    let now = get(adb, serial).await?;
    let level = level.min(now.max);
    let out = adb
        .shell(
            serial,
            &format!("cmd media_session volume --stream 3 --set {level} 2>&1"),
        )
        .await?;
    if out.contains("Exception") {
        return Err(anyhow!("setting the volume failed: {}", out.trim()));
    }
    get(adb, serial).await.context("reading the volume back")
}

/// Mutes or unmutes (the mute key only toggles, so it is pressed when the
/// state differs), then returns the volume.
pub async fn set_muted(adb: &AdbClient, serial: &str, muted: bool) -> Result<Volume> {
    let now = get(adb, serial).await?;
    if now.muted != muted {
        adb.shell(serial, &format!("input keyevent {KEY_MUTE}"))
            .await?;
        // The audio service applies the key asynchronously.
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }
    get(adb, serial).await.context("reading the volume back")
}

// ---- Following another device's volume -------------------------------------------------

/// Prints the media level and range (`volume is N in range [0..M]`) once and
/// then whenever it changes: a loop on the device, so a change costs no adb
/// round trip (`cmd` asks the running media service, it starts no VM).
const WATCH_CMD: &str = "p=; while :; do \
    v=$(cmd media_session volume --stream 3 --get 2>&1 | grep 'volume is'); \
    if [ \"$v\" != \"$p\" ]; then echo \"$v\"; p=$v; fi; sleep 0.3; done";

/// The level and range of a `volume is N in range [0..M]` line.
pub fn parse_level(line: &str) -> Option<(u32, u32)> {
    let v = parse(line)?;
    Some((v.level, v.max))
}

/// The level on a `target_max` range that matches `level` of `max`.
pub fn scale(level: u32, max: u32, target_max: u32) -> u32 {
    (level * target_max + max / 2)
        .checked_div(max)
        .unwrap_or(0)
        .min(target_max)
}

/// Makes `target`'s media volume follow `source`'s: the source's level, as a
/// share of its range, is set on the target at once and after every change
/// (the volume keys of the phone in your hand drive the device you stream).
/// Calls `on_set` with the target's volume after each change. Runs until the
/// source's watch ends (an error) or the future is dropped.
pub async fn follow(
    source_adb: &AdbClient,
    source: &str,
    target_adb: &AdbClient,
    target: &str,
    mut on_set: impl FnMut(Volume),
) -> Result<()> {
    use tokio::io::AsyncReadExt;
    let target_max = get(target_adb, target)
        .await
        .context("reading the target's volume")?
        .max;
    let mut watch = source_adb
        .open_device_service(source, &format!("shell:{WATCH_CMD}"))
        .await
        .context("watching the source's volume")?;
    let mut buf = vec![0u8; 1024];
    let mut line: Vec<u8> = Vec::new();
    let mut last: Option<u32> = None;
    loop {
        let n = match watch.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        // Only the newest level of a burst (a held volume key) is applied.
        let mut newest = None;
        for &b in &buf[..n] {
            if b != b'\n' {
                if line.len() < 256 {
                    line.push(b);
                }
                continue;
            }
            if let Some(lm) = parse_level(&String::from_utf8_lossy(&line)) {
                newest = Some(lm);
            }
            line.clear();
        }
        let Some((level, max)) = newest else { continue };
        let want = scale(level, max, target_max);
        if last == Some(want) {
            continue;
        }
        let out = target_adb
            .shell(
                target,
                &format!("cmd media_session volume --stream 3 --set {want} 2>&1"),
            )
            .await?;
        if out.contains("Exception") {
            return Err(anyhow!("setting the volume failed: {}", out.trim()));
        }
        last = Some(want);
        on_set(Volume {
            level: want,
            max: target_max,
            muted: false,
        });
    }
    Err(anyhow!("the source device stopped reporting its volume"))
}

/// What `adbhub volume` does to the volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// An absolute level of the device's range.
    Level(u32),
    /// A percentage of the range.
    Percent(u32),
    /// Steps up (positive) or down.
    Delta(i32),
    Mute,
    Unmute,
}

/// The values `adbhub volume` takes, for the help and the completions.
pub const VALUES: &[(&str, &str)] = &[
    ("mute", "mute the device"),
    ("unmute", "unmute the device"),
    ("+1", "one step louder"),
    ("-1", "one step quieter"),
    ("50%", "half of the range (any percentage)"),
    ("7", "level 7 of the device's range"),
];

impl std::str::FromStr for Change {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let bad = || format!("not a volume: {s} (use N, N%, +N, -N, mute or unmute)");
        match s {
            "mute" => return Ok(Change::Mute),
            "unmute" => return Ok(Change::Unmute),
            _ => {}
        }
        if let Some(p) = s.strip_suffix('%') {
            return p
                .parse::<u32>()
                .ok()
                .filter(|p| *p <= 100)
                .map(Change::Percent)
                .ok_or_else(bad);
        }
        if s.starts_with(['+', '-']) {
            return s.parse::<i32>().map(Change::Delta).map_err(|_| bad());
        }
        s.parse().map(Change::Level).map_err(|_| bad())
    }
}

/// Applies a change and returns the volume afterwards.
pub async fn apply(adb: &AdbClient, serial: &str, change: Change) -> Result<Volume> {
    match change {
        Change::Mute => set_muted(adb, serial, true).await,
        Change::Unmute => set_muted(adb, serial, false).await,
        Change::Level(n) => set_level(adb, serial, n).await,
        Change::Percent(p) => {
            let now = get(adb, serial).await?;
            set_level(adb, serial, (p * now.max + 50) / 100).await
        }
        Change::Delta(d) => {
            let now = get(adb, serial).await?;
            set_level(adb, serial, now.level.saturating_add_signed(d)).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUT: &str = "[V] will control stream=3 (STREAM_MUSIC)\n[V] volume is 7 in range [0..15]\n\
--dump--\n- STREAM_MUSIC:\n   Muted: true\n   Muted Internally: false\n   Min: 0\n   Max: 15\n   Volume Group: AUDIO_STREAM_MUSIC\n";

    #[test]
    fn parses_level_range_and_mute() {
        let v = parse(OUT).unwrap();
        assert_eq!(
            v,
            Volume {
                level: 7,
                max: 15,
                muted: true
            }
        );
        assert_eq!(v.percent(), 47);
    }

    #[test]
    fn missing_dump_means_not_muted() {
        let v = parse("volume is 20 in range [0..25]\n--dump--\n").unwrap();
        assert!(!v.muted);
        assert_eq!(v.percent(), 80);
        assert!(parse("garbage").is_none());
    }

    #[test]
    fn parses_changes() {
        let c = |s: &str| s.parse::<Change>();
        assert_eq!(c("7"), Ok(Change::Level(7)));
        assert_eq!(c("50%"), Ok(Change::Percent(50)));
        assert_eq!(c("+2"), Ok(Change::Delta(2)));
        assert_eq!(c("-3"), Ok(Change::Delta(-3)));
        assert_eq!(c("mute"), Ok(Change::Mute));
        assert_eq!(c("unmute"), Ok(Change::Unmute));
        assert!(c("150%").is_err());
        assert!(c("loud").is_err());
    }

    #[test]
    fn scales_between_ranges() {
        assert_eq!(scale(7, 15, 25), 12);
        assert_eq!(scale(15, 15, 25), 25);
        assert_eq!(scale(0, 15, 25), 0);
        assert_eq!(scale(25, 25, 15), 15);
        assert_eq!(scale(3, 0, 15), 0);
        assert_eq!(
            parse_level("[V] volume is 4 in range [0..15]"),
            Some((4, 15))
        );
        assert_eq!(parse_level("[V] will control stream=3"), None);
    }

    #[test]
    fn level_zero_has_no_percent() {
        let v = parse("volume is 0 in range [0..15]").unwrap();
        assert_eq!((v.level, v.percent()), (0, 0));
    }
}
