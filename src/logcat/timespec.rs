//! Time arguments: `10m`, `1h30m`, `today`, `12:30`, `2026-12-16T09:00`, ...
//! All resolve to a device-local [`Stamp`].

use anyhow::{Context, Result, bail};

use super::model::Stamp;

/// The device's wall clock and its offset from UTC, from
/// `date '+%Y-%m-%d %H:%M:%S %z'`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceClock {
    pub now: Stamp,
    pub offset_min: i32,
}

pub const CLOCK_COMMAND: &str = "date '+%Y-%m-%d %H:%M:%S %z'";

impl DeviceClock {
    /// The host's clock as a fallback (UTC).
    pub fn host() -> Self {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        Self {
            now: Stamp::from_epoch_ms(ms),
            offset_min: 0,
        }
    }

    pub fn parse(out: &str) -> Result<Self> {
        let out = out.trim();
        let (date, rest) = out.split_once(' ').context("no date")?;
        let (time, zone) = rest.split_once(' ').unwrap_or((rest, "+0000"));
        let now = parse_datetime(&format!("{date}T{time}")).context("bad device date")?;
        Ok(Self {
            now,
            offset_min: parse_offset(zone).unwrap_or(0),
        })
    }
}

/// `+0100`, `-05:30`, `Z`.
fn parse_offset(s: &str) -> Option<i32> {
    if s == "Z" || s == "z" {
        return Some(0);
    }
    let sign = match s.chars().next()? {
        '+' => 1,
        '-' => -1,
        _ => return None,
    };
    let digits: String = s[1..].chars().filter(char::is_ascii_digit).collect();
    if digits.len() != 4 {
        return None;
    }
    let (h, m): (i32, i32) = (digits[..2].parse().ok()?, digits[2..].parse().ok()?);
    Some(sign * (h * 60 + m))
}

/// `10m`, `90s`, `1h30m`, `2d`; a bare number is seconds. Milliseconds.
pub fn parse_duration(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let mut total = 0i64;
    let mut num = String::new();
    let mut seen = false;
    for c in s.chars() {
        if c.is_ascii_digit() {
            num.push(c);
            continue;
        }
        let n: i64 = num.parse().ok()?;
        num.clear();
        total += n * match c.to_ascii_lowercase() {
            's' => 1000,
            'm' => 60_000,
            'h' => 3_600_000,
            'd' => 86_400_000,
            'w' => 7 * 86_400_000,
            _ => return None,
        };
        seen = true;
    }
    if !num.is_empty() {
        if seen {
            return None;
        }
        total = num.parse::<i64>().ok()? * 1000;
    }
    Some(total)
}

/// `YYYY-MM-DD[ T]HH:MM[:SS[.mmm]]` or `YYYY-MM-DD`, no zone.
fn parse_datetime(s: &str) -> Option<Stamp> {
    let (date, time) = match s.split_once(['T', ' ']) {
        Some((d, t)) => (d, Some(t)),
        None => (s, None),
    };
    let mut d = date.split('-');
    let (year, month, day): (i32, u8, u8) = (
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
    );
    if d.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (hour, min, sec, ms) = match time {
        None => (0, 0, 0, 0),
        Some(t) => parse_hms(t)?,
    };
    Some(Stamp {
        year,
        month,
        day,
        hour,
        min,
        sec,
        ms,
    })
}

fn parse_hms(t: &str) -> Option<(u8, u8, u8, u16)> {
    let (t, frac) = t.split_once('.').unwrap_or((t, ""));
    let mut p = t.split(':');
    let hour: u8 = p.next()?.parse().ok()?;
    let min: u8 = p.next()?.parse().ok()?;
    let sec: u8 = p.next().map_or(Some(0), |s| s.parse().ok())?;
    if p.next().is_some() || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let ms: u16 = if frac.is_empty() {
        0
    } else {
        let f: String = frac.chars().take(3).collect();
        format!("{f:0<3}").parse().ok()?
    };
    Some((hour, min, sec, ms))
}

/// Resolve a time argument against the device clock.
///
/// * a duration (`10m`, `1h`): that long before now
/// * `now`, `today` (midnight), `yesterday`
/// * `HH:MM[:SS]`: today (the day before when that is still ahead of now)
/// * `MM-DD HH:MM[:SS]` and ISO dates/times; a trailing `Z` or `+hh:mm` converts
///   from that zone to the device's, without one it is device time
pub fn parse_time(input: &str, clock: &DeviceClock) -> Result<Stamp> {
    let s = input.trim();
    if s.is_empty() {
        bail!("empty time");
    }
    let now = clock.now;
    let midnight = Stamp {
        hour: 0,
        min: 0,
        sec: 0,
        ms: 0,
        ..now
    };
    match s.to_ascii_lowercase().as_str() {
        "now" => return Ok(now),
        "today" => return Ok(midnight),
        "yesterday" => return Ok(midnight.shifted_ms(-86_400_000)),
        _ => {}
    }
    if let Some(ms) = parse_duration(s) {
        return Ok(now.shifted_ms(-ms));
    }
    // Zone suffix.
    let (body, zone) = split_zone(s);
    let naive = if let Some((h, m, sec, ms)) = parse_hms_only(body) {
        let t = Stamp {
            hour: h,
            min: m,
            sec,
            ms,
            ..now
        };
        if zone.is_none() && t > now {
            t.shifted_ms(-86_400_000)
        } else {
            t
        }
    } else if let Some(st) = parse_datetime(body) {
        st
    } else if let Some(st) = parse_datetime(&format!("{}-{body}", now.year)) {
        st
    } else {
        bail!("cannot read the time {input:?} (try 10m, 1h, today, 12:30 or 2026-12-16T09:00)");
    };
    Ok(match zone {
        Some(off) => naive.shifted_ms((i64::from(clock.offset_min) - i64::from(off)) * 60_000),
        None => naive,
    })
}

fn parse_hms_only(s: &str) -> Option<(u8, u8, u8, u16)> {
    if s.contains('-') {
        return None;
    }
    parse_hms(s)
}

fn split_zone(s: &str) -> (&str, Option<i32>) {
    if let Some(body) = s.strip_suffix(['Z', 'z']) {
        return (body, Some(0));
    }
    // A `+hh:mm` / `-hhmm` suffix after a time part.
    if let Some(t) = s.find(['T', ' '])
        && let Some(i) = s[t..].rfind(['+', '-'])
        && let Some(off) = parse_offset(&s[t + i..])
    {
        return (&s[..t + i], Some(off));
    }
    (s, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock() -> DeviceClock {
        DeviceClock::parse("2026-12-16 12:30:00 +0100").unwrap()
    }

    #[test]
    fn device_clock_output() {
        let c = clock();
        assert_eq!(c.now.display(), "2026-12-16 12:30:00.000");
        assert_eq!(c.offset_min, 60);
        assert!(DeviceClock::parse("nonsense").is_err());
        assert_eq!(
            DeviceClock::parse("2026-01-02 03:04:05 -0530")
                .unwrap()
                .offset_min,
            -330
        );
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("10m"), Some(600_000));
        assert_eq!(parse_duration("1h30m"), Some(5_400_000));
        assert_eq!(parse_duration("2d"), Some(172_800_000));
        assert_eq!(parse_duration("45"), Some(45_000));
        assert_eq!(parse_duration("30s"), Some(30_000));
        assert_eq!(parse_duration("m"), None);
        assert_eq!(parse_duration("1h30"), None);
        assert_eq!(parse_duration("abc"), None);
        assert_eq!(parse_duration(""), None);
    }

    #[test]
    fn relative_and_named_times() {
        let c = clock();
        assert_eq!(
            parse_time("10m", &c).unwrap().display(),
            "2026-12-16 12:20:00.000"
        );
        assert_eq!(
            parse_time("13h", &c).unwrap().display(),
            "2026-12-15 23:30:00.000"
        );
        assert_eq!(
            parse_time("today", &c).unwrap().display(),
            "2026-12-16 00:00:00.000"
        );
        assert_eq!(parse_time("yesterday", &c).unwrap().day, 15);
        assert_eq!(parse_time("now", &c).unwrap(), c.now);
    }

    #[test]
    fn clock_and_iso_times() {
        let c = clock();
        assert_eq!(
            parse_time("09:15", &c).unwrap().display(),
            "2026-12-16 09:15:00.000"
        );
        // Later than now: yesterday.
        assert_eq!(
            parse_time("23:00", &c).unwrap().display(),
            "2026-12-15 23:00:00.000"
        );
        assert_eq!(
            parse_time("2026-12-10T08:00:05.5", &c).unwrap().display(),
            "2026-12-10 08:00:05.500"
        );
        assert_eq!(parse_time("2026-12-10", &c).unwrap().hour, 0);
        assert_eq!(
            parse_time("12-01 07:00", &c).unwrap().display(),
            "2026-12-01 07:00:00.000"
        );
        // UTC to the device's +01:00.
        assert_eq!(
            parse_time("2026-12-16T09:00:00Z", &c).unwrap().display(),
            "2026-12-16 10:00:00.000"
        );
        assert_eq!(
            parse_time("2026-12-16T09:00:00+02:00", &c)
                .unwrap()
                .display(),
            "2026-12-16 08:00:00.000"
        );
        assert!(parse_time("later", &c).is_err());
        assert!(parse_time("", &c).is_err());
        assert!(parse_time("2026-13-40", &c).is_err());
    }
}
