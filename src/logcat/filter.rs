//! Filtering log entries: levels, apps, tags (globs), text and a time range.

use std::collections::BTreeSet;

use anyhow::{Context, Result};
use regex::{Regex, RegexBuilder};

use super::model::{Entry, Level, Stamp};

/// Case-insensitive glob with `*` and `?`.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// A tag pattern: a glob when it has `*` or `?`, else an exact (case-insensitive) tag.
fn tag_matches(pattern: &str, tag: &str) -> bool {
    glob_match(pattern, tag)
}

/// The text search: a case-insensitive substring, or `/regex/` (`/regex/i`
/// ignores case; a regex is case-sensitive otherwise).
#[derive(Debug, Clone)]
pub enum TextQuery {
    Substring(String),
    Regex(Regex),
}

impl TextQuery {
    pub fn parse(s: &str) -> Result<TextQuery> {
        if s.len() >= 2
            && s.starts_with('/')
            && let Some(end) = s.rfind('/')
            && end > 0
        {
            let flags = &s[end + 1..];
            if flags.chars().all(|c| c == 'i') {
                let re = RegexBuilder::new(&s[1..end])
                    .case_insensitive(flags.contains('i'))
                    .size_limit(1 << 20)
                    .build()
                    .with_context(|| format!("bad regular expression {s}"))?;
                return Ok(TextQuery::Regex(re));
            }
        }
        Ok(TextQuery::Substring(s.to_lowercase()))
    }

    pub fn is_match(&self, text: &str) -> bool {
        match self {
            TextQuery::Substring(s) => text.to_lowercase().contains(s.as_str()),
            TextQuery::Regex(re) => re.is_match(text),
        }
    }

    /// Byte ranges of the matches in `text`, for highlighting.
    pub fn ranges(&self, text: &str) -> Vec<(usize, usize)> {
        match self {
            TextQuery::Substring(s) if !s.is_empty() => {
                // Lowercasing can change byte lengths; only trust it when it does not.
                let lower = text.to_lowercase();
                if lower.len() != text.len() {
                    return Vec::new();
                }
                lower
                    .match_indices(s.as_str())
                    .map(|(i, m)| (i, i + m.len()))
                    .collect()
            }
            TextQuery::Substring(_) => Vec::new(),
            TextQuery::Regex(re) => re
                .find_iter(text)
                .filter(|m| !m.is_empty())
                .map(|m| (m.start(), m.end()))
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub min_level: Option<Level>,
    /// An explicit set of levels (on top of `min_level`).
    pub levels: Option<BTreeSet<Level>>,
    /// Packages; an entry matches when its app is one of them.
    pub packages: Vec<String>,
    pub tags: Vec<String>,
    pub exclude_tags: Vec<String>,
    pub query: Option<TextQuery>,
    pub since: Option<Stamp>,
    pub until: Option<Stamp>,
    pub crashes_only: bool,
}

impl Filter {
    pub fn matches(&self, e: &Entry) -> bool {
        if let Some(min) = self.min_level
            && e.level < min
        {
            return false;
        }
        if let Some(set) = &self.levels
            && !set.contains(&e.level)
        {
            return false;
        }
        if self.crashes_only && !e.crash {
            return false;
        }
        if !self.packages.is_empty()
            && !e
                .pkg
                .as_deref()
                .is_some_and(|p| self.packages.iter().any(|w| w == p))
        {
            return false;
        }
        if !self.tags.is_empty() && !self.tags.iter().any(|t| tag_matches(t, &e.tag)) {
            return false;
        }
        if self.exclude_tags.iter().any(|t| tag_matches(t, &e.tag)) {
            return false;
        }
        // Lines without a timestamp (stray output) are not part of a time range.
        if (self.since.is_some() || self.until.is_some()) && e.ts.year == 0 {
            return false;
        }
        if let Some(since) = self.since
            && e.ts < since
        {
            return false;
        }
        if let Some(until) = self.until
            && e.ts > until
        {
            return false;
        }
        if let Some(q) = &self.query
            && !(q.is_match(&e.msg) || q.is_match(&e.tag))
        {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(level: Level, tag: &str, msg: &str, pkg: Option<&str>) -> Entry {
        Entry {
            seq: 1,
            ts: Stamp {
                year: 2026,
                month: 12,
                day: 16,
                hour: 12,
                min: 0,
                sec: 0,
                ms: 0,
            },
            pid: 1,
            tid: 1,
            uid: None,
            level,
            tag: tag.into(),
            msg: msg.into(),
            pkg: pkg.map(Into::into),
            crash: Entry::is_crash(level, tag, msg),
        }
    }

    #[test]
    fn globs() {
        assert!(glob_match("Activity*", "ActivityManager"));
        assert!(glob_match("*manager", "ActivityManager"));
        assert!(glob_match("A?tivity*", "ActivityTaskManager"));
        assert!(glob_match("*", ""));
        assert!(glob_match("a*b*c", "aXXbYYc"));
        assert!(!glob_match("a*b*c", "aXXbYY"));
        assert!(!glob_match("Foo", "FooBar"));
        assert!(glob_match("foo", "FOO"));
    }

    #[test]
    fn levels_min_and_set() {
        let w = entry(Level::W, "T", "x", None);
        let d = entry(Level::D, "T", "x", None);
        let f = Filter {
            min_level: Some(Level::W),
            ..Filter::default()
        };
        assert!(f.matches(&w) && !f.matches(&d));
        let f = Filter {
            levels: Some([Level::D, Level::E].into()),
            ..Filter::default()
        };
        assert!(f.matches(&d) && !f.matches(&w));
        assert!(Filter::default().matches(&d));
    }

    #[test]
    fn packages_and_restarts() {
        let f = Filter {
            packages: vec!["com.x".into()],
            ..Filter::default()
        };
        assert!(f.matches(&entry(Level::I, "T", "m", Some("com.x"))));
        assert!(!f.matches(&entry(Level::I, "T", "m", Some("com.y"))));
        assert!(!f.matches(&entry(Level::I, "T", "m", None)));
        // Restarts are the resolver's job (pid -> package, see `procs`): the same
        // package under another pid still matches.
        let mut e = entry(Level::I, "T", "m", Some("com.x"));
        e.pid = 4242;
        assert!(f.matches(&e));
    }

    #[test]
    fn tags_include_and_exclude_globs() {
        let f = Filter {
            tags: vec!["Activity*".into(), "Wifi".into()],
            exclude_tags: vec!["*Noisy".into()],
            ..Filter::default()
        };
        assert!(f.matches(&entry(Level::I, "ActivityManager", "m", None)));
        assert!(f.matches(&entry(Level::I, "wifi", "m", None)));
        assert!(!f.matches(&entry(Level::I, "Other", "m", None)));
        assert!(!f.matches(&entry(Level::I, "ActivityNoisy", "m", None)));
        let only_exclude = Filter {
            exclude_tags: vec!["chatty".into()],
            ..Filter::default()
        };
        assert!(only_exclude.matches(&entry(Level::I, "x", "m", None)));
        assert!(!only_exclude.matches(&entry(Level::I, "chatty", "m", None)));
    }

    #[test]
    fn text_substring_and_regex() {
        let e = entry(Level::I, "Net", "Connection RESET by peer", None);
        let sub = |q: &str| Filter {
            query: Some(TextQuery::parse(q).unwrap()),
            ..Filter::default()
        };
        assert!(sub("reset").matches(&e));
        assert!(sub("net").matches(&e), "also the tag");
        assert!(!sub("timeout").matches(&e));
        assert!(sub(r"/reset by \w+/i").matches(&e));
        assert!(
            !sub(r"/reset by \w+/").matches(&e),
            "case-sensitive without i"
        );
        assert!(sub(r"/RESET/").matches(&e));
        // Not a regex: a path-like string.
        assert!(matches!(
            TextQuery::parse("/data/app").unwrap(),
            TextQuery::Substring(_)
        ));
        assert!(TextQuery::parse("/(unclosed/").is_err());
    }

    #[test]
    fn highlight_ranges() {
        let q = TextQuery::parse("ab").unwrap();
        assert_eq!(q.ranges("xAbyab"), [(1, 3), (4, 6)]);
        let q = TextQuery::parse(r"/\d+/").unwrap();
        assert_eq!(q.ranges("a12b345"), [(1, 3), (4, 7)]);
        assert!(TextQuery::parse("").unwrap().ranges("abc").is_empty());
    }

    #[test]
    fn time_range() {
        let at = |h: u8| Stamp {
            year: 2026,
            month: 12,
            day: 16,
            hour: h,
            min: 0,
            sec: 0,
            ms: 0,
        };
        let mut e = entry(Level::I, "T", "m", None);
        e.ts = at(12);
        let f = Filter {
            since: Some(at(11)),
            until: Some(at(13)),
            ..Filter::default()
        };
        assert!(f.matches(&e));
        e.ts = at(10);
        assert!(!f.matches(&e));
        e.ts = at(14);
        assert!(!f.matches(&e));
        e.ts = Stamp::default();
        assert!(!f.matches(&e), "unstamped lines are outside any range");
    }

    #[test]
    fn crashes_only() {
        let f = Filter {
            crashes_only: true,
            ..Filter::default()
        };
        assert!(f.matches(&entry(
            Level::E,
            "AndroidRuntime",
            "FATAL EXCEPTION: main",
            None
        )));
        assert!(f.matches(&entry(Level::I, "ActivityManager", "ANR in com.x", None)));
        assert!(!f.matches(&entry(Level::E, "Other", "boom", None)));
    }
}
