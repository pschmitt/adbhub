//! Forwards device notifications to remote-app PWAs.
//!
//! While any browser subscribes to a device's notifications, adbhub keeps a
//! stream open to the helper's notification listener on that device
//! (`localabstract:adbhub-notify`, see helper.rs; installed on first use)
//! and pushes each new or changed notification to the matching
//! subscriptions (see push.rs). Ongoing notifications (media, downloads) and
//! group summaries are not forwarded; updates that change neither title nor
//! text are dropped.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tracing::{debug, info, warn};

use crate::helper;
use crate::push::Message;
use crate::web::AppState;

const RETRY: Duration = Duration::from_secs(5);
/// After this many failed connects, install and grant again.
const REINSTALL_AFTER: u32 = 12;
const MAX_BODY: usize = 1000;
/// Browsers show at most this many action buttons (Chrome: 2).
const MAX_WEB_ACTIONS: usize = 2;
const MAX_ACTION_TITLE: usize = 40;

#[derive(Debug, Deserialize)]
struct Event {
    event: String,
    #[serde(default)]
    key: String,
    #[serde(default)]
    pkg: String,
    #[serde(default)]
    ongoing: bool,
    #[serde(default)]
    group_summary: bool,
    #[serde(default)]
    clearable: bool,
    #[serde(default)]
    has_intent: bool,
    channel: Option<String>,
    #[serde(default)]
    actions: Vec<ActionInfo>,
    title: Option<String>,
    text: Option<String>,
    big_text: Option<String>,
}

/// One action button of an Android notification, as the helper reports it.
#[derive(Debug, Default, Deserialize)]
struct ActionInfo {
    #[serde(default)]
    title: String,
    #[serde(default)]
    has_intent: bool,
    #[serde(default)]
    reply: bool,
    reply_label: Option<String>,
}

pub fn spawn(state: Arc<AppState>) {
    for id in state.config.devices.keys().cloned() {
        let state = state.clone();
        tokio::spawn(async move { device_loop(state, id).await });
    }
}

async fn device_loop(state: Arc<AppState>, id: String) {
    let mut ready_on: Option<String> = None;
    let mut failures = 0u32;
    // key -> package of what a browser got a notification for. Kept across
    // reconnects so a notification that vanished while the stream was down
    // still gets its close push (see `vanished`).
    let mut pushed: HashMap<String, String> = HashMap::new();
    loop {
        if !state.push.wants_device(&id).await {
            tokio::time::sleep(RETRY).await;
            continue;
        }
        match stream_once(&state, &id, &mut ready_on, &mut pushed).await {
            Ok(()) => {
                debug!(device = %id, "notification stream ended");
                failures = 0;
            }
            Err(e) => {
                failures += 1;
                if failures == 1 || failures.is_multiple_of(REINSTALL_AFTER) {
                    debug!(device = %id, "notification stream: {e:#}");
                }
                if failures.is_multiple_of(REINSTALL_AFTER) {
                    ready_on = None;
                }
            }
        }
        tokio::time::sleep(RETRY).await;
    }
}

async fn stream_once(
    state: &AppState,
    id: &str,
    ready_on: &mut Option<String>,
    pushed: &mut HashMap<String, String>,
) -> Result<()> {
    let push = &state.push;
    let dev = state.registry.resolve(id).await?;
    let adb = state.registry.adb_for(&dev);
    if ready_on.as_deref() != Some(dev.serial.as_str()) {
        if let Err(e) = helper::ensure_installed(adb, &dev.serial).await {
            warn!(device = %id, "helper setup failed: {e:#}");
            return Err(e);
        }
        *ready_on = Some(dev.serial.clone());
    }
    let stream = adb
        .open_device_service(&dev.serial, helper::NOTIFY_SOCKET)
        .await?;
    let mut lines = BufReader::new(stream).lines();
    // key -> (title, body) of what the device shows now.
    let mut shown: HashMap<String, (String, String)> = HashMap::new();
    loop {
        // Re-check now and then so the stream closes once nobody subscribes.
        let line = match tokio::time::timeout(Duration::from_secs(60), lines.next_line()).await {
            Ok(line) => line?,
            Err(_) if push.wants_device(id).await => continue,
            Err(_) => return Ok(()),
        };
        let Some(line) = line else { break };
        let Ok(ev) = serde_json::from_str::<Event>(&line) else {
            continue;
        };
        match ev.event.as_str() {
            "snapshot" => {
                shown.insert(ev.key.clone(), content(&ev));
            }
            "ready" => {
                info!(device = %id, active = shown.len(), "notification stream ready");
                // Notifications that went away while no stream was open (hub
                // restart, adb reconnect): their browser copies are stale.
                for (key, pkg) in vanished(pushed, &shown) {
                    pushed.remove(&key);
                    send_close(push, id, &key, &pkg).await;
                }
            }
            "removed" => {
                shown.remove(&ev.key);
                if pushed.remove(&ev.key).is_some() {
                    send_close(push, id, &ev.key, &ev.pkg).await;
                }
            }
            "posted" => {
                let entry = content(&ev);
                if shown.get(&ev.key) == Some(&entry) {
                    continue;
                }
                shown.insert(ev.key.clone(), entry.clone());
                if ev.ongoing
                    || ev.group_summary
                    || ev.pkg == helper::HELPER_PKG
                    || (entry.0.is_empty() && entry.1.is_empty())
                    || !push.wants(id, &ev.pkg).await
                    // Hidden from the view: not pushed either.
                    || state
                        .hidden
                        .reason(id, &ev.key, &ev.pkg, ev.channel.as_deref())
                        .is_some()
                {
                    continue;
                }
                let (title, body) = entry;
                let label = state
                    .apps
                    .find_app(id, &ev.pkg)
                    .await
                    .map(|a| a.label)
                    .unwrap_or_else(|| crate::apps::friendly_label_from_package(&ev.pkg));
                let msg = build_message(id, &ev, &label, &title, &body);
                push.notify(&msg).await;
                pushed.insert(ev.key.clone(), ev.pkg.clone());
            }
            _ => {}
        }
    }
    Ok(())
}

/// The pushed notifications the device no longer has: `(key, package)`.
fn vanished(
    pushed: &HashMap<String, String>,
    shown: &HashMap<String, (String, String)>,
) -> Vec<(String, String)> {
    pushed
        .iter()
        .filter(|(key, _)| !shown.contains_key(*key))
        .map(|(key, pkg)| (key.clone(), pkg.clone()))
        .collect()
}

/// Closes the browsers' copy of a notification that is gone from the device,
/// unless a browser itself caused the removal (tap, dismissal, action).
async fn send_close(push: &crate::push::Push, device: &str, key: &str, pkg: &str) {
    if push.take_web_origin(&tag_of(device, key)) || !push.wants(device, pkg).await {
        return;
    }
    let payload = close_payload(device, key);
    push.notify(&Message {
        device: device.to_owned(),
        package: pkg.to_owned(),
        app_payload: payload.clone(),
        hub_payload: payload,
    })
    .await;
}

/// The Web Notification tag (and thus the id a close push targets).
fn tag_of(device: &str, key: &str) -> String {
    format!("{device}/{key}")
}

/// Payload that makes the service worker close the notification for `key`
/// without showing anything of its own.
fn close_payload(device: &str, key: &str) -> Value {
    json!({ "type": "close", "device": device, "key": key, "tag": tag_of(device, key) })
}

/// The Web Notification `actions` for the Android actions: the first few
/// that have an intent. `action` is `a<index>`, the index into the Android
/// notification's actions (that is what the `action` command takes). Inline
/// reply actions are `type: "text"` where the browser supports it; others
/// show a plain button and the service worker opens the page instead.
fn web_actions(actions: &[ActionInfo]) -> Vec<Value> {
    actions
        .iter()
        .enumerate()
        .filter(|(_, a)| a.has_intent && !a.title.is_empty())
        .take(MAX_WEB_ACTIONS)
        .map(|(i, a)| {
            let title: String = a.title.chars().take(MAX_ACTION_TITLE).collect();
            let mut o = json!({ "action": format!("a{i}"), "title": title });
            if a.reply {
                o["type"] = json!("text");
                o["placeholder"] = json!(a.reply_label.clone().unwrap_or_else(|| title.clone()));
            }
            o
        })
        .collect()
}

/// The push of a posted notification (`label` is the app's name).
fn build_message(device: &str, ev: &Event, label: &str, title: &str, body: &str) -> Message {
    let tag = tag_of(device, &ev.key);
    let icon = format!("/app/{device}/{}/icon.png", ev.pkg);
    let (app_title, hub_title) = if title.is_empty() {
        (label.to_owned(), format!("{label} ({device})"))
    } else {
        (title.to_owned(), format!("{label} · {title}"))
    };
    let common = |title: String, url: String| {
        json!({
            "title": title, "body": body, "tag": tag, "icon": icon, "url": url,
            "device": device, "key": ev.key, "app": label, "device_name": device,
            "has_intent": ev.has_intent, "clearable": ev.clearable,
            "actions": web_actions(&ev.actions),
        })
    };
    Message {
        device: device.to_owned(),
        package: ev.pkg.clone(),
        app_payload: common(app_title, format!("/app/{device}/{}/", ev.pkg)),
        hub_payload: common(hub_title, format!("/hub/device/{device}/apps/{}", ev.pkg)),
    }
}

fn content(ev: &Event) -> (String, String) {
    let title = ev.title.clone().unwrap_or_default();
    let mut body = ev
        .big_text
        .clone()
        .filter(|s| !s.is_empty())
        .or_else(|| ev.text.clone())
        .unwrap_or_default();
    if body.len() > MAX_BODY {
        let mut cut = MAX_BODY;
        while !body.is_char_boundary(cut) {
            cut -= 1;
        }
        body.truncate(cut);
        body.push('…');
    }
    (title, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(json: &str) -> Event {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn builds_actions() {
        let ev = event(
            r#"{"event":"posted","key":"0|a.b|1|null|10","pkg":"a.b","clearable":true,"has_intent":true,
            "actions":[{"title":"Mark read","has_intent":true},
                       {"title":"No intent","has_intent":false},
                       {"title":"Reply","has_intent":true,"reply":true,"reply_label":"Answer"},
                       {"title":"Third","has_intent":true}]}"#,
        );
        let a = web_actions(&ev.actions);
        // Capped at two, skipping the one without an intent; indexes refer to Android's list.
        assert_eq!(a.len(), 2);
        assert_eq!(a[0], json!({"action": "a0", "title": "Mark read"}));
        assert_eq!(
            a[1],
            json!({"action": "a2", "title": "Reply", "type": "text", "placeholder": "Answer"})
        );
    }

    #[test]
    fn long_action_titles_are_cut() {
        let a = web_actions(&[ActionInfo {
            title: "x".repeat(100),
            has_intent: true,
            ..ActionInfo::default()
        }]);
        assert_eq!(
            a[0]["title"].as_str().unwrap().chars().count(),
            MAX_ACTION_TITLE
        );
    }

    #[test]
    fn builds_the_message() {
        let ev = event(
            r#"{"event":"posted","key":"k1","pkg":"a.b","clearable":true,"has_intent":true}"#,
        );
        let m = build_message("dev", &ev, "App", "Hello", "World");
        assert_eq!(m.app_payload["title"], "Hello");
        assert_eq!(m.hub_payload["title"], "App · Hello");
        assert_eq!(m.app_payload["tag"], "dev/k1");
        assert_eq!(m.app_payload["key"], "k1");
        assert_eq!(m.app_payload["device"], "dev");
        assert_eq!(m.app_payload["url"], "/app/dev/a.b/");
        assert_eq!(m.hub_payload["url"], "/hub/device/dev/apps/a.b");
        assert_eq!(m.app_payload["has_intent"], true);
        assert_eq!(m.app_payload["actions"], json!([]));
        let m = build_message("dev", &ev, "App", "", "World");
        assert_eq!(m.app_payload["title"], "App");
        assert_eq!(m.hub_payload["title"], "App (dev)");
    }

    #[test]
    fn notifications_gone_while_disconnected_are_found() {
        let pushed: HashMap<String, String> = [("k1", "a.b"), ("k2", "c.d")]
            .into_iter()
            .map(|(k, p)| (k.to_owned(), p.to_owned()))
            .collect();
        let mut shown: HashMap<String, (String, String)> = HashMap::new();
        shown.insert("k1".into(), (String::new(), String::new()));
        assert_eq!(
            vanished(&pushed, &shown),
            vec![("k2".to_owned(), "c.d".to_owned())]
        );
        shown.insert("k2".into(), (String::new(), String::new()));
        assert!(vanished(&pushed, &shown).is_empty());
    }

    #[test]
    fn the_payload_names_the_app_and_device() {
        let ev = event(r#"{"event":"posted","key":"k1","pkg":"a.b"}"#);
        let m = build_message("dev", &ev, "App", "T", "B");
        assert_eq!(m.app_payload["app"], "App");
        assert_eq!(m.hub_payload["device_name"], "dev");
    }

    #[test]
    fn builds_the_close_payload() {
        assert_eq!(
            close_payload("dev", "k1"),
            json!({"type": "close", "device": "dev", "key": "k1", "tag": "dev/k1"})
        );
    }
}
