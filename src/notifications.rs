//! The notification manager's protocol with the on-device helper and the
//! device commands around it (Do not disturb, muting an app).
//!
//! The helper (helper/, `Listener`) streams JSON lines on `adbhub-notify`
//! and reads command lines from the same connection. The web UI talks the
//! same lines over a WebSocket (see web/notifications.rs): the server
//! validates each command here before it reaches the device.

use serde::{Deserialize, Serialize};

/// Longest accepted notification key, reply text.
const MAX_KEY: usize = 512;
const MAX_TEXT: usize = 4000;
/// Snooze durations the UI offers; the helper accepts any in 1 min..7 days.
const MAX_SNOOZE_MS: u64 = 7 * 24 * 3600 * 1000;
const MIN_SNOOZE_MS: u64 = 60 * 1000;

/// One command from the browser. `id` comes back in the helper's `result`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    #[serde(flatten)]
    pub command: Command,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    /// Dismiss one clearable notification.
    Dismiss { key: String },
    /// Dismiss every clearable notification.
    DismissAll,
    /// Send the notification's tap intent.
    Open { key: String },
    /// Send the PendingIntent of action number `index`.
    Action { key: String, index: u32 },
    /// Send an action with a RemoteInput filled with `text`.
    Reply {
        key: String,
        index: u32,
        text: String,
    },
    /// Hide the notification for `ms` milliseconds.
    Snooze { key: String, ms: u64 },
}

impl Command {
    /// Whether a browser's notification (Web Push) may send this: tapping,
    /// dismissing, an action or an inline reply, nothing bulk or timed.
    pub fn allowed_from_push(&self) -> bool {
        matches!(
            self,
            Self::Dismiss { .. } | Self::Open { .. } | Self::Action { .. } | Self::Reply { .. }
        )
    }

    /// The notification key the command targets.
    pub fn notification_key(&self) -> Option<&str> {
        self.key()
    }

    fn key(&self) -> Option<&str> {
        match self {
            Self::DismissAll => None,
            Self::Dismiss { key }
            | Self::Open { key }
            | Self::Action { key, .. }
            | Self::Reply { key, .. }
            | Self::Snooze { key, .. } => Some(key),
        }
    }
}

impl Request {
    /// Parses and validates one command message from the browser.
    pub fn parse(text: &str) -> Result<Self, String> {
        let req: Self = serde_json::from_str(text).map_err(|e| format!("bad command: {e}"))?;
        req.validate()?;
        Ok(req)
    }

    /// A validated request for a command that arrives without an id (REST).
    pub fn for_command(id: u64, command: Command) -> Result<Self, String> {
        let req = Self { id, command };
        req.validate()?;
        Ok(req)
    }

    fn validate(&self) -> Result<(), String> {
        if let Some(key) = self.command.key()
            && (key.is_empty() || key.len() > MAX_KEY || key.chars().any(char::is_control))
        {
            return Err("bad notification key".into());
        }
        match &self.command {
            Command::Reply { text, .. } if text.len() > MAX_TEXT => Err("reply too long".into()),
            Command::Snooze { ms, .. } if !(MIN_SNOOZE_MS..=MAX_SNOOZE_MS).contains(ms) => {
                Err("bad snooze time".into())
            }
            _ => Ok(()),
        }
    }

    /// The line to write to the helper socket (newline included).
    pub fn to_line(&self) -> String {
        let mut line = serde_json::to_string(self).unwrap_or_default();
        line.push('\n');
        line
    }
}

/// The fields of a helper event the hub itself needs (the web UI gets the
/// raw lines and reads the rest).
#[derive(Debug, Default, Deserialize)]
pub struct Event {
    pub event: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub pkg: String,
    #[serde(default)]
    pub post_time: i64,
    #[serde(default)]
    pub ongoing: bool,
    #[serde(default)]
    pub group_summary: bool,
    pub title: Option<String>,
    pub text: Option<String>,
}

/// What the dashboard shows of one device's notifications.
#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Summary {
    /// Notifications a person would look at: neither ongoing nor group summaries.
    pub count: usize,
    /// Ongoing ones (media, downloads, services), not counted above.
    pub ongoing: usize,
    /// The newest few of `count`.
    pub latest: Vec<Latest>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Latest {
    pub key: String,
    pub pkg: String,
    pub title: String,
    pub text: String,
    pub post_time: i64,
}

/// How many `latest` notifications a device reports.
const LATEST: usize = 5;
const MAX_PREVIEW: usize = 160;

/// Summarizes a helper's snapshot. `own_pkg` (the helper itself) is ignored.
pub fn summarize(events: &[Event], own_pkg: &str) -> Summary {
    let mut shown: Vec<&Event> = events
        .iter()
        .filter(|e| e.event == "snapshot" && !e.group_summary && e.pkg != own_pkg)
        .collect();
    let ongoing = shown.iter().filter(|e| e.ongoing).count();
    shown.retain(|e| !e.ongoing);
    shown.sort_by_key(|e| std::cmp::Reverse(e.post_time));
    Summary {
        count: shown.len(),
        ongoing,
        latest: shown
            .iter()
            .take(LATEST)
            .map(|e| Latest {
                key: e.key.clone(),
                pkg: e.pkg.clone(),
                title: preview(e.title.as_deref()),
                text: preview(e.text.as_deref()),
                post_time: e.post_time,
            })
            .collect(),
    }
}

fn preview(s: Option<&str>) -> String {
    s.unwrap_or_default().chars().take(MAX_PREVIEW).collect()
}

/// `settings get global zen_mode`: 0 off, 1 priority only, 2 total silence,
/// 3 alarms only.
pub fn parse_zen_mode(out: &str) -> Option<u8> {
    out.trim().parse().ok().filter(|m| *m <= 3)
}

/// The `cmd notification set_dnd` argument for a switch: Android's own
/// toggle turns on priority-only (`on` would be total silence, even alarms).
pub fn dnd_arg(on: bool) -> &'static str {
    if on { "priority" } else { "off" }
}

/// Whether the app's POST_NOTIFICATION appop is denied, from
/// `cmd appops get <pkg> POST_NOTIFICATION` (a permission that is not
/// granted shows up as the uid mode `ignore`).
pub fn parse_notifications_muted(out: &str) -> bool {
    out.lines()
        .filter_map(|l| l.split_once("POST_NOTIFICATION:").map(|(_, mode)| mode))
        .any(|mode| {
            let mode = mode.trim();
            mode.starts_with("ignore") || mode.starts_with("deny") || mode.starts_with("errored")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_commands() {
        let r = Request::parse(r#"{"id":3,"cmd":"dismiss","key":"0|a.b|1|null|10"}"#).unwrap();
        assert_eq!(r.id, 3);
        assert_eq!(
            r.command,
            Command::Dismiss {
                key: "0|a.b|1|null|10".into()
            }
        );
        let r = Request::parse(r#"{"id":4,"cmd":"dismiss_all"}"#).unwrap();
        assert_eq!(r.command, Command::DismissAll);
        let r =
            Request::parse(r#"{"id":5,"cmd":"reply","key":"k","index":1,"text":"hi"}"#).unwrap();
        assert!(matches!(r.command, Command::Reply { index: 1, .. }));
    }

    #[test]
    fn push_commands_are_limited() {
        let c = |json: &str| serde_json::from_str::<Command>(json).unwrap();
        assert!(c(r#"{"cmd":"open","key":"k"}"#).allowed_from_push());
        assert!(c(r#"{"cmd":"dismiss","key":"k"}"#).allowed_from_push());
        assert!(c(r#"{"cmd":"action","key":"k","index":1}"#).allowed_from_push());
        assert!(c(r#"{"cmd":"reply","key":"k","index":0,"text":"x"}"#).allowed_from_push());
        assert!(!c(r#"{"cmd":"dismiss_all"}"#).allowed_from_push());
        assert!(!c(r#"{"cmd":"snooze","key":"k","ms":900000}"#).allowed_from_push());
        assert!(Request::for_command(1, c(r#"{"cmd":"open","key":""}"#)).is_err());
        assert!(Request::for_command(1, c(r#"{"cmd":"open","key":"k"}"#)).is_ok());
    }

    #[test]
    fn round_trips_to_a_line() {
        let r = Request {
            id: 9,
            command: Command::Snooze {
                key: "k".into(),
                ms: 900_000,
            },
        };
        let line = r.to_line();
        assert!(line.ends_with('\n'));
        assert_eq!(
            line.trim_end(),
            r#"{"id":9,"cmd":"snooze","key":"k","ms":900000}"#
        );
        assert_eq!(Request::parse(&line).unwrap(), r);
    }

    #[test]
    fn rejects_bad_commands() {
        assert!(Request::parse("nope").is_err());
        assert!(Request::parse(r#"{"id":1,"cmd":"rm_rf"}"#).is_err());
        assert!(Request::parse(r#"{"id":1,"cmd":"dismiss","key":""}"#).is_err());
        assert!(Request::parse(r#"{"id":1,"cmd":"dismiss","key":"a\nb"}"#).is_err());
        assert!(Request::parse(r#"{"id":1,"cmd":"snooze","key":"k","ms":5}"#).is_err());
        assert!(Request::parse(r#"{"id":1,"cmd":"snooze","key":"k","ms":99999999999}"#).is_err());
        let long = "x".repeat(MAX_TEXT + 1);
        let msg = format!(r#"{{"id":1,"cmd":"reply","key":"k","index":0,"text":"{long}"}}"#);
        assert!(Request::parse(&msg).is_err());
    }

    #[test]
    fn parses_helper_events() {
        let e: Event = serde_json::from_str(
            r#"{"event":"posted","key":"k","pkg":"a.b","post_time":1700,"ongoing":true,"title":"t","importance":2,"actions":[{"title":"x"}]}"#,
        )
        .unwrap();
        assert_eq!(e.event, "posted");
        assert_eq!(e.post_time, 1700);
        assert!(e.ongoing && !e.group_summary);
        assert_eq!(e.title.as_deref(), Some("t"));
        let e: Event = serde_json::from_str(r#"{"event":"ready"}"#).unwrap();
        assert_eq!(e.key, "");
    }

    #[test]
    fn summarizes_a_snapshot() {
        let ev = |key: &str, pkg: &str, t: i64, ongoing: bool, summary: bool| Event {
            event: "snapshot".into(),
            key: key.into(),
            pkg: pkg.into(),
            post_time: t,
            ongoing,
            group_summary: summary,
            title: Some(format!("title {key}")),
            ..Event::default()
        };
        let mut events = vec![
            ev("a", "x.y", 10, false, false),
            ev("b", "x.y", 30, false, false),
            ev("c", "x.z", 20, true, false),
            ev("d", "x.y", 40, false, true),
            ev("e", "own.pkg", 50, false, false),
        ];
        for i in 0..6 {
            events.push(ev(&format!("n{i}"), "x.w", 100 + i, false, false));
        }
        events.push(Event {
            event: "posted".into(),
            ..Event::default()
        });
        let s = summarize(&events, "own.pkg");
        assert_eq!((s.count, s.ongoing), (8, 1));
        assert_eq!(s.latest.len(), LATEST);
        assert_eq!(s.latest[0].key, "n5");
        assert_eq!(s.latest[0].title, "title n5");
        assert!(s.latest.iter().all(|l| l.pkg == "x.w"));
        let s = summarize(&events[..2], "own.pkg");
        assert_eq!(
            s.latest.iter().map(|l| l.key.as_str()).collect::<Vec<_>>(),
            ["b", "a"]
        );
    }

    #[test]
    fn parses_zen_mode() {
        assert_eq!(parse_zen_mode("0\n"), Some(0));
        assert_eq!(parse_zen_mode(" 1 "), Some(1));
        assert_eq!(parse_zen_mode("null"), None);
        assert_eq!(parse_zen_mode("9"), None);
        assert_eq!(dnd_arg(true), "priority");
        assert_eq!(dnd_arg(false), "off");
    }

    #[test]
    fn parses_muted_state() {
        assert!(parse_notifications_muted(
            "Uid mode: POST_NOTIFICATION: ignore\nNo operations.\nDefault mode: allow\n"
        ));
        assert!(parse_notifications_muted(
            "POST_NOTIFICATION: deny; time=+1d"
        ));
        assert!(!parse_notifications_muted(
            "Uid mode: POST_NOTIFICATION: allow\n"
        ));
        assert!(!parse_notifications_muted(
            "No operations.\nDefault mode: allow\n"
        ));
        assert!(!parse_notifications_muted(""));
    }
}
