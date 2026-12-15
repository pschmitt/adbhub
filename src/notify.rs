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
use serde_json::json;
use tokio::io::{AsyncBufReadExt, BufReader};
use tracing::{debug, info, warn};

use crate::helper;
use crate::push::Message;
use crate::web::AppState;

const RETRY: Duration = Duration::from_secs(5);
/// After this many failed connects, install and grant again.
const REINSTALL_AFTER: u32 = 12;
const MAX_BODY: usize = 1000;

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
    title: Option<String>,
    text: Option<String>,
    big_text: Option<String>,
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
    loop {
        if !state.push.wants_device(&id).await {
            tokio::time::sleep(RETRY).await;
            continue;
        }
        match stream_once(&state, &id, &mut ready_on).await {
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

async fn stream_once(state: &AppState, id: &str, ready_on: &mut Option<String>) -> Result<()> {
    let push = &state.push;
    let dev = state.registry.resolve(id).await?;
    let adb = state.registry.adb();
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
            "ready" => info!(device = %id, active = shown.len(), "notification stream ready"),
            "removed" => {
                shown.remove(&ev.key);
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
                let tag = format!("{id}/{}", ev.key);
                let icon = format!("/app/{id}/{}/icon.png", ev.pkg);
                let (app_title, hub_title) = if title.is_empty() {
                    (label.clone(), format!("{label} ({id})"))
                } else {
                    (title.clone(), format!("{label} · {title}"))
                };
                let msg = Message {
                    device: id.to_owned(),
                    package: ev.pkg.clone(),
                    app_payload: json!({
                        "title": app_title, "body": body, "tag": tag, "icon": icon,
                        "url": format!("/app/{id}/{}/", ev.pkg),
                    }),
                    hub_payload: json!({
                        "title": hub_title, "body": body, "tag": tag, "icon": icon,
                        "url": format!("/device/{id}/apps/{}", ev.pkg),
                    }),
                };
                push.notify(&msg).await;
            }
            _ => {}
        }
    }
    Ok(())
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
