use serde::{Deserialize, Serialize};

/// One JSON Lines event of `declaroid --json` (diff, modules, apply).
///
/// Lenient on purpose: unknown fields are ignored, unknown event types map to
/// [`DeclaroidEvent::Other`], and every field is optional, so a newer or older
/// declaroid never breaks parsing.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum DeclaroidEvent {
    Start {
        #[serde(default)]
        command: String,
        #[serde(default)]
        device: String,
    },
    App {
        package: String,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        source: Option<String>,
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        action: Option<String>,
        #[serde(default)]
        installed: Option<bool>,
        #[serde(default)]
        current: Option<serde_json::Value>,
        #[serde(default)]
        wanted: Option<serde_json::Value>,
    },
    Module {
        #[serde(default)]
        name: Option<String>,
        id: String,
        #[serde(default)]
        version: Option<String>,
        #[serde(default)]
        enabled: Option<bool>,
        #[serde(default)]
        state: Option<String>,
    },
    Grant {
        package: String,
        #[serde(default)]
        uid: Option<u64>,
        #[serde(default)]
        state: Option<String>,
    },
    Step {
        #[serde(default)]
        phase: Option<String>,
        #[serde(default)]
        package: Option<String>,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        message: Option<String>,
    },
    Log {
        #[serde(default)]
        level: Option<String>,
        #[serde(default)]
        message: String,
    },
    /// A machine-readable failure (`code`), e.g. `no_config_for_device`.
    Error {
        #[serde(default)]
        code: String,
        #[serde(default)]
        message: String,
    },
    Summary(serde_json::Map<String, serde_json::Value>),
    Done {
        #[serde(default)]
        ok: Option<bool>,
    },
    #[serde(other)]
    Other,
}

/// Parses one stdout line; `None` for anything that isn't a JSON event.
pub fn parse_event_line(line: &str) -> Option<DeclaroidEvent> {
    let line = line.trim();
    if !line.starts_with('{') {
        return None;
    }
    serde_json::from_str(line).ok()
}

/// Everything a read-only `diff` plus `modules` run reported, collected from
/// the event streams (GET /api/devices/{id}/declaroid/plan).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Plan {
    /// False when the installed declaroid has no `--json`; the UI falls back
    /// to the plain-text streams.
    pub supported: bool,
    pub apps: Vec<DeclaroidEvent>,
    pub modules: Vec<DeclaroidEvent>,
    pub grants: Vec<DeclaroidEvent>,
    pub app_summary: Option<serde_json::Map<String, serde_json::Value>>,
    pub module_summary: Option<serde_json::Map<String, serde_json::Value>>,
    pub logs: Vec<String>,
    pub ok: bool,
    /// declaroid found no config that targets this device: not a failure to
    /// report, the device simply is not managed.
    #[serde(default)]
    pub no_config: bool,
}

impl Plan {
    /// Packages `apply --enforce` would remove: apps not in the config
    /// (`action: "extra"`), as (package, label), minus adbhub's own helper.
    pub fn enforce_candidates(&self) -> Vec<(String, String)> {
        self.apps
            .iter()
            .filter_map(|ev| match ev {
                DeclaroidEvent::App {
                    package,
                    label,
                    action: Some(action),
                    ..
                } if action == "extra" && !super::is_protected_pkg(package) => Some((
                    package.clone(),
                    label.clone().unwrap_or_else(|| package.clone()),
                )),
                _ => None,
            })
            .collect()
    }

    /// Feeds the events of one run; `modules_run` selects which summary a
    /// `summary` event belongs to.
    pub fn absorb(&mut self, ev: DeclaroidEvent, modules_run: bool) {
        match ev {
            ev @ DeclaroidEvent::App { .. } => self.apps.push(ev),
            ev @ DeclaroidEvent::Module { .. } => self.modules.push(ev),
            ev @ DeclaroidEvent::Grant { .. } => self.grants.push(ev),
            DeclaroidEvent::Summary(map) => {
                if modules_run {
                    self.module_summary = Some(map);
                } else {
                    self.app_summary = Some(map);
                }
            }
            DeclaroidEvent::Log { level, message } => {
                self.logs
                    .push(format!("{}: {message}", level.unwrap_or_default()));
            }
            DeclaroidEvent::Error { code, message } => {
                if code == "no_config_for_device" {
                    self.no_config = true;
                }
                self.logs.push(format!("error: {message}"));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_app_event_and_ignores_unknown_fields() {
        let ev = parse_event_line(
            r#"{"event":"app","package":"a.b","label":"AB","status":"missing","action":"install","installed":false,"current":null,"wanted":null,"future":1}"#,
        )
        .unwrap();
        match ev {
            DeclaroidEvent::App {
                package, action, ..
            } => {
                assert_eq!(package, "a.b");
                assert_eq!(action.as_deref(), Some("install"));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn unknown_event_is_other_and_text_is_none() {
        assert!(matches!(
            parse_event_line(r#"{"event":"whatever","x":1}"#),
            Some(DeclaroidEvent::Other)
        ));
        assert!(parse_event_line("some stderr text").is_none());
        assert!(parse_event_line("{broken").is_none());
    }

    #[test]
    fn plan_collects_and_splits_summaries() {
        let mut plan = Plan::default();
        for (line, modules) in [
            (r#"{"event":"app","package":"x"}"#, false),
            (r#"{"event":"summary","missing":1}"#, false),
            (r#"{"event":"module","id":"m","enabled":true}"#, true),
            (r#"{"event":"grant","package":"g","uid":5}"#, true),
            (r#"{"event":"summary","installed":1}"#, true),
            (r#"{"event":"log","level":"warn","message":"hm"}"#, true),
        ] {
            plan.absorb(parse_event_line(line).unwrap(), modules);
        }
        assert_eq!(plan.apps.len(), 1);
        assert_eq!(plan.modules.len(), 1);
        assert_eq!(plan.grants.len(), 1);
        assert_eq!(plan.app_summary.unwrap()["missing"], 1);
        assert_eq!(plan.module_summary.unwrap()["installed"], 1);
        assert_eq!(plan.logs, vec!["warn: hm"]);
    }

    #[test]
    fn enforce_candidates_are_the_extras_without_the_helper() {
        let mut plan = Plan::default();
        for line in [
            r#"{"event":"app","package":"com.a","label":"A","status":"installed","action":"keep"}"#,
            r#"{"event":"app","package":"com.x","label":"X","status":"extra","action":"extra"}"#,
            r#"{"event":"app","package":"com.y","status":"extra","action":"extra"}"#,
            r#"{"event":"app","package":"dev.pschmitt.adbhub.helper","status":"extra","action":"extra"}"#,
            r#"{"event":"app","package":"com.gone","status":"unwanted","action":"remove"}"#,
        ] {
            plan.absorb(parse_event_line(line).unwrap(), false);
        }
        assert_eq!(
            plan.enforce_candidates(),
            vec![
                ("com.x".to_owned(), "X".to_owned()),
                ("com.y".to_owned(), "com.y".to_owned()),
            ]
        );
    }

    #[test]
    fn no_config_error_event_sets_the_flag() {
        let mut plan = Plan::default();
        plan.absorb(
            parse_event_line(
                r#"{"event":"error","code":"no_config_for_device","message":"no config","device":"x"}"#,
            )
            .unwrap(),
            false,
        );
        assert!(plan.no_config);
        let mut other = Plan::default();
        other.absorb(
            parse_event_line(r#"{"event":"error","code":"boom","message":"m"}"#).unwrap(),
            false,
        );
        assert!(!other.no_config);
    }
}
