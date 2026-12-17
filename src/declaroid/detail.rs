//! What declaroid's config and lock file say about one package, plus what the
//! hub knows of its APK in the bundle: the data behind the detail dialog of
//! the Declaroid panel and `adbhub declaroid show`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::icons::{BundleDetail, IconHints};

/// `GET /api/devices/{id}/declaroid/app/{pkg}`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppDetail {
    /// False when the installed declaroid has no `show` command.
    pub supported: bool,
    pub ok: bool,
    /// No config targets this device: nothing is managed, the dialog shows the
    /// device side only.
    #[serde(default)]
    pub no_config: bool,
    /// The `app_detail` event of `declaroid show --json`, without its `event`
    /// key: `configured`, `config`, `lock`, `lock_file`, `keep`, `origin`.
    #[serde(default)]
    pub detail: Option<Map<String, Value>>,
    /// The APK in declaroid's Nix bundle, when the package is in it.
    #[serde(default)]
    pub bundle: Option<BundleDetail>,
    #[serde(default)]
    pub logs: Vec<String>,
}

impl AppDetail {
    /// Feeds one stdout line of the run.
    pub fn absorb(&mut self, line: &str) {
        let Ok(Value::Object(mut obj)) = serde_json::from_str::<Value>(line.trim()) else {
            self.logs.push(line.to_owned());
            return;
        };
        match obj.get("event").and_then(Value::as_str) {
            Some("app_detail") => {
                obj.remove("event");
                self.detail = Some(obj);
            }
            Some("error") => {
                if obj.get("code").and_then(Value::as_str) == Some("no_config_for_device") {
                    self.no_config = true;
                }
                if let Some(m) = obj.get("message").and_then(Value::as_str) {
                    self.logs.push(format!("error: {m}"));
                }
            }
            Some("log") => {
                let level = obj.get("level").and_then(Value::as_str).unwrap_or("");
                let msg = obj.get("message").and_then(Value::as_str).unwrap_or("");
                self.logs.push(format!("{level}: {msg}"));
            }
            _ => {}
        }
    }
}

impl AppDetail {
    /// Where the app's icon may be found besides the bundle and the default
    /// stores: its own F-Droid repo and its GitHub repo.
    pub fn icon_hints(&self) -> IconHints {
        let mut hints = IconHints::default();
        let Some(d) = &self.detail else {
            return hints;
        };
        let cfg = d.get("config").and_then(Value::as_object);
        let lock = d.get("lock").and_then(Value::as_object);
        let lock_url = lock.and_then(|l| text(l, "url"));
        hints.github_repo = cfg
            .and_then(|c| text(c, "repo"))
            .map(str::to_owned)
            .or_else(|| {
                let rest = lock_url?.strip_prefix("https://github.com/")?;
                let mut it = rest.split('/');
                Some(format!("{}/{}", it.next()?, it.next()?))
            });
        let custom = cfg
            .and_then(|c| c.get("fdroid_repo"))
            .and_then(|r| match r {
                Value::String(s) => Some(s.as_str()),
                Value::Object(o) => o.get("url").and_then(Value::as_str),
                _ => None,
            });
        let store = cfg
            .and_then(|c| text(c, "store"))
            .or_else(|| lock.and_then(|l| text(l, "store")));
        let derived = lock_url
            .filter(|_| matches!(store, Some("fdroid" | "izzyondroid")))
            .and_then(|u| u.rsplit_once('/').map(|(base, _)| base));
        hints.repo_url = custom
            .or(derived)
            .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
            .map(|u| u.trim_end_matches('/').to_owned());
        hints
    }
}

fn text<'a>(m: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    m.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// The human text of `adbhub declaroid show`.
pub fn render(pkg: &str, d: &AppDetail) -> String {
    let mut out = format!("{pkg}\n");
    let mut row = |k: &str, v: &str| out.push_str(&format!("  {k:<12} {v}\n"));
    let Some(detail) = &d.detail else {
        row("config", "no information (declaroid reported nothing)");
        return out;
    };
    if detail.get("configured") == Some(&Value::Bool(true)) {
        if let Some(Value::Object(cfg)) = detail.get("config") {
            for (k, label) in [
                ("name", "name"),
                ("store", "store"),
                ("repo", "repo"),
                ("asset", "asset"),
                ("url", "url"),
                ("path", "path"),
                ("sha256", "sha256"),
                ("profile", "profile"),
            ] {
                if let Some(v) = text(cfg, k) {
                    row(label, v);
                }
            }
        }
        if let Some(o) = text(detail, "origin") {
            row("origin", o);
        }
    } else {
        row("config", "not in the config");
    }
    if detail.get("keep") == Some(&Value::Bool(true)) {
        row("keep", "protected by keep:, never touched");
    }
    match detail.get("lock") {
        Some(Value::Object(lock)) => {
            if let Some(f) = text(detail, "lock_file") {
                row("lock file", f);
            }
            for (k, v) in lock {
                let v = v
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string());
                row(&format!("lock.{k}"), &v);
            }
        }
        _ => row("lock", "not in the lock file"),
    }
    if let Some(b) = &d.bundle {
        for f in &b.files {
            row("bundle", &f.path);
        }
        if let Some(v) = &b.version_name {
            row("bundle ver", v);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_detail_event_is_kept_without_its_event_key() {
        let mut d = AppDetail::default();
        d.absorb(r#"{"event":"start","command":"show","device":"x"}"#);
        d.absorb(
            r#"{"event":"app_detail","package":"a.b","configured":true,"config":{"store":"github","repo":"o/r"},"lock":null,"lock_file":"","keep":false,"origin":"/c/dev.yaml"}"#,
        );
        let detail = d.detail.unwrap();
        assert!(!detail.contains_key("event"));
        assert_eq!(detail["config"]["repo"], "o/r");
    }

    #[test]
    fn a_missing_config_and_log_lines_are_collected() {
        let mut d = AppDetail::default();
        d.absorb(r#"{"event":"error","code":"no_config_for_device","message":"none"}"#);
        d.absorb(r#"{"event":"log","level":"warn","message":"hm"}"#);
        d.absorb("plain stderr");
        assert!(d.no_config);
        assert_eq!(d.logs, vec!["error: none", "warn: hm", "plain stderr"]);
    }

    #[test]
    fn icon_hints_come_from_the_config_and_the_lock() {
        let mut gh = AppDetail::default();
        gh.absorb(r#"{"event":"app_detail","configured":true,"config":{"store":"github","repo":"pschmitt/augh"},"lock":{"store":"github","url":"https://github.com/pschmitt/augh/releases/download/1/a.apk"}}"#);
        let h = gh.icon_hints();
        assert_eq!(h.github_repo.as_deref(), Some("pschmitt/augh"));
        assert_eq!(h.github_owner(), Some("pschmitt"));
        assert_eq!(h.repo_url, None);

        let mut fd = AppDetail::default();
        fd.absorb(r#"{"event":"app_detail","configured":true,"config":{"store":"fdroid"},"lock":{"store":"fdroid","url":"https://app.futo.org/fdroid/repo/keyboard-1.apk"}}"#);
        assert_eq!(
            fd.icon_hints().repo_url.as_deref(),
            Some("https://app.futo.org/fdroid/repo")
        );

        let mut own = AppDetail::default();
        own.absorb(r#"{"event":"app_detail","configured":true,"config":{"store":"fdroid","fdroid_repo":{"url":"https://r.example/repo/","fingerprint":"AB"}},"lock":null}"#);
        assert_eq!(
            own.icon_hints().repo_url.as_deref(),
            Some("https://r.example/repo")
        );

        let mut url = AppDetail::default();
        url.absorb(r#"{"event":"app_detail","configured":true,"config":{"store":"url","url":"https://x.example/a.apk"},"lock":{"store":"url","url":"https://x.example/a.apk"}}"#);
        assert_eq!(url.icon_hints(), IconHints::default());
        assert_eq!(AppDetail::default().icon_hints(), IconHints::default());
    }

    #[test]
    fn the_text_lists_config_lock_and_keep() {
        let mut d = AppDetail::default();
        d.absorb(
            r#"{"event":"app_detail","package":"a.b","configured":true,"config":{"store":"fdroid","name":"AB"},"lock":{"url":"https://x/a.apk","sha256":"ff"},"lock_file":"/c/dev.lock.json","keep":true,"origin":"/c/dev.yaml"}"#,
        );
        let t = render("a.b", &d);
        assert!(t.contains("store        fdroid"), "{t}");
        assert!(t.contains("lock.sha256  ff"), "{t}");
        assert!(t.contains("protected by keep:"), "{t}");
        assert!(t.contains("origin       /c/dev.yaml"), "{t}");
    }

    #[test]
    fn an_unconfigured_package_says_so() {
        let mut d = AppDetail::default();
        d.absorb(r#"{"event":"app_detail","package":"a.b","configured":false,"config":null,"lock":null,"lock_file":"","keep":false,"origin":null}"#);
        let t = render("a.b", &d);
        assert!(t.contains("not in the config"), "{t}");
        assert!(t.contains("not in the lock file"), "{t}");
    }
}
