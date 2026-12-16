//! Parsing `logcat -v threadtime,year,uid` (also without `year` and `uid`).
//!
//! `threadtime` repeats the full header on every line of a multi-line message, so
//! [`Parser`] joins consecutive lines that share timestamp, ids, level and tag.

use super::model::{Entry, Level, Stamp};

/// What one raw line is.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    Header(Box<Header>),
    /// `--------- beginning of main`
    Separator,
    /// Anything else (a continuation or garbage).
    Raw,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Header {
    pub ts: Stamp,
    pub pid: u32,
    pub tid: u32,
    pub uid: Option<u32>,
    pub level: Level,
    pub tag: String,
    pub msg: String,
}

/// An Android user id from `u0_a123` (user 0, app 123), `root`, `system`, ... or a number.
pub fn parse_uid(s: &str) -> Option<u32> {
    let s = s.trim_end_matches(':');
    if let Ok(n) = s.parse() {
        return Some(n);
    }
    match s {
        "root" => return Some(0),
        "system" => return Some(1000),
        "radio" => return Some(1001),
        "bluetooth" => return Some(1002),
        "shell" => return Some(2000),
        _ => {}
    }
    let rest = s.strip_prefix('u')?;
    let (user, app) = rest.split_once('_')?;
    let user: u32 = user.parse().ok()?;
    let app = app
        .strip_prefix('a')
        .map(|n| (10_000, n))
        .or_else(|| app.strip_prefix('i').map(|n| (90_000, n)))?;
    Some(user * 100_000 + app.0 + app.1.parse::<u32>().ok()?)
}

fn num(b: &[u8]) -> Option<u32> {
    if b.is_empty() || !b.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(b).ok()?.parse().ok()
}

/// `[YYYY-]MM-DD HH:MM:SS.mmm` at the start of `line`; the rest after it.
/// Without a year the stamp has year 0.
fn parse_stamp(line: &str) -> Option<(Stamp, &str)> {
    let b = line.as_bytes();
    let (year, at) = if b.len() > 5 && b[4] == b'-' {
        (num(&b[..4])? as i32, 5)
    } else {
        (0, 0)
    };
    let b2 = line.as_bytes().get(at..at + 18)?;
    if b2[2] != b'-' || b2[5] != b' ' || b2[8] != b':' || b2[11] != b':' || b2[14] != b'.' {
        return None;
    }
    let stamp = Stamp {
        year,
        month: num(&b2[0..2])? as u8,
        day: num(&b2[3..5])? as u8,
        hour: num(&b2[6..8])? as u8,
        min: num(&b2[9..11])? as u8,
        sec: num(&b2[12..14])? as u8,
        ms: num(&b2[15..18])? as u16,
    };
    Some((stamp, &line[at + 18..]))
}

fn is_level(tok: &str) -> Option<Level> {
    let mut c = tok.chars();
    let first = c.next()?;
    if c.next().is_some() {
        return None;
    }
    Level::from_char(first)
}

/// Classify and parse one line (without its line break).
pub fn parse_line(line: &str) -> Line {
    if line.starts_with("--------- ") {
        return Line::Separator;
    }
    let Some((ts, rest)) = parse_stamp(line) else {
        return Line::Raw;
    };
    let mut toks: Vec<(&str, usize)> = Vec::new();
    let mut pos = 0;
    // Up to four header tokens: [uid] pid tid level.
    while toks.len() < 4 {
        let trimmed = rest[pos..].trim_start_matches(' ');
        if trimmed.is_empty() {
            break;
        }
        let start = rest.len() - trimmed.len();
        let end = trimmed.find(' ').map_or(rest.len(), |i| start + i);
        toks.push((&rest[start..end], end));
        pos = end;
    }
    let (uid, pid, tid, level, end) = match toks.as_slice() {
        [p, t, l, ..]
            if num(p.0.as_bytes()).is_some()
                && num(t.0.as_bytes()).is_some()
                && is_level(l.0).is_some() =>
        {
            (None, p, t, l, l.1)
        }
        [u, p, t, l] if is_level(l.0).is_some() => (parse_uid(u.0), p, t, l, l.1),
        _ => return Line::Raw,
    };
    let (Some(pid), Some(tid), Some(level)) = (
        num(pid.0.as_bytes()),
        num(tid.0.as_bytes()),
        is_level(level.0),
    ) else {
        return Line::Raw;
    };
    // After the level: `Tag     : message` (the tag is padded to 8 columns).
    let body = rest[end..].strip_prefix(' ').unwrap_or(&rest[end..]);
    let (tag, msg) = match body.find(": ") {
        Some(i) => (body[..i].trim_end(), &body[i + 2..]),
        None => (body.trim_end_matches(':').trim_end(), ""),
    };
    Line::Header(Box::new(Header {
        ts,
        pid,
        tid,
        uid,
        level,
        tag: tag.to_owned(),
        msg: msg.to_owned(),
    }))
}

/// Joins lines into entries. Feed lines with [`Parser::push`]; call
/// [`Parser::flush`] on a pause and at the end.
pub struct Parser {
    /// Year for lines without one (the device's current year).
    year: i32,
    pending: Option<Entry>,
    seq: u64,
}

impl Parser {
    pub fn new(year: i32) -> Self {
        Self {
            year,
            pending: None,
            seq: 0,
        }
    }

    fn start(&mut self, h: Header) -> Entry {
        self.seq += 1;
        let mut ts = h.ts;
        if ts.year == 0 {
            ts.year = self.year;
        }
        Entry {
            seq: self.seq,
            ts,
            pid: h.pid,
            tid: h.tid,
            uid: h.uid,
            level: h.level,
            crash: Entry::is_crash(h.level, &h.tag, &h.msg),
            tag: h.tag,
            msg: h.msg,
            pkg: None,
        }
    }

    /// Takes one line; returns the entry it completed, if any.
    pub fn push(&mut self, line: &str) -> Option<Entry> {
        let line = line.trim_end_matches(['\r', '\n']);
        match parse_line(line) {
            Line::Separator => self.flush(),
            Line::Raw => match self.pending.as_mut() {
                Some(p) => {
                    p.msg.push('\n');
                    p.msg.push_str(line);
                    None
                }
                None if line.trim().is_empty() => None,
                // A line with no header and nothing to continue: keep it visible.
                None => {
                    self.seq += 1;
                    Some(Entry {
                        seq: self.seq,
                        ts: Stamp::default(),
                        pid: 0,
                        tid: 0,
                        uid: None,
                        level: Level::V,
                        tag: String::new(),
                        msg: line.to_owned(),
                        pkg: None,
                        crash: false,
                    })
                }
            },
            Line::Header(h) => {
                let same = self.pending.as_ref().is_some_and(|p| {
                    p.pid == h.pid
                        && p.tid == h.tid
                        && p.level == h.level
                        && p.tag == h.tag
                        && (p.ts.month, p.ts.day, p.ts.hour, p.ts.min, p.ts.sec, p.ts.ms)
                            == (h.ts.month, h.ts.day, h.ts.hour, h.ts.min, h.ts.sec, h.ts.ms)
                });
                if same && let Some(p) = self.pending.as_mut() {
                    p.msg.push('\n');
                    p.msg.push_str(&h.msg);
                    p.crash |= Entry::is_crash(h.level, &h.tag, &h.msg);
                    return None;
                }
                let next = self.start(*h);
                self.pending.replace(next)
            }
        }
    }

    pub fn flush(&mut self) -> Option<Entry> {
        self.pending.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(line: &str) -> Header {
        match parse_line(line) {
            Line::Header(h) => *h,
            other => panic!("{other:?} for {line}"),
        }
    }

    #[test]
    fn plain_threadtime() {
        let h = header("12-16 12:34:56.789  1234  5678 I ActivityManager: Start proc com.x");
        assert_eq!((h.pid, h.tid, h.level), (1234, 5678, Level::I));
        assert_eq!(h.tag, "ActivityManager");
        assert_eq!(h.msg, "Start proc com.x");
        assert_eq!(h.uid, None);
        assert_eq!(h.ts.year, 0);
        assert_eq!((h.ts.month, h.ts.day, h.ts.ms), (12, 16, 789));
    }

    #[test]
    fn year_and_uid_variants() {
        let h = header("2026-12-16 12:34:56.789  1234  5678 W Foo     : bar: baz");
        assert_eq!(h.ts.year, 2026);
        assert_eq!((h.tag.as_str(), h.msg.as_str()), ("Foo", "bar: baz"));
        let h = header("2026-12-16 12:34:56.789 u0_a123  4321  4321 E AndroidRuntime: boom");
        assert_eq!((h.uid, h.pid, h.level), (Some(10_123), 4321, Level::E));
        let h = header("12-16 12:34:56.789 10234: 4321 4322 D Tag: hi");
        assert_eq!((h.uid, h.tid), (Some(10_234), 4322));
        let h = header("12-16 12:34:56.789 root:     1     1 I init: x");
        assert_eq!(h.uid, Some(0));
        let h = header("12-16 12:34:56.789 system:  1000  1001 A Tag: x");
        assert_eq!((h.uid, h.level), (Some(1000), Level::A));
    }

    #[test]
    fn uids_by_name() {
        assert_eq!(parse_uid("u10_a5"), Some(1_010_005));
        assert_eq!(parse_uid("u0_i3:"), Some(90_003));
        assert_eq!(parse_uid("shell"), Some(2000));
        assert_eq!(parse_uid("nobody-we-know"), None);
    }

    #[test]
    fn empty_message_and_odd_tags() {
        let h = header("12-16 12:34:56.789  1  2 I Tag: ");
        assert_eq!((h.tag.as_str(), h.msg.as_str()), ("Tag", ""));
        let h = header("12-16 12:34:56.789  1  2 I Foo:Bar  : x");
        assert_eq!(h.tag, "Foo:Bar");
        let h = header("12-16 12:34:56.789  1  2 I NoColon");
        assert_eq!((h.tag.as_str(), h.msg.as_str()), ("NoColon", ""));
    }

    #[test]
    fn malformed_lines_are_raw() {
        for l in [
            "",
            "garbage",
            "12-16 12:34 nope",
            "12-16 12:34:56.789  abc  2 I Tag: x",
            "12-16 12:34:56.789  1  2 Q Tag: x",
            "12-16 12:34:56.789",
            "2026-1-16 12:34:56.789 1 2 I T: x",
        ] {
            assert_eq!(parse_line(l), Line::Raw, "{l:?}");
        }
        assert_eq!(parse_line("--------- beginning of main"), Line::Separator);
    }

    #[test]
    fn multi_line_messages_are_joined() {
        let mut p = Parser::new(2026);
        let lines = [
            "--------- beginning of crash",
            "12-16 12:00:00.100  10  20 E AndroidRuntime: FATAL EXCEPTION: main",
            "12-16 12:00:00.100  10  20 E AndroidRuntime: Process: com.x, PID: 10",
            "12-16 12:00:00.100  10  20 E AndroidRuntime: java.lang.Boom",
            "12-16 12:00:00.100  10  20 E AndroidRuntime: \tat com.x.Main.run(Main.java:1)",
            "12-16 12:00:00.200  10  20 E AndroidRuntime: other",
            "stray continuation",
            "12-16 12:00:01.000  11  21 I Foo: a",
        ];
        let mut out = Vec::new();
        for l in lines {
            out.extend(p.push(l));
        }
        out.extend(p.flush());
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].msg.lines().count(), 4);
        assert!(out[0].crash);
        assert_eq!(out[0].ts.year, 2026);
        assert_eq!(out[1].msg, "other\nstray continuation");
        assert!(!out[2].crash);
        assert_eq!(out.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3]);
    }

    #[test]
    fn crlf_and_orphan_raw_lines() {
        let mut p = Parser::new(2026);
        assert!(p.push("12-16 12:00:00.100  1  2 I A: x\r").is_none());
        let first = p.push("12-16 12:00:00.101  1  2 I A: y\r").unwrap();
        assert_eq!(first.msg, "x");
        let mut q = Parser::new(2026);
        let raw = q.push("logcat: Unexpected EOF").unwrap();
        assert_eq!(raw.msg, "logcat: Unexpected EOF");
        assert!(q.push("   ").is_none());
    }
}
