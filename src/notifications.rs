//! The notification manager's protocol with the on-device helper and the
//! device commands around it (Do not disturb, muting an app).
//!
//! The helper (helper/, `Listener`) streams JSON lines on `adbhub-notify`
//! and reads command lines from the same connection. The web UI talks the
//! same lines over a WebSocket (see web/notifications.rs): the server
//! validates each command here before it reaches the device.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::config::NotificationsConfig;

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

/// Whether `key` can be a notification key (or a channel id): not empty, not
/// absurdly long, no control characters.
pub fn valid_key(key: &str) -> bool {
    !(key.is_empty() || key.len() > MAX_KEY || key.chars().any(char::is_control))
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
            && !valid_key(key)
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
    #[serde(default)]
    pub clearable: Option<bool>,
    /// The ranking's importance: 1 min, 2 low, 3 default, 4 high, 5 urgent.
    #[serde(default)]
    pub importance: Option<i64>,
    /// The notification channel's id.
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    pub title: Option<String>,
    pub text: Option<String>,
    pub big_text: Option<String>,
    pub sub_text: Option<String>,
}

/// The packages "Hide system notifications" hides unless the hub configures
/// its own list: the OS's status and housekeeping (USB debugging, charging,
/// permission reviews, settings suggestions), not what a person reads or
/// answers. Preinstalled apps with real content (messages, phone, mail,
/// downloads, Bluetooth pairing, Wi-Fi sign-in) stay out of it on purpose.
pub const DEFAULT_SYSTEM_PACKAGES: &[&str] = &[
    "android",
    "com.android.systemui",
    "com.android.permissioncontroller",
    "com.google.android.permissioncontroller",
    "com.android.settings",
    "com.google.android.settings.intelligence",
    "com.android.shell",
    "com.android.traceur",
];

/// The effective system package list: the configured one (or the built-in
/// one) plus the extras, without duplicates.
pub fn system_packages(cfg: &NotificationsConfig) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let base: Vec<String> = match &cfg.system_packages {
        Some(list) => list.clone(),
        None => DEFAULT_SYSTEM_PACKAGES
            .iter()
            .map(|p| (*p).to_owned())
            .collect(),
    };
    for p in base
        .into_iter()
        .chain(cfg.extra_system_packages.iter().cloned())
    {
        let p = p.trim().to_owned();
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// Whether Android ranks a notification as silent: importance low (2) or
/// below, which is what the shade lists under "Silent". Unknown is not silent.
pub fn is_silent(importance: Option<i64>) -> bool {
    matches!(importance, Some(i) if i <= 2)
}

/// Why a notification is hidden from the view (never from the device).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HiddenBy {
    /// This notification (its key) was hidden.
    Notification,
    /// All notifications of its app are hidden.
    App,
    /// All notifications of its channel are hidden.
    Channel,
}

impl HiddenBy {
    pub fn label(self) -> &'static str {
        match self {
            Self::Notification => "hidden",
            Self::App => "app hidden",
            Self::Channel => "channel hidden",
        }
    }
}

/// What a device's view hides: single notifications (by the key the system
/// gives them, which survives updates) and whole apps and channels (rules,
/// `package:channel`).
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HiddenRules {
    pub notifications: BTreeSet<String>,
    pub apps: BTreeSet<String>,
    pub channels: BTreeSet<String>,
}

/// The rule text of a channel.
pub fn channel_rule(pkg: &str, channel: &str) -> String {
    format!("{pkg}:{channel}")
}

/// Splits `package:channel` (a package name has no colon).
pub fn split_channel_rule(rule: &str) -> Option<(&str, &str)> {
    rule.split_once(':')
        .filter(|(p, c)| !p.is_empty() && !c.is_empty())
}

impl HiddenRules {
    pub fn is_empty(&self) -> bool {
        self.notifications.is_empty() && self.apps.is_empty() && self.channels.is_empty()
    }

    /// The reason a notification is hidden: the app outranks the channel, the
    /// channel the single notification.
    pub fn reason(&self, key: &str, pkg: &str, channel: Option<&str>) -> Option<HiddenBy> {
        if self.apps.contains(pkg) {
            Some(HiddenBy::App)
        } else if channel.is_some_and(|c| self.channels.contains(&channel_rule(pkg, c))) {
            Some(HiddenBy::Channel)
        } else if self.notifications.contains(key) {
            Some(HiddenBy::Notification)
        } else {
            None
        }
    }
}

/// What a view shows of a device's notifications.
#[derive(Debug, Clone, Copy)]
pub struct Visibility<'a> {
    pub rules: &'a HiddenRules,
    pub system: &'a [String],
    /// List the hidden ones too (flagged).
    pub show_hidden: bool,
    pub hide_silent: bool,
    pub hide_system: bool,
}

impl Visibility<'_> {
    fn shows(&self, e: &Event) -> bool {
        (self.show_hidden
            || self
                .rules
                .reason(&e.key, &e.pkg, e.channel.as_deref())
                .is_none())
            && !(self.hide_silent && is_silent(e.importance))
            && !(self.hide_system && self.system.contains(&e.pkg))
    }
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

/// Summarizes a helper's snapshot. `own_pkg` (the helper itself) is ignored,
/// so is whatever `vis` hides (hidden ones never count here).
pub fn summarize(events: &[Event], own_pkg: &str, vis: &Visibility) -> Summary {
    let vis = Visibility {
        show_hidden: false,
        ..*vis
    };
    let mut shown: Vec<&Event> = events
        .iter()
        .filter(|e| e.event == "snapshot" && !e.group_summary && e.pkg != own_pkg && vis.shows(e))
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

/// One notification of the list API (`GET /api/devices/{id}/notifications`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub key: String,
    pub pkg: String,
    /// The title, or the best stand-in the notification has.
    pub title: String,
    pub text: String,
    pub post_time: i64,
    pub ongoing: bool,
    pub clearable: bool,
    pub importance: Option<i64>,
    pub channel: Option<String>,
    pub silent: bool,
    pub system: bool,
    pub hidden: bool,
    pub hidden_by: Option<HiddenBy>,
}

/// A title for a notification that has none: its subtext, the first line of
/// its text, its channel's name, then the app's label.
pub fn display_title(
    title: Option<&str>,
    sub_text: Option<&str>,
    text: Option<&str>,
    channel: Option<&str>,
    label: &str,
) -> String {
    let first = |s: Option<&str>| {
        s.and_then(|s| s.lines().map(str::trim).find(|l| !l.is_empty()))
            .map(str::to_owned)
    };
    first(title)
        .or_else(|| first(sub_text))
        .or_else(|| first(text))
        .or_else(|| channel.and_then(channel_name))
        .unwrap_or_else(|| label.to_owned())
}

/// A channel id as a name: `usb_debugging` is "Usb debugging". Ids without
/// letters (numbers) say nothing.
pub fn channel_name(id: &str) -> Option<String> {
    if !id.chars().any(char::is_alphabetic) {
        return None;
    }
    let spaced = id.replace(['_', '-', '.'], " ");
    let mut chars = spaced.trim().chars();
    let first = chars.next()?;
    Some(first.to_uppercase().chain(chars).collect())
}

/// The key a KEY argument names: the exact key, else the only one that
/// contains it (keys are long: `0|com.app|12|null|10123`).
pub fn resolve_key<'a>(
    keys: impl IntoIterator<Item = &'a str>,
    arg: &str,
) -> Result<String, String> {
    let keys: Vec<&str> = keys.into_iter().collect();
    if keys.contains(&arg) {
        return Ok(arg.to_owned());
    }
    let found: Vec<&&str> = keys.iter().filter(|k| k.contains(arg)).collect();
    match found.as_slice() {
        [one] => Ok((**one).to_owned()),
        [] => Err(format!("no notification matches '{arg}'")),
        many => Err(format!(
            "'{arg}' matches {} notifications; use more of the key",
            many.len()
        )),
    }
}

/// A group summary only repeats its children: leave it out while a
/// notification of the same app and group exists.
pub fn listable(events: &[&Event]) -> Vec<bool> {
    let grouped: BTreeSet<(String, String)> = events
        .iter()
        .filter(|e| !e.group_summary)
        .map(|e| (e.pkg.clone(), e.group.clone().unwrap_or_default()))
        .collect();
    events
        .iter()
        .map(|e| {
            !e.group_summary
                || !grouped.contains(&(e.pkg.clone(), e.group.clone().unwrap_or_default()))
        })
        .collect()
}

/// The notification list of a helper snapshot as `vis` shows it, newest first.
pub fn list(events: &[Event], vis: &Visibility) -> Vec<Item> {
    let snap: Vec<&Event> = events.iter().filter(|e| e.event == "snapshot").collect();
    let keep = listable(&snap);
    let mut items: Vec<Item> = snap
        .iter()
        .zip(keep)
        .filter(|(e, keep)| *keep && vis.shows(e))
        .map(|(e, _)| {
            let reason = vis.rules.reason(&e.key, &e.pkg, e.channel.as_deref());
            let label = crate::apps::friendly_label_from_package(&e.pkg);
            let text = e
                .big_text
                .as_deref()
                .filter(|b| b.len() > e.text.as_deref().unwrap_or_default().len())
                .or(e.text.as_deref());
            Item {
                key: e.key.clone(),
                pkg: e.pkg.clone(),
                title: display_title(
                    e.title.as_deref(),
                    e.sub_text.as_deref(),
                    text,
                    e.channel.as_deref(),
                    &label,
                ),
                text: preview(text),
                post_time: e.post_time,
                ongoing: e.ongoing,
                clearable: e.clearable.unwrap_or(true),
                importance: e.importance,
                channel: e.channel.clone(),
                silent: is_silent(e.importance),
                system: vis.system.contains(&e.pkg),
                hidden: reason.is_some(),
                hidden_by: reason,
            }
        })
        .collect();
    items.sort_by_key(|i| std::cmp::Reverse(i.post_time));
    items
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
        let none = HiddenRules::default();
        let vis = Visibility {
            rules: &none,
            system: &[],
            show_hidden: false,
            hide_silent: false,
            hide_system: false,
        };
        let s = summarize(&events, "own.pkg", &vis);
        assert_eq!((s.count, s.ongoing), (8, 1));
        assert_eq!(s.latest.len(), LATEST);
        assert_eq!(s.latest[0].key, "n5");
        assert_eq!(s.latest[0].title, "title n5");
        assert!(s.latest.iter().all(|l| l.pkg == "x.w"));
        let s = summarize(&events[..2], "own.pkg", &vis);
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

    fn snap(key: &str, pkg: &str, channel: Option<&str>, importance: Option<i64>, t: i64) -> Event {
        Event {
            event: "snapshot".into(),
            key: key.into(),
            pkg: pkg.into(),
            post_time: t,
            channel: channel.map(Into::into),
            importance,
            ..Event::default()
        }
    }

    #[test]
    fn silence_is_importance_low_or_below() {
        assert!(is_silent(Some(1)) && is_silent(Some(2)));
        assert!(!is_silent(Some(3)) && !is_silent(Some(5)));
        assert!(!is_silent(None));
    }

    #[test]
    fn system_packages_default_extend_and_override() {
        let d = system_packages(&NotificationsConfig::default());
        assert!(d.contains(&"android".to_owned()));
        assert!(d.contains(&"com.google.android.permissioncontroller".to_owned()));
        // Content apps are not system.
        assert!(!d.contains(&"com.google.android.apps.messaging".to_owned()));
        assert!(!d.contains(&"com.android.providers.downloads".to_owned()));
        let extra = system_packages(&NotificationsConfig {
            system_packages: None,
            extra_system_packages: vec!["x.y".into(), "android".into(), " ".into()],
        });
        assert_eq!(extra.len(), d.len() + 1);
        let only = system_packages(&NotificationsConfig {
            system_packages: Some(vec!["a.b".into()]),
            extra_system_packages: vec!["c.d".into()],
        });
        assert_eq!(only, ["a.b", "c.d"]);
    }

    #[test]
    fn rules_explain_why_something_is_hidden() {
        let mut r = HiddenRules::default();
        r.notifications.insert("k1".into());
        r.apps.insert("gms".into());
        r.channels.insert(channel_rule("a.b", "promo"));
        assert_eq!(r.reason("k1", "a.b", None), Some(HiddenBy::Notification));
        assert_eq!(r.reason("k2", "gms", None), Some(HiddenBy::App));
        assert_eq!(r.reason("k1", "gms", None), Some(HiddenBy::App));
        assert_eq!(
            r.reason("k2", "a.b", Some("promo")),
            Some(HiddenBy::Channel)
        );
        assert_eq!(r.reason("k2", "a.b", Some("chat")), None);
        assert_eq!(r.reason("k2", "c.d", Some("promo")), None);
        assert_eq!(split_channel_rule("a.b:x:y"), Some(("a.b", "x:y")));
        assert_eq!(split_channel_rule("a.b"), None);
    }

    #[test]
    fn the_list_applies_every_filter() {
        let mut rules = HiddenRules::default();
        rules.notifications.insert("hid".into());
        rules.apps.insert("noisy".into());
        rules.channels.insert(channel_rule("m.app", "promo"));
        let system = vec!["android".to_owned()];
        let events = vec![
            snap("a", "m.app", Some("chat"), Some(3), 10),
            snap("hid", "m.app", Some("chat"), Some(3), 20),
            snap("p", "m.app", Some("promo"), Some(3), 30),
            snap("n", "noisy", None, Some(3), 40),
            snap("q", "m.app", Some("chat"), Some(2), 50),
            snap("s", "android", Some("usb"), Some(2), 60),
        ];
        let vis = |show_hidden, hide_silent, hide_system| Visibility {
            rules: &rules,
            system: &system,
            show_hidden,
            hide_silent,
            hide_system,
        };
        let keys = |v: &Visibility| {
            list(&events, v)
                .into_iter()
                .map(|i| i.key)
                .collect::<Vec<_>>()
        };
        assert_eq!(keys(&vis(false, false, false)), ["s", "q", "a"]);
        assert_eq!(keys(&vis(false, true, false)), ["a"]);
        assert_eq!(keys(&vis(false, false, true)), ["q", "a"]);
        assert_eq!(
            keys(&vis(true, false, false)),
            ["s", "q", "n", "p", "hid", "a"]
        );
        let all = list(&events, &vis(true, false, false));
        let by = |k: &str| all.iter().find(|i| i.key == k).unwrap();
        assert_eq!(by("n").hidden_by, Some(HiddenBy::App));
        assert_eq!(by("p").hidden_by, Some(HiddenBy::Channel));
        assert_eq!(by("hid").hidden_by, Some(HiddenBy::Notification));
        assert!(!by("a").hidden && by("q").silent && by("s").system);
        // Counts follow the same filters and never include hidden ones.
        let count = |v: &Visibility| summarize(&events, "own", v).count;
        assert_eq!(count(&vis(true, false, false)), 3);
        assert_eq!(count(&vis(false, true, true)), 1);
    }

    #[test]
    fn untitled_notifications_get_a_stand_in() {
        assert_eq!(display_title(Some("T"), None, None, None, "App"), "T");
        assert_eq!(
            display_title(Some(" "), Some("sub"), None, None, "App"),
            "sub"
        );
        assert_eq!(
            display_title(None, None, Some("\nfirst\nsecond"), None, "App"),
            "first"
        );
        assert_eq!(
            display_title(None, None, None, Some("usb_debugging"), "App"),
            "Usb debugging"
        );
        assert_eq!(display_title(None, None, None, Some("1234"), "App"), "App");
        assert_eq!(display_title(None, None, None, None, "App"), "App");
    }

    #[test]
    fn keys_resolve_by_exact_or_unique_part() {
        let keys = ["0|a.b|1|null|10", "0|a.b|2|null|10", "0|c.d|1|null|10"];
        assert_eq!(resolve_key(keys, "0|c.d|1|null|10").unwrap(), keys[2]);
        assert_eq!(resolve_key(keys, "c.d").unwrap(), keys[2]);
        assert_eq!(resolve_key(keys, "|2|").unwrap(), keys[1]);
        assert!(
            resolve_key(keys, "a.b")
                .unwrap_err()
                .contains("2 notifications")
        );
        assert!(resolve_key(keys, "zzz").is_err());
    }
}
