//! What a client asks for (query parameters of the API, flags of the CLI) and
//! the logcat command and filter it compiles to.

use std::collections::BTreeSet;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use super::filter::{Filter, TextQuery};
use super::model::Level;
use super::timespec::{DeviceClock, parse_time};

pub const BUFFERS: [&str; 7] = [
    "main", "system", "crash", "events", "radio", "kernel", "all",
];
pub const DEFAULT_BUFFERS: &str = "main,system,crash";
/// Lines of history a following stream starts with.
pub const DEFAULT_TAIL: u32 = 300;

/// A logcat request. Lists are comma-separated (query strings cannot repeat keys).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Query {
    /// Packages.
    pub app: Option<String>,
    /// Minimum level.
    pub level: Option<String>,
    /// Exact set of levels, e.g. `W,E`.
    pub levels: Option<String>,
    pub tag: Option<String>,
    pub exclude_tag: Option<String>,
    /// Text, or `/regex/`.
    pub q: Option<String>,
    pub since: Option<String>,
    pub until: Option<String>,
    pub buffer: Option<String>,
    /// `1`: print what is there and stop.
    pub dump: Option<String>,
    pub max: Option<usize>,
    /// `1`: only crashes and ANRs.
    pub crashes: Option<String>,
    /// History lines a following stream starts with.
    pub tail: Option<u32>,
}

fn flag(v: &Option<String>) -> bool {
    matches!(v.as_deref(), Some("1" | "true" | "yes" | "on"))
}

fn list(v: &Option<String>) -> Vec<String> {
    v.as_deref()
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A [`Query`] made concrete: the filter and the logcat invocation.
#[derive(Debug, Clone)]
pub struct Plan {
    pub filter: Filter,
    pub buffers: Vec<String>,
    pub dump: bool,
    pub max: Option<usize>,
    pub tail: u32,
}

impl Query {
    pub fn is_dump(&self) -> bool {
        flag(&self.dump)
    }

    pub fn compile(&self, clock: &DeviceClock) -> Result<Plan> {
        let mut filter = Filter::default();
        if let Some(l) = self.level.as_deref().filter(|l| !l.is_empty()) {
            filter.min_level = Some(
                Level::parse(l)
                    .ok_or_else(|| anyhow::anyhow!("unknown level {l:?} (V, D, I, W, E, F)"))?,
            );
        }
        let levels = list(&self.levels);
        if !levels.is_empty() {
            let mut set = BTreeSet::new();
            for l in &levels {
                set.insert(Level::parse(l).ok_or_else(|| anyhow::anyhow!("unknown level {l:?}"))?);
            }
            filter.levels = Some(set);
        }
        filter.packages = list(&self.app);
        filter.tags = list(&self.tag);
        filter.exclude_tags = list(&self.exclude_tag);
        if let Some(q) = self.q.as_deref().filter(|q| !q.is_empty()) {
            filter.query = Some(TextQuery::parse(q)?);
        }
        if let Some(s) = self.since.as_deref().filter(|s| !s.trim().is_empty()) {
            filter.since = Some(parse_time(s, clock)?);
        }
        if let Some(s) = self.until.as_deref().filter(|s| !s.trim().is_empty()) {
            filter.until = Some(parse_time(s, clock)?);
        }
        if let (Some(a), Some(b)) = (filter.since, filter.until)
            && a > b
        {
            bail!("since is after until");
        }
        filter.crashes_only = flag(&self.crashes);
        let mut buffers = list(&self.buffer);
        if buffers.is_empty() {
            buffers = DEFAULT_BUFFERS.split(',').map(str::to_owned).collect();
        }
        for b in &buffers {
            if !BUFFERS.contains(&b.as_str()) {
                bail!("unknown buffer {b:?} (one of {})", BUFFERS.join(", "));
            }
        }
        Ok(Plan {
            filter,
            buffers,
            dump: self.is_dump(),
            max: self.max.filter(|m| *m > 0),
            tail: self.tail.unwrap_or(DEFAULT_TAIL),
        })
    }
}

impl Plan {
    /// The `logcat` command line to run on the device.
    pub fn command(&self) -> String {
        let mut cmd = format!(
            "logcat -v threadtime,year,uid -b {}",
            self.buffers.join(",")
        );
        // Everything interpolated here is a validated buffer name, a number or
        // a formatted timestamp.
        match (self.filter.since, self.dump) {
            (Some(since), dump) => {
                if dump {
                    cmd.push_str(" -d");
                }
                cmd.push_str(&format!(" -T '{}'", since.logcat_arg()));
            }
            (None, true) => match self.max {
                Some(n) => cmd.push_str(&format!(" -t {n}")),
                None => cmd.push_str(" -d"),
            },
            (None, false) => cmd.push_str(&format!(" -T {}", self.tail)),
        }
        cmd
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock() -> DeviceClock {
        DeviceClock::parse("2026-12-16 12:30:00 +0000").unwrap()
    }

    #[test]
    fn compiles_every_field() {
        let q = Query {
            app: Some("com.a, com.b".into()),
            level: Some("warn".into()),
            levels: Some("E,F".into()),
            tag: Some("Foo*".into()),
            exclude_tag: Some("chatty".into()),
            q: Some("/boom/i".into()),
            since: Some("10m".into()),
            until: Some("now".into()),
            crashes: Some("1".into()),
            ..Query::default()
        };
        let p = q.compile(&clock()).unwrap();
        assert_eq!(p.filter.packages, ["com.a", "com.b"]);
        assert_eq!(p.filter.min_level, Some(Level::W));
        assert_eq!(p.filter.levels.as_ref().unwrap().len(), 2);
        assert!(p.filter.crashes_only);
        assert_eq!(p.filter.since.unwrap().display(), "2026-12-16 12:20:00.000");
        assert_eq!(p.buffers, ["main", "system", "crash"]);
    }

    #[test]
    fn rejects_bad_input() {
        let c = clock();
        for q in [
            Query {
                level: Some("loud".into()),
                ..Query::default()
            },
            Query {
                buffer: Some("main;reboot".into()),
                ..Query::default()
            },
            Query {
                q: Some("/(/".into()),
                ..Query::default()
            },
            Query {
                since: Some("tomorrowish".into()),
                ..Query::default()
            },
            Query {
                since: Some("now".into()),
                until: Some("1h".into()),
                ..Query::default()
            },
        ] {
            assert!(q.compile(&c).is_err(), "{q:?}");
        }
    }

    #[test]
    fn command_lines() {
        let c = clock();
        let cmd = |q: Query| q.compile(&c).unwrap().command();
        assert_eq!(
            cmd(Query::default()),
            "logcat -v threadtime,year,uid -b main,system,crash -T 300"
        );
        assert_eq!(
            cmd(Query {
                dump: Some("1".into()),
                ..Query::default()
            }),
            "logcat -v threadtime,year,uid -b main,system,crash -d"
        );
        assert_eq!(
            cmd(Query {
                dump: Some("1".into()),
                max: Some(50),
                buffer: Some("events".into()),
                ..Query::default()
            }),
            "logcat -v threadtime,year,uid -b events -t 50"
        );
        assert_eq!(
            cmd(Query {
                since: Some("30m".into()),
                ..Query::default()
            }),
            "logcat -v threadtime,year,uid -b main,system,crash -T '12-16 12:00:00.000'"
        );
        assert!(
            cmd(Query {
                since: Some("1h".into()),
                dump: Some("true".into()),
                ..Query::default()
            })
            .contains(" -d -T '12-16 11:30:00.000'")
        );
    }
}
