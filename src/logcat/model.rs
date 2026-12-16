//! The data model of logcat: levels, device-local timestamps and entries.

use std::fmt;

use serde::{Deserialize, Serialize};

/// A log priority, ordered from the most to the least chatty.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Level {
    V,
    D,
    I,
    W,
    E,
    F,
    A,
}

impl Level {
    pub fn from_char(c: char) -> Option<Level> {
        Some(match c {
            'V' => Level::V,
            'D' => Level::D,
            'I' => Level::I,
            'W' => Level::W,
            'E' => Level::E,
            'F' => Level::F,
            'A' => Level::A,
            _ => return None,
        })
    }

    pub fn as_char(self) -> char {
        match self {
            Level::V => 'V',
            Level::D => 'D',
            Level::I => 'I',
            Level::W => 'W',
            Level::E => 'E',
            Level::F => 'F',
            Level::A => 'A',
        }
    }

    pub const ALL: [Level; 7] = [
        Level::V,
        Level::D,
        Level::I,
        Level::W,
        Level::E,
        Level::F,
        Level::A,
    ];

    /// `W`, `warn`, `warning` and `Warning` all name the same level.
    pub fn parse(s: &str) -> Option<Level> {
        let s = s.trim().to_ascii_lowercase();
        Some(match s.as_str() {
            "v" | "verbose" => Level::V,
            "d" | "debug" => Level::D,
            "i" | "info" => Level::I,
            "w" | "warn" | "warning" => Level::W,
            "e" | "err" | "error" => Level::E,
            "f" | "fatal" => Level::F,
            "a" | "assert" => Level::A,
            _ => return None,
        })
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_char())
    }
}

/// A wall-clock time on the device (its own time zone), to the millisecond.
/// Field order makes the derived ordering chronological.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Stamp {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub min: u8,
    pub sec: u8,
    pub ms: u16,
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

impl Stamp {
    /// Milliseconds since 1970 as if the wall-clock time were UTC.
    pub fn epoch_ms(&self) -> i64 {
        let days = days_from_civil(
            i64::from(self.year),
            i64::from(self.month),
            i64::from(self.day),
        );
        ((days * 24 + i64::from(self.hour)) * 60 + i64::from(self.min)) * 60_000
            + i64::from(self.sec) * 1000
            + i64::from(self.ms)
    }

    pub fn from_epoch_ms(ms: i64) -> Stamp {
        let days = ms.div_euclid(86_400_000);
        let rest = ms.rem_euclid(86_400_000);
        let (y, m, d) = civil_from_days(days);
        Stamp {
            year: y as i32,
            month: m as u8,
            day: d as u8,
            hour: (rest / 3_600_000) as u8,
            min: (rest / 60_000 % 60) as u8,
            sec: (rest / 1000 % 60) as u8,
            ms: (rest % 1000) as u16,
        }
    }

    pub fn shifted_ms(&self, delta: i64) -> Stamp {
        Stamp::from_epoch_ms(self.epoch_ms() + delta)
    }

    /// `2026-12-16 12:34:56.789`
    pub fn display(&self) -> String {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
            self.year, self.month, self.day, self.hour, self.min, self.sec, self.ms
        )
    }

    /// `12:34:56.789`
    pub fn time(&self) -> String {
        format!(
            "{:02}:{:02}:{:02}.{:03}",
            self.hour, self.min, self.sec, self.ms
        )
    }

    /// What `logcat -T` takes: `MM-DD hh:mm:ss.mmm`.
    pub fn logcat_arg(&self) -> String {
        format!(
            "{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
            self.month, self.day, self.hour, self.min, self.sec, self.ms
        )
    }
}

impl Serialize for Stamp {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.display())
    }
}

/// One log record (consecutive lines of one message joined).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Entry {
    /// Order of arrival in this stream.
    pub seq: u64,
    pub ts: Stamp,
    pub pid: u32,
    pub tid: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uid: Option<u32>,
    pub level: Level,
    pub tag: String,
    pub msg: String,
    /// The app (process name without `:service`) that logged it, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pkg: Option<String>,
    /// A crash or ANR: `FATAL EXCEPTION`, a native fatal signal, `ANR in`.
    pub crash: bool,
}

impl Entry {
    /// `threadtime` style text, one line per line of the message.
    pub fn to_text(&self) -> String {
        let head = format!(
            "{} {:>5} {:>5} {} {}: ",
            self.ts.display(),
            self.pid,
            self.tid,
            self.level,
            self.tag
        );
        self.msg
            .split('\n')
            .map(|l| format!("{head}{l}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Whether this record belongs to a crash or ANR report.
    pub fn is_crash(level: Level, tag: &str, msg: &str) -> bool {
        (tag == "AndroidRuntime" && level >= Level::E)
            || msg.contains("FATAL EXCEPTION")
            || msg.contains("ANR in ")
            || msg.contains("Fatal signal")
            || (tag == "DEBUG" && level >= Level::F)
            || (tag == "libc" && msg.starts_with("Fatal signal"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_parse_and_order() {
        assert_eq!(Level::parse("Warning"), Some(Level::W));
        assert_eq!(Level::parse(" e "), Some(Level::E));
        assert_eq!(Level::parse("x"), None);
        assert!(Level::V < Level::D && Level::E < Level::F && Level::F < Level::A);
        assert_eq!(Level::from_char('I'), Some(Level::I));
        assert_eq!(Level::from_char('?'), None);
    }

    #[test]
    fn stamps_round_trip_and_cross_midnight() {
        let s = Stamp {
            year: 2026,
            month: 12,
            day: 31,
            hour: 23,
            min: 59,
            sec: 59,
            ms: 500,
        };
        assert_eq!(Stamp::from_epoch_ms(s.epoch_ms()), s);
        let next = s.shifted_ms(1000);
        assert_eq!(next.display(), "2027-01-01 00:00:00.500");
        assert_eq!(s.logcat_arg(), "12-31 23:59:59.500");
        assert!(s < next);
        // Leap day.
        let l = Stamp {
            year: 2028,
            month: 2,
            day: 29,
            ..Stamp::default()
        };
        assert_eq!(l.shifted_ms(86_400_000).month, 3);
    }

    #[test]
    fn text_has_one_header_per_line() {
        let e = Entry {
            seq: 1,
            ts: Stamp {
                year: 2026,
                month: 12,
                day: 16,
                hour: 1,
                min: 2,
                sec: 3,
                ms: 4,
            },
            pid: 7,
            tid: 8,
            uid: None,
            level: Level::W,
            tag: "T".into(),
            msg: "a\nb".into(),
            pkg: None,
            crash: false,
        };
        assert_eq!(
            e.to_text(),
            "2026-12-16 01:02:03.004     7     8 W T: a\n2026-12-16 01:02:03.004     7     8 W T: b"
        );
    }

    #[test]
    fn crash_detection() {
        assert!(Entry::is_crash(
            Level::E,
            "AndroidRuntime",
            "FATAL EXCEPTION: main"
        ));
        assert!(Entry::is_crash(
            Level::I,
            "ActivityManager",
            "ANR in com.x (com.x/.Main)"
        ));
        assert!(Entry::is_crash(
            Level::F,
            "libc",
            "Fatal signal 11 (SIGSEGV)"
        ));
        assert!(!Entry::is_crash(Level::I, "Foo", "all good"));
        assert!(!Entry::is_crash(
            Level::D,
            "AndroidRuntime",
            "START com.android.internal.os.RuntimeInit"
        ));
    }
}
