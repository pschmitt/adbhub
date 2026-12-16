//! `adbhub notifications` and `adbhub notification hide|unhide|rules`: the
//! notification manager's view of a device, with what is hidden from it.
//! Hiding changes adbhub's view only, never the device.

use anyhow::{Context, Result};

use crate::cli::{HideRule, HubClient, NotifFilter, NotifRules};
use crate::notifications::{Item, channel_name, resolve_key, split_channel_rule};
use crate::render::ago;
use crate::style::{Paint, Style, pad};

/// What `adbhub notifications` lists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ListOpts {
    /// Include hidden notifications (marked).
    pub all: bool,
    /// Only hidden notifications.
    pub hidden: bool,
    pub no_silent: bool,
    pub no_system: bool,
    pub keys: bool,
    pub json: bool,
}

impl ListOpts {
    pub fn filter(self) -> NotifFilter {
        NotifFilter {
            show_hidden: self.all || self.hidden,
            hide_silent: self.no_silent,
            hide_system: self.no_system,
        }
    }
}

/// The flags of one row: silent, system, ongoing and why it is hidden.
pub fn flags(i: &Item) -> Vec<&'static str> {
    let mut out = Vec::new();
    if let Some(by) = i.hidden_by {
        out.push(by.label());
    }
    if i.ongoing {
        out.push("ongoing");
    }
    if i.silent {
        out.push("silent");
    }
    if i.system {
        out.push("system");
    }
    out
}

/// The table of `adbhub notifications` (pure, for tests).
pub fn table(items: &[Item], now_secs: u64, keys: bool, st: &Style) -> String {
    let app = |i: &Item| crate::apps::friendly_label_from_package(&i.pkg);
    let width = items
        .iter()
        .map(|i| app(i).chars().count())
        .max()
        .unwrap_or(0);
    items
        .iter()
        .map(|i| {
            let when = ago(now_secs, u64::try_from(i.post_time / 1000).unwrap_or(0));
            let mut line = format!(
                "{}  {}  {}",
                pad(&st.paint(Paint::Dim, &when), 8),
                pad(&st.paint(Paint::Bold, &app(i)), width),
                i.title
            );
            let flags = flags(i);
            if !flags.is_empty() {
                line.push_str(&format!(
                    "  {}",
                    st.paint(Paint::Dim, &format!("[{}]", flags.join(", ")))
                ));
            }
            if keys {
                line.push_str(&format!("  {}", st.paint(Paint::Dim, &i.key)));
            }
            line.push('\n');
            line
        })
        .collect()
}

pub async fn list(client: &HubClient, device: &str, opts: ListOpts, st: &Style) -> Result<()> {
    let mut items = client.notifications(device, opts.filter()).await?;
    if opts.hidden {
        items.retain(|i| i.hidden);
    }
    if opts.json {
        println!("{}", serde_json::to_string_pretty(&items)?);
    } else {
        let now = crate::scan::service::unix_now();
        print!("{}", table(&items, now, opts.keys, st));
    }
    Ok(())
}

/// What `hide` / `unhide` acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    Key(String),
    App(String),
    Channel(String),
}

/// Hides or shows again; the line to report.
pub async fn set(client: &HubClient, device: &str, what: What, hide: bool) -> Result<String> {
    let verb = if hide { "hidden" } else { "shown again" };
    match what {
        What::Key(arg) => {
            // The key may be a unique part of it: look at what the device has.
            let items = client
                .notifications(
                    device,
                    NotifFilter {
                        show_hidden: true,
                        ..NotifFilter::default()
                    },
                )
                .await?;
            let rules = client.notification_rules(device).await.unwrap_or_default();
            let known = items
                .iter()
                .map(|i| i.key.as_str())
                .chain(rules.notifications.iter().map(String::as_str));
            let key = resolve_key(known, &arg).map_err(anyhow::Error::msg)?;
            client.hide_notification(device, &key, hide).await?;
            let title = items
                .iter()
                .find(|i| i.key == key)
                .map_or(key.clone(), |i| i.title.clone());
            Ok(format!("{title}: {verb}"))
        }
        What::App(pkg) => {
            client
                .hide_rule(device, &HideRule::App(pkg.clone()), hide)
                .await?;
            Ok(format!("all notifications of {pkg}: {verb}"))
        }
        What::Channel(rule) => {
            split_channel_rule(&rule).context("a channel is PACKAGE:CHANNEL")?;
            client
                .hide_rule(device, &HideRule::Channel(rule.clone()), hide)
                .await?;
            Ok(format!("channel {rule}: {verb}"))
        }
    }
}

/// The text of `adbhub notification rules` (pure, for tests).
pub fn rules_text(r: &NotifRules, st: &Style) -> String {
    let mut out = String::new();
    let mut section = |name: &str, list: &[String]| {
        if list.is_empty() {
            return;
        }
        out.push_str(&format!("{}\n", st.paint(Paint::Bold, name)));
        for v in list {
            let hint = split_channel_rule(v)
                .and_then(|(_, c)| channel_name(c))
                .map(|n| format!("  {}", st.paint(Paint::Dim, &n)))
                .unwrap_or_default();
            out.push_str(&format!("  {v}{hint}\n"));
        }
    };
    section("apps", &r.apps);
    section("channels", &r.channels);
    section("notifications", &r.notifications);
    if out.is_empty() {
        out.push_str("nothing is hidden\n");
    }
    out
}

pub async fn rules(client: &HubClient, device: &str, json: bool, st: &Style) -> Result<()> {
    let r = client.notification_rules(device).await?;
    if json {
        println!(
            "{}",
            serde_json::json!({
                "notifications": r.notifications,
                "apps": r.apps,
                "channels": r.channels,
                "system_packages": r.system_packages,
            })
        );
    } else {
        print!("{}", rules_text(&r, st));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::HiddenBy;

    fn item(key: &str, pkg: &str, title: &str, t: i64) -> Item {
        Item {
            key: key.into(),
            pkg: pkg.into(),
            title: title.into(),
            text: String::new(),
            post_time: t,
            ongoing: false,
            clearable: true,
            importance: Some(3),
            channel: None,
            silent: false,
            system: false,
            hidden: false,
            hidden_by: None,
        }
    }

    #[test]
    fn options_map_to_the_filter() {
        let f = ListOpts {
            hidden: true,
            no_silent: true,
            ..ListOpts::default()
        }
        .filter();
        assert!(f.show_hidden && f.hide_silent && !f.hide_system);
        assert!(
            ListOpts {
                all: true,
                ..ListOpts::default()
            }
            .filter()
            .show_hidden
        );
        assert!(!ListOpts::default().filter().show_hidden);
    }

    #[test]
    fn the_table_flags_what_is_special() {
        let mut a = item("k1", "com.x.mail", "Hello", 1_000_000);
        a.hidden = true;
        a.hidden_by = Some(HiddenBy::App);
        a.silent = true;
        let b = item("k2", "com.x.chat", "Hi", 2_000_000);
        let out = table(&[a, b], 2_000, true, &Style::plain());
        assert!(out.contains("Mail") && out.contains("Hello"));
        assert!(out.contains("[app hidden, silent]"), "{out}");
        assert!(out.contains("k2"));
        assert_eq!(out.lines().count(), 2);
    }

    #[test]
    fn rules_list_apps_channels_and_notifications() {
        let r = NotifRules {
            apps: vec!["com.google.android.gms".into()],
            channels: vec!["a.b:promo_offers".into()],
            notifications: vec!["0|a.b|1|null|1".into()],
            ..NotifRules::default()
        };
        let out = rules_text(&r, &Style::plain());
        assert!(out.contains("apps\n  com.google.android.gms"));
        assert!(out.contains("a.b:promo_offers  Promo offers"));
        assert_eq!(
            rules_text(&NotifRules::default(), &Style::plain()),
            "nothing is hidden\n"
        );
    }
}
