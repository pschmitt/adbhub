//! Which app a log line belongs to: pid -> process name (from `ps`), uid ->
//! package (from `pm list packages -U`), and the foreground app.

use std::collections::HashMap;

use anyhow::Result;

use crate::adb::AdbClient;

/// `PID NAME` rows of `ps -A -o PID,NAME` (or the older full `ps` listing).
pub fn parse_ps(out: &str) -> HashMap<u32, String> {
    let mut map = HashMap::new();
    for line in out.lines() {
        let toks: Vec<&str> = line.split_whitespace().collect();
        let Some(&name) = toks.last() else { continue };
        if toks.len() < 2 {
            continue;
        }
        // Old `ps`: USER PID PPID ... NAME; new: PID NAME.
        let pid = toks[0]
            .parse::<u32>()
            .ok()
            .or_else(|| toks.get(1).and_then(|t| t.parse().ok()));
        if let Some(pid) = pid {
            map.insert(pid, name.to_owned());
        }
    }
    map
}

/// `package:com.x uid:10123` rows of `pm list packages -U`.
pub fn parse_packages_uid(out: &str) -> HashMap<u32, String> {
    let mut map = HashMap::new();
    for line in out.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("package:") else {
            continue;
        };
        let Some((pkg, uid)) = rest.split_once(" uid:") else {
            continue;
        };
        let uid = uid.split([',', ' ']).next().unwrap_or("");
        if let Ok(uid) = uid.parse::<u32>() {
            // Several packages may share a uid: keep the first.
            map.entry(uid).or_insert_with(|| pkg.to_owned());
        }
    }
    map
}

/// The package of the resumed activity in `dumpsys` output.
pub fn parse_foreground(out: &str) -> Option<String> {
    for line in out.lines() {
        for tok in line.split_whitespace() {
            if tok.contains('=') || tok.starts_with('{') {
                continue;
            }
            if let Some((pkg, _)) = tok.split_once('/')
                && !pkg.is_empty()
                && pkg.contains('.')
                && pkg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
            {
                return Some(pkg.to_owned());
            }
        }
    }
    None
}

/// The process name without a `:service` suffix: the package it belongs to.
pub fn package_of_process(name: &str) -> &str {
    name.split(':').next().unwrap_or(name)
}

#[derive(Debug, Default, Clone)]
pub struct Procs {
    pids: HashMap<u32, String>,
    uids: HashMap<u32, String>,
}

impl Procs {
    pub fn set_pids(&mut self, pids: HashMap<u32, String>) {
        self.pids = pids;
    }

    pub fn set_uids(&mut self, uids: HashMap<u32, String>) {
        self.uids = uids;
    }

    pub fn knows_pid(&self, pid: u32) -> bool {
        self.pids.contains_key(&pid)
    }

    /// The package of a log line: its process by pid; when that is unknown, the
    /// package of an app uid (>= 10000; system uids are shared by many apps).
    pub fn resolve(&self, pid: u32, uid: Option<u32>) -> Option<String> {
        if let Some(name) = self.pids.get(&pid) {
            return Some(package_of_process(name).to_owned());
        }
        uid.filter(|u| *u >= 10_000)
            .and_then(|u| self.uids.get(&u).cloned())
    }
}

pub async fn fetch_pids(adb: &AdbClient, serial: &str) -> Result<HashMap<u32, String>> {
    let out = adb
        .shell(serial, "ps -A -o PID,NAME 2>/dev/null || ps")
        .await?;
    Ok(parse_ps(&out))
}

pub async fn fetch_uids(adb: &AdbClient, serial: &str) -> Result<HashMap<u32, String>> {
    let out = adb
        .shell(
            serial,
            "cmd package list packages -U 2>/dev/null || pm list packages -U",
        )
        .await?;
    Ok(parse_packages_uid(&out))
}

/// All installed package names (`pm list packages`), sorted.
pub async fn fetch_packages(adb: &AdbClient, serial: &str) -> Result<Vec<String>> {
    let out = adb.shell(serial, "pm list packages").await?;
    let mut v: Vec<String> = out
        .lines()
        .filter_map(|l| l.trim().strip_prefix("package:"))
        .map(str::to_owned)
        .collect();
    v.sort();
    Ok(v)
}

/// The app on screen, from the resumed activity.
pub async fn foreground(adb: &AdbClient, serial: &str) -> Result<Option<String>> {
    let out = adb
        .shell(
            serial,
            "dumpsys activity activities 2>/dev/null | grep -m1 -E 'ResumedActivity'",
        )
        .await?;
    if let Some(p) = parse_foreground(&out) {
        return Ok(Some(p));
    }
    let out = adb
        .shell(
            serial,
            "dumpsys window 2>/dev/null | grep -m1 mCurrentFocus",
        )
        .await?;
    Ok(parse_foreground(&out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ps_new_and_old_formats() {
        let new = "  PID NAME\n    1 init\n 1234 com.x:service\n 99 [kthreadd]\n";
        let m = parse_ps(new);
        assert_eq!(m[&1234], "com.x:service");
        assert_eq!(m.len(), 3);
        let old = "USER PID PPID VSIZE RSS WCHAN PC S NAME\nu0_a12 555 1 1 1 0 0 S com.old.app\n";
        assert_eq!(parse_ps(old)[&555], "com.old.app");
    }

    #[test]
    fn package_uids() {
        let m = parse_packages_uid(
            "package:com.a uid:10001\npackage:com.b uid:10002,10003\npackage:com.shared uid:1000\npackage:com.shared2 uid:1000\nnoise\n",
        );
        assert_eq!(m[&10001], "com.a");
        assert_eq!(m[&10002], "com.b");
        assert_eq!(m[&1000], "com.shared");
    }

    #[test]
    fn package_resolution_follows_restarts() {
        let mut p = Procs::default();
        p.set_uids(parse_packages_uid(
            "package:com.x uid:10123\npackage:android uid:1000\n",
        ));
        p.set_pids(parse_ps("PID NAME\n100 com.x\n200 com.x:push\n"));
        assert_eq!(p.resolve(100, Some(10_123)).as_deref(), Some("com.x"));
        assert_eq!(p.resolve(200, None).as_deref(), Some("com.x"));
        // The app restarted under a new pid before ps was refreshed: uid fallback.
        assert_eq!(p.resolve(300, Some(10_123)).as_deref(), Some("com.x"));
        // System uids are not guessed.
        assert_eq!(p.resolve(301, Some(1000)), None);
        assert!(!p.knows_pid(300));
        p.set_pids(parse_ps("PID NAME\n300 com.x\n"));
        assert!(p.knows_pid(300));
        assert_eq!(p.resolve(100, None), None);
    }

    #[test]
    fn foreground_from_dumpsys() {
        assert_eq!(
            parse_foreground(
                "  mResumedActivity: ActivityRecord{1a2b3c u0 com.android.settings/.Settings t12}"
            )
            .as_deref(),
            Some("com.android.settings")
        );
        assert_eq!(
            parse_foreground("  mCurrentFocus=Window{abc u0 org.x.app/org.x.app.Main}").as_deref(),
            Some("org.x.app")
        );
        assert_eq!(parse_foreground("mCurrentFocus=null"), None);
        assert_eq!(parse_foreground(""), None);
    }
}
