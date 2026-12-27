mod settings;

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{StatusCode, Uri, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use rust_embed::Embed;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::process::Command;
use tokio::sync::RwLock;
use tokio_stream::wrappers::ReceiverStream;
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;
use tracing::info;

use crate::adb::{AdbDevice, DeviceRegistry};
use crate::apps::AppCatalog;
use crate::config::{Config, RbwApiConfig, RbwPinRef};
use crate::declaroid::jobs::{JobSpec, Submitted};
use crate::declaroid::{DeclaroidAction, Plan, parse_event_line, spawn_declaroid, supports_json};
use crate::push::{Push, Subscription};
use crate::scrcpy::ScrcpyOptions;

mod app_details;
mod apps_admin;
mod device_info;
pub(crate) mod device_pwa;
mod files;
mod glance;
mod install;
mod join;
mod logcat;
mod notifications;
mod pwa_icon_api;
mod scan;
mod stream;

pub use join::{CodeReply, CodeRequest};
pub use stream::StreamSlot;

#[derive(Embed)]
#[folder = "web/dist"]
// Lets `cargo check` and clippy run without building the web UI first.
#[cfg_attr(debug_assertions, allow_missing = true)]
struct WebAssets;

const LOGO_SVG: &str = include_str!("../../assets/logo.svg");
const ICON_192_PNG: &[u8] = include_bytes!("../../assets/icon-192.png");
const ICON_512_PNG: &[u8] = include_bytes!("../../assets/icon-512.png");
const ICON_MASKABLE_PNG: &[u8] = include_bytes!("../../assets/icon-maskable-512.png");

/// Service worker of the hub and of every remote app PWA: shows forwarded
/// notifications and keeps them in sync with the device. A tap sends the
/// notification's tap intent to the device and opens (or focuses) the right
/// page; action buttons run the Android action; closing the notification
/// dismisses it on the device; a `close` push (the notification went away on
/// the device) closes it here. The device calls go through the signed-in
/// API (same-origin fetch, cookie).
const SERVICE_WORKER_JS: &str = r#"self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', (e) => e.waitUntil(self.clients.claim()));
self.addEventListener('fetch', () => {});

const deviceCommand = (device, body) =>
  fetch('/api/devices/' + encodeURIComponent(device) + '/notifications/command', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  }).then(async (r) => {
    if (!r.ok) {
      let msg = r.status === 401 || r.status === 403
        ? 'you are signed out of adbhub'
        : 'adbhub could not be reached';
      try { msg = (await r.json()).error || msg; } catch (_) {}
      throw new Error(msg);
    }
  }, () => { throw new Error('adbhub could not be reached'); });

const isChromium = () => /Chrome\//.test(self.navigator.userAgent);

// Chrome insists that every push shows a notification and otherwise shows a
// generic "updated in the background" one. A close push has nothing to show,
// so Chrome gets a silent placeholder that goes away at once.
async function placeholder() {
  await self.registration.showNotification('adbhub', { tag: 'adbhub-sync', silent: true });
  const shown = await self.registration.getNotifications({ tag: 'adbhub-sync' });
  shown.forEach((n) => n.close());
}

async function closeFor(d) {
  const tag = d.tag || (d.device + '/' + d.key);
  (await self.registration.getNotifications({ tag })).forEach((n) => n.close());
  if (isChromium()) await placeholder();
}

// An installed remote app always forwards its app's notifications: when the
// browser replaces the push subscription (expired, rotated by the push
// service), subscribe again and tell the hub, even with no window open.
const appScope = self.location.pathname.match(/^\/app\/([^/]+)\/([^/]+)\/sw\.js$/);
self.addEventListener('pushsubscriptionchange', (e) => {
  if (!appScope) return;
  const device = decodeURIComponent(appScope[1]);
  const app = decodeURIComponent(appScope[2]);
  e.waitUntil((async () => {
    let key = e.oldSubscription && e.oldSubscription.options && e.oldSubscription.options.applicationServerKey;
    if (!key) {
      const r = await fetch('/api/push/vapid');
      const b64 = (await r.json()).public_key.replace(/-/g, '+').replace(/_/g, '/');
      key = Uint8Array.from(atob(b64 + '='.repeat((4 - (b64.length % 4)) % 4)), (c) => c.charCodeAt(0));
    }
    const sub = e.newSubscription ||
      (await self.registration.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: key }));
    await fetch('/api/push/subscribe', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ device, subscription: sub.toJSON(), app }),
    });
  })().catch(() => {}));
});

self.addEventListener('push', (e) => {
  let d = {};
  try { d = e.data ? e.data.json() : {}; } catch (_) { d = { body: e.data ? e.data.text() : '' }; }
  if (d.type === 'close') {
    e.waitUntil(closeFor(d));
    return;
  }
  e.waitUntil(self.registration.showNotification(d.title || 'adbhub', {
    body: d.body || '',
    tag: d.tag,
    icon: d.icon,
    actions: d.actions || [],
    data: {
      url: d.url || self.registration.scope,
      device: d.device, key: d.key, app: d.app, deviceName: d.device_name || d.device, actions: d.actions || [],
      hasIntent: !!d.has_intent, clearable: d.clearable !== false,
    },
  }));
});

async function openPage(data) {
  const url = new URL(data.url || self.registration.scope, self.location.origin).href;
  const wins = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
  for (const c of wins) {
    if (!c.url.startsWith(self.registration.scope)) continue;
    const focused = await c.focus();
    if (c.url !== url && 'navigate' in focused) await focused.navigate(url);
    return;
  }
  await self.clients.openWindow(url);
}

// Plain language: what could not be done, to which app on which device, and
// why. Only shown when the user has to know (the hub already handled a
// vanished notification by opening the app).
async function fail(what, data, err) {
  const where = (data.app ? ' ' + data.app : ' the app') + (data.deviceName ? ' on ' + data.deviceName : '');
  const why = String(err && err.message || err);
  await self.registration.showNotification("Couldn't " + what + where, {
    body: why.charAt(0).toUpperCase() + why.slice(1) + '.',
    tag: 'adbhub-error',
  });
}

self.addEventListener('notificationclick', (e) => {
  e.notification.close();
  const data = e.notification.data || {};
  e.waitUntil((async () => {
    const m = /^a(\d+)$/.exec(e.action || '');
    if (m && data.device && data.key) {
      const index = Number(m[1]);
      const def = (data.actions || []).find((x) => x.action === e.action);
      // An inline reply needs a browser that returns the typed text; without
      // it the reply button just opens the page.
      let action = { cmd: 'action', key: data.key, index };
      if (typeof e.reply === 'string' && e.reply !== '') {
        action = { cmd: 'reply', key: data.key, index, text: e.reply };
      } else if (def && def.type === 'text') {
        await openPage(data);
        return;
      }
      try { await deviceCommand(data.device, action); } catch (err) { await fail(action.cmd === 'reply' ? 'send your reply in' : 'run that action in', data, err); }
      return;
    }
    if (data.device && data.key && data.hasIntent) {
      deviceCommand(data.device, { cmd: 'open', key: data.key }).catch((err) => fail('open', data, err));
    }
    await openPage(data);
  })());
});

// Only user dismissals fire this (close() from code does not), so there is no echo.
self.addEventListener('notificationclose', (e) => {
  const data = e.notification.data || {};
  if (!data.device || !data.key || !data.clearable) return;
  e.waitUntil(deviceCommand(data.device, { cmd: 'dismiss', key: data.key }).catch(() => {}));
});
"#;

#[derive(Debug, Clone, Serialize)]
pub struct QrPairSession {
    pub id: String,
    pub name: String,
    pub password: String,
    pub qr_payload: String,
    pub status: String,
    pub message: String,
    pub target: Option<String>,
}

pub struct AppState {
    pub config: Config,
    pub registry: Arc<DeviceRegistry>,
    pub apps: AppCatalog,
    /// Declaroid applies running (or recently finished) in the background.
    pub declaroid_jobs: crate::declaroid::jobs::DeclaroidJobs,
    /// Uploaded APKs and bundles waiting to be installed.
    pub staging: crate::apk::stage::Stage,
    pub qr_sessions: RwLock<HashMap<String, QrPairSession>>,
    pub push: Arc<Push>,
    /// Network scan; `None` when switched off (`scan.enable`).
    pub scan: Option<Arc<crate::scan::hub::ScanHub>>,
    /// One scrcpy stream per device (older devices cannot run two
    /// encoders), shared by all its viewers.
    pub streams: std::sync::Mutex<HashMap<String, Arc<StreamSlot>>>,
    /// Who keeps which device awake, and the settings to restore.
    pub keep_awake: Arc<crate::keepawake::KeepAwake>,
    /// Unmutes the device for streams with audio and puts the mute back.
    pub unmute: Arc<crate::unmute::Unmute>,
    /// What each device's notification view hides.
    pub hidden: crate::hidden::HiddenStore,
    /// Phones that joined with the helper app.
    pub joins: Arc<crate::join::JoinHub>,
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        // Health & device API
        .route("/api/health", get(health))
        // Notification forwarding (Web Push)
        .route("/api/push/vapid", get(push_vapid))
        .route("/api/push/subscribe", post(push_subscribe))
        .route("/api/push/unsubscribe", post(push_unsubscribe))
        .route("/api/push/status", post(push_status))
        .route("/api/push/test", post(push_test))
        .route("/api/devices", get(list_devices))
        .route("/api/cluster", get(cluster_status))
        .route("/api/devices/{id}/reconnect", post(reconnect_device))
        .route("/api/devices/{id}/disconnect", post(disconnect_device))
        .route("/api/devices/{id}/transport", post(select_device_transport))
        .route(
            "/api/devices/{id}/commands/{cmd_id}",
            post(run_device_command),
        )
        .route("/api/devices/{id}/info", get(device_info::device_info))
        .route("/api/devices/{id}/glance", get(glance::device_glance))
        .route("/api/devices/{id}/logcat", get(logcat::stream))
        .route("/api/devices/{id}/logcat/download", get(logcat::download))
        .route("/api/devices/{id}/logcat/clear", post(logcat::clear))
        .route(
            "/api/devices/{id}/logcat/foreground",
            get(logcat::foreground),
        )
        .route("/api/devices/{id}/files", get(files::list))
        .route("/api/devices/{id}/files/roots", get(files::roots))
        .route("/api/devices/{id}/files/download", get(files::download))
        .route("/api/devices/{id}/files/thumb", get(files::thumb))
        .route("/api/devices/{id}/files/upload", post(files::upload))
        .route("/api/devices/{id}/files/mkdir", post(files::mkdir))
        .route("/api/devices/{id}/files/rename", post(files::rename))
        .route("/api/devices/{id}/files/delete", post(files::delete))
        .route("/api/devices/{id}/storage", get(files::storage))
        .route("/api/files/copy", post(files::copy))
        .route(
            "/api/devices/{id}/screenshot",
            get(glance::device_screenshot),
        )
        .route("/api/devices/{id}/lastshot", get(glance::device_lastshot))
        .route("/api/devices/{id}/lock-state", get(device_lock_state))
        .route("/api/devices/{id}/unlock", post(unlock_device))
        .route("/api/devices/{id}/key", post(press_keys))
        .route("/api/devices/{id}/volume", get(get_volume).post(set_volume))
        .route("/api/devices/{id}/apps", get(list_apps))
        .route("/api/devices/{id}/apps/generation", get(apps_generation))
        .route(
            "/api/devices/{id}/apps/actions",
            post(apps_admin::app_actions),
        )
        .route("/api/devices/{id}/apps/jobs", get(apps_admin::app_jobs))
        .route("/api/apps/jobs", get(apps_admin::app_jobs_all))
        .route("/api/apps/jobs/{job}", get(apps_admin::app_job))
        .route(
            "/api/devices/{id}/apps/inventory",
            get(apps_admin::app_inventory),
        )
        .route("/api/devices/{id}/install", post(install::install))
        .route("/api/apk/inspect", post(install::inspect))
        .route("/api/apk/inspect/{token}", delete(install::discard))
        .route("/api/apk/plan", get(install::plan))
        .route("/api/devices/{id}/apps/{pkg}/icon.png", get(app_icon))
        .route(
            "/api/devices/{id}/pwa-icon",
            get(pwa_icon_api::device_get).put(pwa_icon_api::device_put),
        )
        .route(
            "/api/devices/{id}/pwa-icon/image",
            post(pwa_icon_api::device_upload)
                .delete(pwa_icon_api::device_reset)
                .layer(DefaultBodyLimit::max(crate::pwa_icon::MAX_UPLOAD + 1024)),
        )
        .route(
            "/api/devices/{id}/apps/{pkg}/pwa-icon",
            get(pwa_icon_api::app_get).put(pwa_icon_api::app_put),
        )
        .route(
            "/api/devices/{id}/apps/{pkg}/pwa-icon/image",
            post(pwa_icon_api::app_upload)
                .delete(pwa_icon_api::app_reset)
                .layer(DefaultBodyLimit::max(crate::pwa_icon::MAX_UPLOAD + 1024)),
        )
        .route(
            "/api/devices/{id}/apps/{pkg}/details",
            get(app_details::app_details),
        )
        // Ad-hoc ADB connect / disconnect / pairing (code & QR)
        .route("/api/adb/connect", post(adb_connect))
        .route("/api/adb/disconnect", post(adb_disconnect))
        .route("/api/adb/pair", post(adb_pair))
        .route("/api/adb/pair/qr", post(adb_pair_qr_start))
        .route("/api/adb/pair/qr/{id}", get(adb_pair_qr_status))
        // Declaroid SSE endpoints
        .route("/api/devices/{id}/declaroid/diff", get(declaroid_diff))
        .route(
            "/api/devices/{id}/declaroid/modules",
            get(declaroid_modules),
        )
        .route("/api/devices/{id}/declaroid/apply", post(declaroid_apply))
        .route("/api/devices/{id}/declaroid/jobs", get(declaroid_jobs))
        .route("/api/declaroid/jobs", get(declaroid_jobs_all))
        .route("/api/declaroid/jobs/{job}", get(declaroid_job))
        .route(
            "/api/declaroid/jobs/{job}/stream",
            get(declaroid_job_stream),
        )
        .route("/api/devices/{id}/declaroid/plan", get(declaroid_plan))
        .route(
            "/api/devices/{id}/declaroid/icon/{file}",
            get(declaroid_icon),
        )
        .route("/api/devices/{id}/declaroid/meta", get(declaroid_meta))
        .route(
            "/api/devices/{id}/declaroid/app/{pkg}",
            get(declaroid_app_detail),
        )
        .merge(settings::routes())
        .merge(notifications::routes())
        .merge(scan::routes())
        .merge(join::routes())
        // WebSockets
        .route("/api/ws/events", get(ws_events))
        .route("/api/ws/scrcpy/{id}", get(ws_scrcpy))
        .route("/api/ws/shell/{id}", get(ws_shell))
        // Root PWA assets
        .route("/manifest.webmanifest", get(root_manifest))
        .route("/sw.js", get(root_sw))
        .route("/icon.svg", get(root_icon_svg))
        .route("/icon-192.png", get(|| async { png(ICON_192_PNG) }))
        .route("/icon-512.png", get(|| async { png(ICON_512_PNG) }))
        .route(
            "/icon-maskable-512.png",
            get(|| async { png(ICON_MASKABLE_PNG) }),
        )
        // Per-remote-app PWA / WebAPK routes
        .route("/app/{device}/{pkg}", get(remote_app_index))
        .route("/app/{device}/{pkg}/", get(remote_app_index))
        .route(
            "/app/{device}/{pkg}/manifest.webmanifest",
            get(remote_app_manifest),
        )
        .route("/app/{device}/{pkg}/icon.png", get(remote_app_icon))
        .route("/app/{device}/{pkg}/sw.js", get(remote_app_sw))
        // A whole device as an app: scope /dev/<device>/
        .route("/dev/{device}", get(device_pwa::index_handler))
        .route("/dev/{device}/", get(device_pwa::index_handler))
        .route(
            "/dev/{device}/manifest.webmanifest",
            get(device_pwa::manifest_handler),
        )
        .route("/dev/{device}/icon.png", get(device_pwa::icon_handler))
        .route("/dev/{device}/sw.js", get(device_pwa::sw_handler))
        .route("/dev/{device}/{*rest}", get(device_pwa::rest_handler))
        // The dashboard moved under /hub (see root_manifest): old links redirect.
        .route("/", get(to_hub))
        .route("/dashboard", get(to_hub))
        .route("/files", get(to_hub))
        .route("/files/{*rest}", get(to_hub))
        .route("/device/{*rest}", get(to_hub))
        // Embedded SPA fallback
        .fallback(serve_spa)
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

#[derive(Deserialize)]
struct BrowserSubscription {
    endpoint: String,
    keys: BrowserKeys,
}

#[derive(Deserialize)]
struct BrowserKeys {
    p256dh: String,
    auth: String,
}

#[derive(Deserialize)]
struct PushSubscribeReq {
    device: String,
    subscription: BrowserSubscription,
    /// A remote app's PWA: forward only this package.
    app: Option<String>,
    #[serde(default)]
    all: bool,
    #[serde(default)]
    packages: Vec<String>,
}

#[derive(Deserialize)]
struct PushTarget {
    device: String,
    endpoint: String,
}

async fn push_vapid(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(json!({ "public_key": state.push.public_key() }))
}

async fn push_subscribe(
    State(state): State<Arc<AppState>>,
    Json(req): Json<PushSubscribeReq>,
) -> Response {
    if req.device != crate::scan::hub::PUSH_DEVICE
        && !state.config.devices.contains_key(&req.device)
    {
        return (StatusCode::NOT_FOUND, "unknown device").into_response();
    }
    let sub = Subscription {
        device: req.device,
        endpoint: req.subscription.endpoint,
        p256dh: req.subscription.keys.p256dh,
        auth: req.subscription.keys.auth,
        app: req.app,
        all: req.all,
        packages: req.packages,
    };
    match state.push.subscribe(sub).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, format!("{e:#}")).into_response(),
    }
}

async fn push_unsubscribe(
    State(state): State<Arc<AppState>>,
    Json(req): Json<PushTarget>,
) -> Response {
    match state.push.unsubscribe(&req.endpoint, &req.device).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")).into_response(),
    }
}

async fn push_status(
    State(state): State<Arc<AppState>>,
    Json(req): Json<PushTarget>,
) -> impl IntoResponse {
    match state.push.get(&req.endpoint, &req.device).await {
        Some(sub) => Json(json!({
            "subscribed": true,
            "app": sub.app,
            "all": sub.all,
            "packages": sub.packages,
        })),
        None => Json(json!({ "subscribed": false })),
    }
}

/// Sends a test notification to this browser's subscription for a device.
async fn push_test(State(state): State<Arc<AppState>>, Json(req): Json<PushTarget>) -> Response {
    let Some(sub) = state.push.get(&req.endpoint, &req.device).await else {
        return (StatusCode::NOT_FOUND, "not subscribed").into_response();
    };
    let payload = json!({
        "title": format!("adbhub ({})", req.device),
        "body": "Notifications from this device will show up like this.",
        "tag": format!("{}/test", req.device),
        "icon": "/icon.svg",
    });
    match state.push.send_one(&sub, &payload).await {
        Ok(status) if (200..300).contains(&status) => StatusCode::NO_CONTENT.into_response(),
        Ok(status) => (
            StatusCode::BAD_GATEWAY,
            format!("the push service answered {status}"),
        )
            .into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, format!("{e:#}")).into_response(),
    }
}

async fn health() -> impl IntoResponse {
    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn list_devices(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let devices = state.registry.snapshot().await;
    Json(devices)
}

/// GET /api/cluster: the nodes of this hub, whether they are connected, since
/// when, the route they use (as reported by the node) and their remote address.
async fn cluster_status(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(state.registry.cluster())
}

async fn reconnect_device(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let Some(cfg) = state.config.devices.get(&id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("unknown configured device: {id}") })),
        )
            .into_response();
    };
    let Some(adb) = state.registry.adb_server(cfg.server.as_deref()) else {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "the device's cluster peer is not configured" })),
        )
            .into_response();
    };
    let mut results = Vec::new();
    for target in &cfg.connect {
        match adb.connect(target).await {
            Ok(msg) => results.push(json!({ "target": target, "ok": true, "message": msg.trim() })),
            Err(err) => {
                results.push(json!({ "target": target, "ok": false, "message": err.to_string() }))
            }
        }
    }
    let _ = state.registry.refresh_once().await;
    Json(json!({ "device": id, "results": results })).into_response()
}

/// `adb disconnect` of the network serial the device is on, on the adb server
/// that holds it (the hub's or a cluster node's). A USB device has nothing to
/// disconnect.
async fn disconnect_device(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let dev = match state.registry.resolve(&id).await {
        Ok(d) => d,
        Err(err) => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "ok": false, "error": err.to_string() })),
            )
                .into_response();
        }
    };
    if dev.transport_kind() != "tcp" {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "the device is not on a network connection" })),
        )
            .into_response();
    }
    let adb = match target_server(&state, dev.server.as_deref()) {
        Ok(a) => a,
        Err(resp) => return resp,
    };
    // Last will: one more picture while the connection still works.
    glance::capture_last_will(&state, &dev, &id).await;
    match adb.disconnect(&dev.serial).await {
        Ok(msg) => {
            let _ = state.registry.refresh_once().await;
            Json(json!({ "ok": true, "message": msg.trim() })).into_response()
        }
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct TransportRequest {
    transport: String,
}

async fn select_device_transport(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<TransportRequest>,
) -> Response {
    let t = req.transport.trim().to_lowercase();
    if !matches!(t.as_str(), "usb" | "tcp" | "tunnel") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "transport must be usb, tcp, or tunnel" })),
        )
            .into_response();
    }
    let devices = state.registry.set_preferred_transport(&id, t).await;
    Json(json!({ "ok": true, "devices": devices })).into_response()
}

async fn run_device_command(
    State(state): State<Arc<AppState>>,
    Path((id, cmd_id)): Path<(String, String)>,
) -> Response {
    let Some(dev) = state.config.devices.get(&id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": format!("unknown device: {id}") })),
        )
            .into_response();
    };
    let Some(cmd) = dev.commands.get(&cmd_id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": format!("unknown command: {cmd_id}") })),
        )
            .into_response();
    };

    info!(device = %id, command = %cmd_id, "executing custom device command");
    match Command::new("/bin/sh")
        .args(["-lc", &cmd.exec])
        .output()
        .await
    {
        Ok(out) => {
            let _ = state.registry.refresh_once().await;
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            Json(json!({
                "ok": out.status.success(),
                "code": out.status.code(),
                "stdout": stdout,
                "stderr": stderr,
            }))
            .into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn device_lock_state(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let dev = match state.registry.resolve(&id).await {
        Ok(d) => d,
        Err(err) => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": err.to_string() })),
            )
                .into_response();
        }
    };
    let can_unlock = state
        .config
        .devices
        .get(&id)
        .is_some_and(|d| d.rbw_pin.is_some() || d.pin_command.is_some());
    let confirm_unlock = confirm_of(&state, &id).await.unlock;
    match state.registry.adb_for(&dev).lock_state(&dev.serial).await {
        Ok((locked, screen_on)) => Json(json!({
            "locked": locked,
            "screen_on": screen_on,
            "can_unlock": can_unlock,
            "confirm_unlock": confirm_unlock,
        }))
        .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct KeyRequest {
    /// Key names (see `keycodes::KEYS`), pressed in order.
    keys: Vec<String>,
    /// The user said yes to the device's `confirm.connect` question.
    #[serde(default)]
    confirmed: bool,
}

/// Press device keys (home, back, power, volume, ...) with `input keyevent`. A
/// device with `confirm.connect` (a TV by default) wants `confirmed` for the keys
/// that turn its screen on.
async fn press_keys(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<KeyRequest>,
) -> Response {
    let keys = match crate::keycodes::resolve(&req.keys) {
        Ok(keys) if !keys.is_empty() => keys,
        Ok(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": "no key given" })),
            )
                .into_response();
        }
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": error })),
            )
                .into_response();
        }
    };
    let dev = match state.registry.resolve(&id).await {
        Ok(d) => d,
        Err(err) => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "ok": false, "error": err.to_string() })),
            )
                .into_response();
        }
    };
    let needs = confirm_of(&state, &id).await.connect && crate::keycodes::wakes(&keys);
    let confirmed = if req.confirmed { Some("1") } else { None };
    if let Err(message) = connect_gate(needs, &id, confirmed) {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "ok": false, "error": message, "confirm": "connect" })),
        )
            .into_response();
    }
    let cmd = crate::keycodes::command(&keys);
    match state.registry.adb_for(&dev).shell(&dev.serial, &cmd).await {
        Ok(out) => Json(json!({ "ok": true, "output": out.trim() })).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

/// The device's media volume: level, range and mute state.
async fn get_volume(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    volume_reply(&state, &id, None).await
}

#[derive(Deserialize)]
struct VolumeRequest {
    /// A new level (clamped to the device's range).
    level: Option<u32>,
    /// Mute or unmute.
    muted: Option<bool>,
}

/// Sets the media level and/or the mute state; answers with the new volume.
async fn set_volume(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<VolumeRequest>,
) -> Response {
    volume_reply(&state, &id, Some(req)).await
}

async fn volume_reply(state: &Arc<AppState>, id: &str, req: Option<VolumeRequest>) -> Response {
    let dev = match state.registry.resolve(id).await {
        Ok(d) => d,
        Err(err) => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "ok": false, "error": err.to_string() })),
            )
                .into_response();
        }
    };
    let adb = state.registry.adb_for(&dev);
    let result = async {
        let mut volume = crate::volume::get(adb, &dev.serial).await?;
        if let Some(req) = req {
            if let Some(level) = req.level {
                volume = crate::volume::set_level(adb, &dev.serial, level).await?;
            }
            if let Some(muted) = req.muted {
                volume = crate::volume::set_muted(adb, &dev.serial, muted).await?;
            }
        }
        anyhow::Ok(volume)
    }
    .await;
    match result {
        Ok(v) => Json(json!({
            "ok": true,
            "level": v.level,
            "max": v.max,
            "muted": v.muted,
            "percent": v.percent(),
        }))
        .into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": format!("{err:#}") })),
        )
            .into_response(),
    }
}

async fn unlock_device(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let dev = match state.registry.resolve(&id).await {
        Ok(d) => d,
        Err(err) => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "ok": false, "error": err.to_string() })),
            )
                .into_response();
        }
    };
    let Some(dev_cfg) = state.config.devices.get(&id) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "device not configured for unlock" })),
        )
            .into_response();
    };

    let pin = if let (Some(api_cfg), Some(pin_ref)) = (&state.config.rbw_api, &dev_cfg.rbw_pin) {
        match fetch_rbw_pin(api_cfg, pin_ref).await {
            Ok(p) => p,
            Err(err) => {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "ok": false, "error": err })),
                )
                    .into_response();
            }
        }
    } else if let Some(pin_cmd) = dev_cfg.pin_command.as_deref() {
        let out = match Command::new("/bin/sh")
            .args(["-lc", pin_cmd])
            .output()
            .await
        {
            Ok(o) if o.status.success() => o,
            Ok(o) => {
                let stderr = String::from_utf8_lossy(&o.stderr).trim().to_owned();
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({
                        "ok": false,
                        "error": if stderr.is_empty() { "pin_command failed".to_owned() } else { stderr },
                    })),
                )
                    .into_response();
            }
            Err(err) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false, "error": err.to_string() })),
                )
                    .into_response();
            }
        };
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    } else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "no rbw_pin or pin_command configured for this device" })),
        )
            .into_response();
    };
    if pin.is_empty() {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": "pin_command returned empty output" })),
        )
            .into_response();
    }

    if let Err(err) = state
        .registry
        .adb_for(&dev)
        .unlock_with_pin(&dev.serial, &pin)
        .await
    {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response();
    }

    // The keyguard takes a moment to go away after the PIN: poll for up to
    // ~3 s instead of reporting a lock screen that is on its way out.
    let mut state_now = (false, true);
    for _ in 0..8 {
        tokio::time::sleep(Duration::from_millis(400)).await;
        state_now = state
            .registry
            .adb_for(&dev)
            .lock_state(&dev.serial)
            .await
            .unwrap_or((false, true));
        if !state_now.0 {
            break;
        }
    }
    let (locked, screen_on) = state_now;
    Json(json!({ "ok": true, "locked": locked, "screen_on": screen_on })).into_response()
}

async fn fetch_rbw_pin(api: &RbwApiConfig, pin_ref: &RbwPinRef) -> Result<String, String> {
    let ca_pem = tokio::fs::read(&api.ca_cert)
        .await
        .map_err(|e| format!("reading rbw CA cert: {e}"))?;
    let cert_pem = tokio::fs::read(&api.client_cert)
        .await
        .map_err(|e| format!("reading rbw client cert: {e}"))?;
    let key_pem = tokio::fs::read(&api.client_key)
        .await
        .map_err(|e| format!("reading rbw client key: {e}"))?;

    let mut combined = cert_pem;
    if !combined.ends_with(b"\n") {
        combined.push(b'\n');
    }
    combined.extend_from_slice(&key_pem);

    let ca =
        reqwest::Certificate::from_pem(&ca_pem).map_err(|e| format!("parsing rbw CA cert: {e}"))?;
    let identity = reqwest::Identity::from_pem(&combined)
        .map_err(|e| format!("parsing rbw client identity: {e}"))?;

    let client = reqwest::Client::builder()
        .add_root_certificate(ca)
        .identity(identity)
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| format!("building rbw mTLS client: {e}"))?;

    let base = api.url.trim_end_matches('/');
    let url = format!(
        "{base}/v1/items/{}/fields/{}",
        pin_ref.item_id, pin_ref.field
    );
    let mut req = client.get(&url);
    if let Some(acct) = pin_ref.account.as_deref().or(api.account.as_deref()) {
        req = req.header("X-Rbw-Account", acct);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("rbw API request failed: {e}"))?;

    if resp.status() == reqwest::StatusCode::LOCKED {
        return Err("rbw vault is locked — unlock rbw first".to_owned());
    }
    if !resp.status().is_success() {
        return Err(format!("rbw API returned HTTP {}", resp.status()));
    }

    #[derive(Deserialize)]
    struct FieldResp {
        value: Option<String>,
    }
    let body: FieldResp = resp
        .json()
        .await
        .map_err(|e| format!("decoding rbw API response: {e}"))?;
    body.value
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| "rbw field value is empty".to_owned())
}

#[derive(Deserialize)]
struct TargetRequest {
    target: String,
    /// Cluster peer whose adb server acts (default: the local one).
    #[serde(default)]
    server: Option<String>,
}

/// The adb server a connect/disconnect/pair request is meant for.
fn target_server<'a>(
    state: &'a AppState,
    server: Option<&str>,
) -> Result<&'a crate::adb::AdbClient, Response> {
    let server = server
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "local");
    state.registry.adb_server(server).ok_or_else(|| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "unknown cluster peer" })),
        )
            .into_response()
    })
}

async fn adb_connect(
    State(state): State<Arc<AppState>>,
    Json(req): Json<TargetRequest>,
) -> Response {
    let target = req.target.trim();
    if target.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "target is required" })),
        )
            .into_response();
    }
    let adb = match target_server(&state, req.server.as_deref()) {
        Ok(a) => a,
        Err(resp) => return resp,
    };
    match adb.connect(target).await {
        Ok(msg) => {
            let _ = state.registry.refresh_once().await;
            Json(json!({ "ok": true, "message": msg.trim() })).into_response()
        }
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn adb_disconnect(
    State(state): State<Arc<AppState>>,
    Json(req): Json<TargetRequest>,
) -> Response {
    let target = req.target.trim();
    let adb = match target_server(&state, req.server.as_deref()) {
        Ok(a) => a,
        Err(resp) => return resp,
    };
    match adb.disconnect(target).await {
        Ok(msg) => {
            let _ = state.registry.refresh_once().await;
            Json(json!({ "ok": true, "message": msg.trim() })).into_response()
        }
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct PairRequest {
    target: String,
    code: String,
    #[serde(default)]
    server: Option<String>,
}

async fn adb_pair(State(state): State<Arc<AppState>>, Json(req): Json<PairRequest>) -> Response {
    let target = req.target.trim();
    let code = req.code.trim();
    if target.is_empty() || code.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "target and pairing code are required" })),
        )
            .into_response();
    }
    let adb = match target_server(&state, req.server.as_deref()) {
        Ok(a) => a,
        Err(resp) => return resp,
    };
    match adb.pair(target, code).await {
        Ok(msg) => {
            let _ = state.registry.refresh_once().await;
            Json(json!({ "ok": true, "message": msg.trim() })).into_response()
        }
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn adb_pair_qr_start(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let id = format!("{:08x}", rand::random::<u32>());
    let name = format!("adbhub-{id}");
    let password = format!("{:012x}", rand::random::<u64>() & 0xFFFF_FFFF_FFFF);
    let qr_payload = format!("WIFI:T:ADB;S:{name};P:{password};;");

    let session = QrPairSession {
        id: id.clone(),
        name: name.clone(),
        password: password.clone(),
        qr_payload,
        status: "waiting".to_owned(),
        message: "Scan this QR code in Android Wireless Debugging -> Pair device with QR code."
            .to_owned(),
        target: None,
    };

    state
        .qr_sessions
        .write()
        .await
        .insert(id.clone(), session.clone());

    let state_bg = Arc::clone(&state);
    tokio::spawn(async move {
        run_qr_pair_watcher(state_bg, id, name, password).await;
    });

    Json(session)
}

async fn adb_pair_qr_status(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let sessions = state.qr_sessions.read().await;
    match sessions.get(&id) {
        Some(s) => Json(s.clone()).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "pairing session not found" })),
        )
            .into_response(),
    }
}

async fn run_qr_pair_watcher(state: Arc<AppState>, id: String, name: String, password: String) {
    // Poll avahi-browse for up to 120 seconds for `_adb-tls-pairing._tcp` matching `name`.
    for _ in 0..60 {
        if let Some((ip, port)) =
            crate::mdns::find(crate::mdns::ADB_PAIRING, Some(&name), None).await
        {
            let target = format!("{ip}:{port}");
            info!(%id, %target, "discovered QR pairing target via mDNS");
            match state.registry.adb().pair(&target, &password).await {
                Ok(msg) => {
                    // Try to discover and auto-connect `_adb-tls-connect._tcp` on the same IP
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    let mut final_status = "paired".to_owned();
                    let mut final_msg = msg.trim().to_owned();
                    let mut final_target = target;

                    if let Some((cip, cport)) =
                        crate::mdns::find(crate::mdns::ADB_CONNECT, None, Some(&ip)).await
                    {
                        let conn_target = format!("{cip}:{cport}");
                        if let Ok(cmsg) = state.registry.adb().connect(&conn_target).await {
                            final_status = "connected".to_owned();
                            final_msg = format!("{final_msg}; {}", cmsg.trim());
                            final_target = conn_target;
                        }
                    }

                    let _ = state.registry.refresh_once().await;
                    if let Some(s) = state.qr_sessions.write().await.get_mut(&id) {
                        s.status = final_status;
                        s.message = final_msg;
                        s.target = Some(final_target);
                    }
                    return;
                }
                Err(err) => {
                    if let Some(s) = state.qr_sessions.write().await.get_mut(&id) {
                        s.status = "error".to_owned();
                        s.message = format!("Pairing failed: {err}");
                        s.target = Some(target);
                    }
                    return;
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }

    if let Some(s) = state.qr_sessions.write().await.get_mut(&id)
        && s.status == "waiting"
    {
        s.status = "expired".to_owned();
        s.message = "QR pairing timed out. Generate a new QR code to try again.".to_owned();
    }
}

#[derive(Deserialize)]
struct AppsQuery {
    refresh: Option<bool>,
}

async fn list_apps(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<AppsQuery>,
) -> Response {
    let dev = match state.registry.resolve(&id).await {
        Ok(d) => d,
        Err(err) => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": err.to_string() })),
            )
                .into_response();
        }
    };
    match state
        .apps
        .list_apps(
            state.registry.adb_for(&dev),
            &id,
            &dev.serial,
            q.refresh.unwrap_or(false),
        )
        .await
    {
        Ok(mut apps) => {
            state
                .apps
                .mark_private(state.registry.adb_for(&dev), &id, &dev.serial, &mut apps)
                .await;
            state
                .apps
                .mark_system(state.registry.adb_for(&dev), &dev.serial, &mut apps)
                .await;
            Json(apps).into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

/// How often the app list of the device changed since the hub started: what
/// the TUI polls to reload its list when it did (the web UI gets an event).
async fn apps_generation(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    Json(json!({ "generation": state.apps.generation(&id) })).into_response()
}

#[derive(Deserialize)]
struct IconQuery {
    badge: Option<bool>,
}

async fn app_icon(
    State(state): State<Arc<AppState>>,
    Path((id, pkg)): Path<(String, String)>,
    Query(q): Query<IconQuery>,
) -> Response {
    let badge = q.badge.unwrap_or(false);
    match state.apps.get_icon_png(&id, &pkg, badge).await {
        Ok((png, real)) => {
            if !real {
                heal_icons(&state, &id, &pkg);
            }
            icon_response(png, real)
        }
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
}

#[derive(Deserialize, Default)]
struct DeclaroidDiffQuery {
    full: Option<bool>,
    /// Stream declaroid's JSON Lines events instead of plain text.
    json: Option<bool>,
}

async fn declaroid_diff(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<DeclaroidDiffQuery>,
) -> Response {
    run_declaroid_sse(
        state,
        id,
        DeclaroidAction::Diff {
            // The packages `apply --enforce` would remove are part of every
            // plan; `full=false` is only for callers that want to skip them.
            full: q.full.unwrap_or(true),
        },
        q.json.unwrap_or(false),
    )
    .await
}

#[derive(Deserialize, Default)]
struct DeclaroidJsonQuery {
    json: Option<bool>,
}

async fn declaroid_modules(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<DeclaroidJsonQuery>,
) -> Response {
    run_declaroid_sse(state, id, DeclaroidAction::Modules, q.json.unwrap_or(false)).await
}

#[derive(Deserialize, Default)]
struct DeclaroidApplyQuery {
    /// Removed: "enforce everything" cannot be previewed. Sending it is an error.
    enforce: Option<bool>,
}

#[derive(Deserialize, Default)]
struct DeclaroidApplyBody {
    /// The packages the user confirmed for removal (the plan's enforce set).
    /// Empty or absent: apply installs/updates only and removes nothing.
    #[serde(default)]
    enforce_only: Vec<String>,
    /// Run just these parts (`install`, `update`, `remove`, `enforce`); absent:
    /// the whole apply. `enforce` needs `enforce_only`.
    #[serde(default)]
    only: Vec<String>,
    /// Restrict the run to these packages (a subset of the plan).
    #[serde(default)]
    packages: Vec<String>,
    /// The packages the client expects the run to touch: they show as waiting
    /// until declaroid reaches them.
    #[serde(default)]
    expected: Vec<String>,
}

/// POST /api/devices/{id}/declaroid/apply: apply the config. Apps that are not
/// in the config are removed only if listed in the body's `enforce_only` (and
/// declaroid then still checks each is currently unconfigured); a config's own
/// `enforce: true` is overridden.
async fn declaroid_apply(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<DeclaroidApplyQuery>,
    body: Option<Json<DeclaroidApplyBody>>,
) -> Response {
    let bad =
        |msg: String| (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response();
    if q.enforce.unwrap_or(false) {
        return bad(
            "enforce=true is not supported: send the confirmed packages as enforce_only".into(),
        );
    }
    let body = body.map(|b| b.0).unwrap_or_default();
    let mut enforce_only = body.enforce_only;
    let mut packages = body.packages;
    let mut only = body.only;
    for list in [&mut enforce_only, &mut packages] {
        list.sort();
        list.dedup();
        if let Some(p) = list.iter().find(|p| !crate::declaroid::valid_package_id(p)) {
            return bad(format!("invalid package id: {p}"));
        }
        if let Some(p) = list.iter().find(|p| crate::declaroid::is_protected_pkg(p)) {
            return bad(format!("{p} is adbhub's own helper and is never touched"));
        }
    }
    only.sort();
    only.dedup();
    if let Some(k) = only
        .iter()
        .find(|k| !crate::declaroid::APPLY_PARTS.contains(&k.as_str()))
    {
        return bad(format!("unknown part: {k}"));
    }
    if only.iter().any(|k| k == "enforce") && enforce_only.is_empty() {
        return bad("the enforce part needs enforce_only: the packages to remove".into());
    }
    if !crate::declaroid::supports_safe_enforce(&state.config.declaroid_bin).await {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": "the installed declaroid is too old (needs --enforce-only and --no-enforce); update it" })),
        )
            .into_response();
    }
    if let Some(p) = body
        .expected
        .iter()
        .find(|p| !crate::declaroid::valid_package_id(p))
    {
        return bad(format!("invalid package id: {p}"));
    }
    let (serial, cfg_path, adb_socket) = match declaroid_target(&state, &id).await {
        Ok(t) => t,
        Err(resp) => return resp,
    };
    let spec = JobSpec {
        only: only.clone(),
        packages: packages.clone(),
        enforce_only: enforce_only.clone(),
    };
    match state.declaroid_jobs.submit(&id, spec, &body.expected) {
        Submitted::Fresh(job) => {
            tokio::spawn(run_declaroid_job(
                state.clone(),
                job.clone(),
                (serial, cfg_path, adb_socket),
                DeclaroidAction::Apply {
                    enforce_only,
                    only,
                    packages,
                },
            ));
            (StatusCode::ACCEPTED, Json(job)).into_response()
        }
        Submitted::Joined(job) => (StatusCode::ACCEPTED, Json(job)).into_response(),
        Submitted::Busy(job) => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "another declaroid run is going on this device",
                "job": job,
            })),
        )
            .into_response(),
    }
}

/// Runs a declaroid job to its end, whoever is watching.
async fn run_declaroid_job(
    state: Arc<AppState>,
    job: crate::declaroid::jobs::JobView,
    (serial, cfg_path, adb_socket): DeclaroidTarget,
    action: DeclaroidAction,
) {
    let bin = &state.config.declaroid_bin;
    let json = supports_json(bin).await;
    let jobs = &state.declaroid_jobs;
    let mode = format!("__MODE__:{}", if json { "json" } else { "text" });
    jobs.push_line(&job.id, &mode);
    match spawn_declaroid(
        bin,
        cfg_path.as_deref(),
        &serial,
        adb_socket.as_deref(),
        action,
        json,
    ) {
        Ok(mut rx) => {
            while let Some(line) = rx.recv().await {
                jobs.push_line(&job.id, &line);
            }
            // The channel closing without an exit line ends the job as well.
            if jobs.get(&job.id).is_some_and(|j| !j.done) {
                jobs.fail(&job.id, "declaroid ended without an exit status");
            }
        }
        Err(err) => jobs.fail(&job.id, &err.to_string()),
    }
    // The device's apps changed: the hub's list is stale.
    state.apps.invalidate(&job.device).await;
}

/// `GET /api/devices/{id}/declaroid/jobs`: running and recent runs of a device.
async fn declaroid_jobs(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    Json(state.declaroid_jobs.list(Some(&id))).into_response()
}

/// `GET /api/declaroid/jobs`: running and recent runs of all devices.
async fn declaroid_jobs_all(State(state): State<Arc<AppState>>) -> Response {
    Json(state.declaroid_jobs.list(None)).into_response()
}

/// `GET /api/declaroid/jobs/{job}`: one run.
async fn declaroid_job(State(state): State<Arc<AppState>>, Path(job): Path<String>) -> Response {
    match state.declaroid_jobs.get(&job) {
        Some(j) => Json(j).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "no such job (jobs are kept for ten minutes)" })),
        )
            .into_response(),
    }
}

/// `GET /api/declaroid/jobs/{job}/stream`: the output of a run, in the format
/// of the other declaroid streams: everything so far, then what follows until
/// the run ends (its last line is `__EXIT__:<status>`).
async fn declaroid_job_stream(
    State(state): State<Arc<AppState>>,
    Path(job): Path<String>,
) -> Response {
    let Some((lines, rx, done)) = state.declaroid_jobs.follow(&job) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "no such job (jobs are kept for ten minutes)" })),
        )
            .into_response();
    };
    let ended = done
        || lines
            .last()
            .is_some_and(|l| l.starts_with(crate::declaroid::jobs::EXIT_PREFIX));
    let replay = futures_util::stream::iter(lines);
    let live = futures_util::stream::unfold((rx, ended), |(mut rx, ended)| async move {
        if ended {
            return None;
        }
        loop {
            match rx.recv().await {
                Ok(l) => {
                    let last = l.starts_with(crate::declaroid::jobs::EXIT_PREFIX);
                    return Some((l, (rx, last)));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return None,
            }
        }
    });
    let stream = replay
        .chain(live)
        .map(|l| Ok::<Event, Infallible>(Event::default().data(l)));
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

#[derive(Deserialize, Default)]
struct DeclaroidIconQuery {
    /// The store of the plan row (`gplay`, `fdroid`, ...): where to look when
    /// the app is not in the APK bundle.
    source: Option<String>,
}

/// GET /api/devices/{id}/declaroid/icon/{pkg}.png: the icon of an app that is
/// in a plan but maybe not on the device: from the APK bundle, else the store.
/// 404 when there is none (the UI keeps its letter placeholder).
async fn declaroid_icon(
    State(state): State<Arc<AppState>>,
    Path((id, file)): Path<(String, String)>,
    Query(q): Query<DeclaroidIconQuery>,
) -> Response {
    let pkg = file.strip_suffix(".png").unwrap_or(&file);
    if !crate::declaroid::valid_package_id(pkg) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let icons = crate::declaroid::icons::global();
    let mut png = icons
        .icon(pkg, q.source.as_deref().unwrap_or_default())
        .await;
    if png.is_none() {
        // Not in the bundle and not in the default store: ask the config where
        // the app comes from (a GitHub repo, a custom F-Droid repo).
        if let Ok((serial, cfg_path, adb_socket)) = declaroid_target(&state, &id).await {
            let detail = collect_app_detail(
                &state,
                &serial,
                cfg_path.as_deref(),
                adb_socket.as_deref(),
                pkg,
            )
            .await;
            png = icons.icon_from_hints(pkg, &detail.icon_hints()).await;
        }
    }
    match png {
        Some(png) => (
            [
                (header::CONTENT_TYPE, "image/png"),
                (header::CACHE_CONTROL, "private, max-age=86400"),
            ],
            png,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize, Default)]
struct DeclaroidMetaQuery {
    /// Comma-separated package ids.
    pkgs: Option<String>,
}

/// GET /api/devices/{id}/declaroid/meta?pkgs=a,b: the labels of apps that the
/// APK bundle knows, `{pkg: {label, icon}}`. Only the bundle is read (no
/// network); apps it does not hold are left out.
async fn declaroid_meta(Path(_id): Path<String>, Query(q): Query<DeclaroidMetaQuery>) -> Response {
    let mut out = serde_json::Map::new();
    for pkg in q
        .pkgs
        .as_deref()
        .unwrap_or_default()
        .split(',')
        .filter(|p| crate::declaroid::valid_package_id(p))
        .take(300)
    {
        if let Some(app) = crate::declaroid::icons::global().bundle_app(pkg).await {
            out.insert(
                pkg.to_owned(),
                json!({ "label": app.label, "icon": app.icon.is_some() }),
            );
        }
    }
    Json(serde_json::Value::Object(out)).into_response()
}

/// Runs `declaroid show PKG` and collects its answer.
async fn collect_app_detail(
    state: &AppState,
    serial: &str,
    cfg_path: Option<&std::path::Path>,
    adb_socket: Option<&str>,
    pkg: &str,
) -> crate::declaroid::detail::AppDetail {
    let bin = state.config.declaroid_bin.as_str();
    let mut out = crate::declaroid::detail::AppDetail::default();
    if !crate::declaroid::supports_flag(bin, "app_detail").await {
        return out;
    }
    out.supported = true;
    match spawn_declaroid(
        bin,
        cfg_path,
        serial,
        adb_socket,
        DeclaroidAction::Show {
            package: pkg.to_owned(),
        },
        true,
    ) {
        Ok(mut rx) => {
            while let Some(line) = rx.recv().await {
                if line.starts_with(crate::declaroid::PROGRESS_PREFIX) {
                    continue;
                }
                let line = line
                    .strip_prefix(crate::declaroid::FINAL_PREFIX)
                    .map(str::to_owned)
                    .unwrap_or(line);
                if let Some(code) = line.strip_prefix("__EXIT__:") {
                    out.ok = code == "0";
                } else if line.starts_with("__ERROR__:") {
                    out.ok = false;
                } else {
                    out.absorb(&line);
                }
            }
        }
        Err(err) => out.logs.push(format!("error: {err}")),
    }
    out
}

/// GET /api/devices/{id}/declaroid/app/{pkg}: what the config and the lock file
/// say about one package (`declaroid show`), plus its APK in the bundle. Read-only.
async fn declaroid_app_detail(
    State(state): State<Arc<AppState>>,
    Path((id, pkg)): Path<(String, String)>,
) -> Response {
    if !crate::declaroid::valid_package_id(&pkg) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid package name" })),
        )
            .into_response();
    }
    let (serial, cfg_path, adb_socket) = match declaroid_target(&state, &id).await {
        Ok(t) => t,
        Err(resp) => return resp,
    };
    let mut out = collect_app_detail(
        &state,
        &serial,
        cfg_path.as_deref(),
        adb_socket.as_deref(),
        &pkg,
    )
    .await;
    out.bundle = crate::declaroid::icons::global().bundle_detail(&pkg).await;
    Json(out).into_response()
}

/// Serial, config path and (for a device on a cluster peer) the adb socket declaroid must use.
type DeclaroidTarget = (String, Option<std::path::PathBuf>, Option<String>);

async fn declaroid_target(state: &AppState, id: &str) -> Result<DeclaroidTarget, Response> {
    let dev = state.registry.resolve(id).await.map_err(|err| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response()
    })?;
    let cfg_path = state
        .config
        .devices
        .get(id)
        .and_then(|d| d.declaroid_config.clone())
        .or_else(|| state.config.declaroid_config.clone());
    let adb_socket = dev
        .server
        .as_ref()
        .map(|_| state.registry.adb_for(&dev).addr().to_owned());
    Ok((dev.serial, cfg_path, adb_socket))
}

/// Streams a declaroid run over SSE. With `json` (and a declaroid that knows
/// `--json`) every data line is a JSON Lines event, passed through verbatim;
/// the first line is `__MODE__:json` or `__MODE__:text` so the client knows
/// whether it can rely on events or has to show plain text. Stderr lines are
/// plain text either way (no prefix). `\r`-terminated progress updates arrive
/// as `__PROGRESS__:text` (replace the previous progress line) and
/// `__FINAL__:text` (the line that ends a progress run).
async fn run_declaroid_sse(
    state: Arc<AppState>,
    id: String,
    action: DeclaroidAction,
    want_json: bool,
) -> Response {
    let (serial, cfg_path, adb_socket) = match declaroid_target(&state, &id).await {
        Ok(t) => t,
        Err(resp) => return resp,
    };
    let bin = &state.config.declaroid_bin;
    let json = want_json && supports_json(bin).await;

    let rx = match spawn_declaroid(
        bin,
        cfg_path.as_deref(),
        &serial,
        adb_socket.as_deref(),
        action,
        json,
    ) {
        Ok(rx) => rx,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": err.to_string() })),
            )
                .into_response();
        }
    };

    let mode = format!("__MODE__:{}", if json { "json" } else { "text" });
    let stream = futures_util::stream::once(async move { mode })
        .chain(ReceiverStream::new(rx))
        .map(|line| Ok::<Event, Infallible>(Event::default().data(line)));
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// Runs one read-only declaroid command with `--json` and feeds its events
/// into `plan`. Returns the plain-text lines that were not events.
async fn collect_declaroid(
    bin: &str,
    cfg: Option<&std::path::Path>,
    serial: &str,
    adb_socket: Option<&str>,
    action: DeclaroidAction,
    plan: &mut Plan,
) -> anyhow::Result<bool> {
    let modules_run = matches!(action, DeclaroidAction::Modules);
    let mut rx = spawn_declaroid(bin, cfg, serial, adb_socket, action, true)?;
    let mut ok = false;
    while let Some(line) = rx.recv().await {
        if line.starts_with(crate::declaroid::PROGRESS_PREFIX) {
            continue;
        }
        let line = line
            .strip_prefix(crate::declaroid::FINAL_PREFIX)
            .map(str::to_owned)
            .unwrap_or(line);
        if let Some(code) = line.strip_prefix("__EXIT__:") {
            ok = code == "0";
        } else if line.starts_with("__ERROR__:") {
            ok = false;
        } else if let Some(ev) = parse_event_line(&line) {
            plan.absorb(ev, modules_run);
        } else {
            plan.logs.push(line);
        }
    }
    Ok(ok)
}

/// GET /api/devices/{id}/declaroid/plan: the parsed result of a read-only
/// `diff` and `modules` run, as one document. `supported: false` means the
/// installed declaroid has no `--json`; use the plain-text streams then.
async fn declaroid_plan(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<DeclaroidDiffQuery>,
) -> Response {
    let (serial, cfg_path, adb_socket) = match declaroid_target(&state, &id).await {
        Ok(t) => t,
        Err(resp) => return resp,
    };
    let bin = state.config.declaroid_bin.as_str();
    let mut plan = Plan::default();
    if !supports_json(bin).await {
        return Json(plan).into_response();
    }
    plan.supported = true;

    let mut mods = Plan::default();
    let (apps_ok, mods_ok) = tokio::join!(
        collect_declaroid(
            bin,
            cfg_path.as_deref(),
            &serial,
            adb_socket.as_deref(),
            DeclaroidAction::Diff {
                full: q.full.unwrap_or(true)
            },
            &mut plan,
        ),
        collect_declaroid(
            bin,
            cfg_path.as_deref(),
            &serial,
            adb_socket.as_deref(),
            DeclaroidAction::Modules,
            &mut mods,
        ),
    );
    plan.modules = mods.modules;
    plan.grants = mods.grants;
    plan.module_summary = mods.module_summary;
    plan.logs.extend(mods.logs);
    plan.no_config |= mods.no_config;
    plan.ok = apps_ok.unwrap_or(false) && mods_ok.unwrap_or(false);
    Json(plan).into_response()
}

async fn ws_events(ws: WebSocketUpgrade, State(state): State<Arc<AppState>>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws_events(socket, state))
}

async fn handle_ws_events(mut socket: WebSocket, state: Arc<AppState>) {
    let initial = state.registry.snapshot().await;
    if let Ok(text) = serde_json::to_string(&json!({ "type": "devices", "devices": initial }))
        && socket.send(Message::Text(text.into())).await.is_err()
    {
        return;
    }

    // Admin action jobs: the recent ones first, then every change.
    let mut job_rx = state.apps.jobs.subscribe();
    if let Ok(text) =
        serde_json::to_string(&json!({ "type": "jobs", "jobs": state.apps.jobs.list(None) }))
        && socket.send(Message::Text(text.into())).await.is_err()
    {
        return;
    }
    let mut dj_rx = state.declaroid_jobs.subscribe();
    if let Ok(text) = serde_json::to_string(
        &json!({ "type": "declaroid_jobs", "jobs": state.declaroid_jobs.list(None) }),
    ) && socket.send(Message::Text(text.into())).await.is_err()
    {
        return;
    }
    let mut rx = state.registry.subscribe();
    let mut scan_rx = state.scan.as_ref().map(|s| s.subscribe());
    let mut apps_rx = state.apps.subscribe();
    loop {
        tokio::select! {
            changed = apps_rx.recv() => {
                match changed {
                    Ok(ev) => {
                        // `{"type":"apps","device":..,"generation":..,"added":[{package,label}],"removed":[..],"updated":[..]}`
                        let mut msg = serde_json::to_value(&ev).unwrap_or_default();
                        msg["type"] = json!("apps");
                        if socket.send(Message::Text(msg.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    // Missed some: the viewers reload everything.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        if socket.send(Message::Text(json!({ "type": "apps", "device": null }).to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            job = job_rx.recv() => {
                match job {
                    Ok(job) => {
                        if let Ok(text) = serde_json::to_string(&json!({ "type": "job", "job": job }))
                            && socket.send(Message::Text(text.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
            job = dj_rx.recv() => {
                match job {
                    Ok(job) => {
                        if let Ok(text) = serde_json::to_string(&json!({ "type": "declaroid_job", "job": job }))
                            && socket.send(Message::Text(text.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
            notice = async {
                match scan_rx.as_mut() {
                    Some(r) => r.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                match notice {
                    Ok(notice) => {
                        if let Ok(text) = serde_json::to_string(&json!({
                            "type": "scan",
                            "new": notice.new,
                            "found": notice.found,
                        })) && socket.send(Message::Text(text.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => scan_rx = None,
                }
            }
            res = rx.recv() => {
                match res {
                    Ok(devices) => {
                        if let Ok(text) = serde_json::to_string(&json!({ "type": "devices", "devices": devices }))
                            && socket.send(Message::Text(text.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
            msg = socket.recv() => {
                if msg.is_none() {
                    break;
                }
            }
        }
    }
}

/// The confirmations in force for `id` (its config, else its form factor: a TV
/// confirms by default, configured or not).
async fn confirm_of(state: &AppState, id: &str) -> crate::config::ConfirmConfig {
    view_of(state, id)
        .await
        .map(|d| d.confirm)
        .unwrap_or_default()
}

/// The device list entry of `id`.
async fn view_of(state: &AppState, id: &str) -> Option<crate::adb::DeviceView> {
    state
        .registry
        .snapshot()
        .await
        .into_iter()
        .find(|d| d.id == id)
}

#[derive(Debug, Default, serde::Deserialize)]
struct ConfirmQuery {
    confirmed: Option<String>,
}

/// A stream of a device with `confirm.connect` needs `confirmed=1`: the web UI sets it
/// after the user said yes, so that an old or foreign client cannot connect silently.
fn connect_gate(needs: bool, id: &str, confirmed: Option<&str>) -> Result<(), String> {
    if needs && !matches!(confirmed, Some("1" | "true")) {
        return Err(format!(
            "connecting to {id} needs your confirmation (confirmed=1)"
        ));
    }
    Ok(())
}

async fn ws_scrcpy(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(opts): Query<ScrcpyOptions>,
    Query(view): Query<stream::ViewQuery>,
    Query(confirm): Query<ConfirmQuery>,
) -> Response {
    let needs = confirm_of(&state, &id).await.connect;
    if let Err(message) = connect_gate(needs, &id, confirm.confirmed.as_deref()) {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": message, "confirm": "connect" })),
        )
            .into_response();
    }
    ws.on_upgrade(move |socket| stream::handle(socket, state, id, opts, view))
}

/// Toggles the physical display between portrait and landscape and keeps it
/// there. scrcpy's own rotate hands rotation back to the sensor at once, so
/// with auto-rotate on (a tablet lying flat) it flipped straight back.
async fn rotate_physical(state: &AppState, dev: &AdbDevice) -> anyhow::Result<()> {
    const CMD: &str = "r=$(dumpsys display | grep -m1 -oE 'mCurrentOrientation=[0-9]' | cut -d= -f2); \
        cmd window user-rotation lock $(( (${r:-0} & 1) ^ 1 )) 2>&1";
    let out = state.registry.adb_for(dev).shell(&dev.serial, CMD).await?;
    let out = out.trim();
    anyhow::ensure!(out.is_empty(), "{out}");
    Ok(())
}

async fn ws_shell(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws_shell(socket, state, id))
}

async fn handle_ws_shell(socket: WebSocket, state: Arc<AppState>, id: String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let (mut ws_tx, mut ws_rx) = socket.split();
    let dev = match state.registry.resolve(&id).await {
        Ok(d) => d,
        Err(err) => {
            let _ = ws_tx
                .send(Message::Text(format!("Error: {err}\r\n").into()))
                .await;
            return;
        }
    };

    let stream = match state
        .registry
        .adb_for(&dev)
        .open_device_service(&dev.serial, "shell:")
        .await
    {
        Ok(s) => s,
        Err(err) => {
            let _ = ws_tx
                .send(Message::Text(
                    format!("Error opening shell: {err}\r\n").into(),
                ))
                .await;
            return;
        }
    };

    info!(%id, "adb shell session opened");
    let (mut dev_read, mut dev_write) = stream.into_split();

    let read_task = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            match dev_read.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                    if ws_tx.send(Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
            }
        }
    });

    while let Some(Ok(msg)) = ws_rx.next().await {
        match msg {
            Message::Text(text) => {
                if dev_write.write_all(text.as_bytes()).await.is_err() {
                    break;
                }
                let _ = dev_write.flush().await;
            }
            Message::Binary(bytes) => {
                if dev_write.write_all(&bytes).await.is_err() {
                    break;
                }
                let _ = dev_write.flush().await;
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    read_task.abort();
    info!(%id, "adb shell session closed");
}

// --- Root & per-remote-app PWA / WebAPK routes ------------------------------

/// `/x?q` -> `/hub/x?q` (and `/` -> `/hub/`).
fn hub_url(uri: &Uri) -> String {
    let path = uri.path();
    let query = uri.query().map(|q| format!("?{q}")).unwrap_or_default();
    if path == "/" {
        format!("/hub/{query}")
    } else {
        format!("/hub{path}{query}")
    }
}

async fn to_hub(uri: Uri) -> Response {
    axum::response::Redirect::to(&hub_url(&uri)).into_response()
}

async fn root_manifest() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/manifest+json")],
        // Installable in Chrome/Edge (desktop and Android WebAPK): PNG icons
        // at 192 and 512, a separate full-bleed maskable one, and an id.
        Json(json!({
            // The id stays "/" so installed copies update in place; the
            // scope is /hub/ so it does not contain the remote apps' scopes
            // (/app/...), which Android would otherwise call installed.
            "id": "/",
            "name": "adbhub",
            "short_name": "adbhub",
            "description": "Screens, shells and apps of your Android devices",
            "start_url": "/hub/",
            "scope": "/hub/",
            "display": "standalone",
            "background_color": "#0f172a",
            "theme_color": "#0f172a",
            "categories": ["utilities", "developer"],
            "icons": [
                { "src": "/icon-192.png", "sizes": "192x192", "type": "image/png", "purpose": "any" },
                { "src": "/icon-512.png", "sizes": "512x512", "type": "image/png", "purpose": "any" },
                {
                    "src": "/icon-maskable-512.png",
                    "sizes": "512x512",
                    "type": "image/png",
                    "purpose": "maskable"
                },
                { "src": "/icon.svg", "sizes": "any", "type": "image/svg+xml", "purpose": "any" }
            ]
        })),
    )
}

async fn root_sw() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/javascript")],
        SERVICE_WORKER_JS,
    )
}

fn png(bytes: &'static [u8]) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        bytes,
    )
}

async fn root_icon_svg() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "image/svg+xml")], LOGO_SVG)
}

async fn remote_app_manifest(
    State(state): State<Arc<AppState>>,
    Path((device, pkg)): Path<(String, String)>,
) -> impl IntoResponse {
    let app_label = state
        .apps
        .find_app(&device, &pkg)
        .await
        .map(|a| a.label)
        .unwrap_or_else(|| crate::apps::friendly_label_from_package(&pkg));
    let scope = format!("/app/{device}/{pkg}/");
    // Versioned: a new URL makes Chrome rebuild installed icons (badge v2, helper icons v3).
    let version = crate::pwa_icon::load(&state.config.cache_dir, &device, Some(&pkg))
        .version(pwa_icon_api::APP_ICON_VERSION);
    let icon = format!("/app/{device}/{pkg}/icon.png?v={version}");
    (
        [(header::CONTENT_TYPE, "application/manifest+json")],
        Json(json!({
            "id": scope,
            "name": format!("{app_label} ({device})"),
            "short_name": app_label,
            "start_url": scope,
            "scope": scope,
            "display": "standalone",
            "orientation": "portrait",
            "background_color": "#0f172a",
            "theme_color": "#0f172a",
            "icons": [
                {
                    "src": icon,
                    "sizes": "192x192",
                    "type": "image/png",
                    "purpose": "any maskable"
                }
            ]
        })),
    )
}

/// Real icons are cached a day (private: they sit behind sign-in); a
/// generated fallback not at all, so the real icon shows once it is fetched.
fn icon_cache_control(real: bool) -> &'static str {
    if real {
        "private, max-age=86400"
    } else {
        "no-store"
    }
}

fn icon_response(png: Vec<u8>, real: bool) -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, icon_cache_control(real)),
            (
                header::HeaderName::from_static("x-icon-fallback"),
                if real { "0" } else { "1" },
            ),
        ],
        png,
    )
        .into_response()
}

/// A generated fallback went out because the hub never read the device's app
/// list (a new or renamed device), or the list lacks the package. Read the
/// list in the background, at most once per interval per device and never
/// for an offline one: the `apps` event then tells the viewers to ask again,
/// and the package watcher starts following the device.
fn heal_icons(state: &Arc<AppState>, device: &str, pkg: &str) {
    let state = state.clone();
    let device = device.to_owned();
    let pkg = pkg.to_owned();
    tokio::spawn(async move {
        let Some(min) = state.apps.heal_interval(&device, &pkg).await else {
            return;
        };
        let Ok(dev) = state.registry.resolve(&device).await else {
            return;
        };
        if !dev.is_online()
            || !state
                .apps
                .claim_heal(&device, std::time::Instant::now(), min)
        {
            return;
        }
        if let Err(err) = state
            .apps
            .heal(state.registry.adb_for(&dev), &device, &dev.serial)
            .await
        {
            tracing::debug!(%device, "reading the app list for a missing icon failed: {err:#}");
        }
    });
}

async fn remote_app_icon(
    State(state): State<Arc<AppState>>,
    Path((device, pkg)): Path<(String, String)>,
) -> Response {
    let settings = crate::pwa_icon::load(&state.config.cache_dir, &device, Some(&pkg));
    if settings.custom
        && let Some(custom) =
            crate::pwa_icon::custom_image(&state.config.cache_dir, &device, Some(&pkg))
    {
        let png = device_pwa::render_icon(Some(&custom), &pkg, settings.badge, settings.fit);
        return icon_response(png, true);
    }
    match state.apps.get_icon_png(&device, &pkg, settings.badge).await {
        Ok((png, real)) => {
            if !real {
                heal_icons(&state, &device, &pkg);
            }
            icon_response(png, real)
        }
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
}

async fn remote_app_sw() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/javascript")],
        SERVICE_WORKER_JS,
    )
}

async fn remote_app_index(
    State(state): State<Arc<AppState>>,
    Path((device, pkg)): Path<(String, String)>,
) -> Response {
    let Some(mut html) = load_index_html(&state).await else {
        return (StatusCode::NOT_FOUND, "web UI not built").into_response();
    };
    let app_label = state
        .apps
        .find_app(&device, &pkg)
        .await
        .map(|a| a.label)
        .unwrap_or_else(|| crate::apps::friendly_label_from_package(&pkg));

    let manifest_tag = format!(
        r#"<link rel="manifest" href="/app/{device}/{pkg}/manifest.webmanifest" crossorigin="use-credentials" />"#
    );
    let version = crate::pwa_icon::load(&state.config.cache_dir, &device, Some(&pkg))
        .version(pwa_icon_api::APP_ICON_VERSION);
    let icon_tag =
        format!(r#"<link rel="icon" href="/app/{device}/{pkg}/icon.png?v={version}" />"#);
    let sw_meta = format!(r#"<meta name="adbhub-sw" content="/app/{device}/{pkg}/sw.js" />"#);

    html = html.replace(
        r#"<link rel="manifest" href="/manifest.webmanifest" />"#,
        &format!("{manifest_tag}\n    {icon_tag}\n    {sw_meta}"),
    );
    html = html.replace(
        "<title>adbhub</title>",
        &format!("<title>{app_label} ({device})</title>"),
    );

    page(html)
}

/// The page always revalidates, so a deploy reaches open and installed apps;
/// it names the hashed assets, which never change and are cached for good.
fn page(html: String) -> Response {
    ([(header::CACHE_CONTROL, "no-cache")], Html(html)).into_response()
}

fn static_cache_control(rel: &str) -> &'static str {
    if rel.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    }
}

async fn load_index_html(state: &AppState) -> Option<String> {
    if let Some(web_dir) = &state.config.web_dir
        && let Ok(content) = tokio::fs::read_to_string(web_dir.join("index.html")).await
    {
        return Some(content);
    }
    WebAssets::get("index.html").map(|f| String::from_utf8_lossy(f.data.as_ref()).into_owned())
}

async fn serve_spa(State(state): State<Arc<AppState>>, uri: Uri) -> Response {
    let req_path = uri.path().trim_start_matches('/');
    let rel = if req_path.is_empty() {
        "index.html"
    } else {
        req_path
    };

    // Optional runtime disk override
    if let Some(web_dir) = &state.config.web_dir {
        let candidate = web_dir.join(rel);
        if candidate.is_file()
            && let Ok(bytes) = tokio::fs::read(&candidate).await
        {
            let mime = mime_guess::from_path(&candidate).first_or_octet_stream();
            return (
                [
                    (header::CONTENT_TYPE, mime.as_ref().to_owned()),
                    (header::CACHE_CONTROL, static_cache_control(rel).to_owned()),
                ],
                bytes,
            )
                .into_response();
        }
    }

    if let Some(file) = WebAssets::get(rel) {
        let mime = mime_guess::from_path(rel).first_or_octet_stream();
        return (
            [
                (header::CONTENT_TYPE, mime.as_ref().to_owned()),
                (header::CACHE_CONTROL, static_cache_control(rel).to_owned()),
            ],
            file.data.into_owned(),
        )
            .into_response();
    }

    // SPA client-side routing fallback
    if let Some(html) = load_index_html(&state).await {
        return page(html);
    }
    (StatusCode::NOT_FOUND, "not found").into_response()
}

#[cfg(test)]
mod hub_tests {
    use super::hub_url;
    use axum::http::Uri;

    #[test]
    fn old_paths_move_under_hub() {
        let u = |s: &str| hub_url(&s.parse::<Uri>().unwrap());
        assert_eq!(u("/"), "/hub/");
        assert_eq!(u("/dashboard"), "/hub/dashboard");
        assert_eq!(
            u("/device/px5/apps/org.x?install=1"),
            "/hub/device/px5/apps/org.x?install=1"
        );
        assert_eq!(u("/files/px5/sdcard"), "/hub/files/px5/sdcard");
    }
}

#[cfg(test)]
mod confirm_tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::adb::AdbClient;
    use crate::config::DeviceConfig;

    fn config() -> Config {
        let mut cfg = Config::default();
        let confirm = |connect, unlock| DeviceConfig {
            confirm: crate::config::ConfirmSetting {
                connect: Some(connect),
                unlock: Some(unlock),
            },
            ..DeviceConfig::default()
        };
        cfg.devices.insert("p11".to_owned(), confirm(true, true));
        cfg.devices.insert("zf10".to_owned(), confirm(false, false));
        cfg
    }

    #[test]
    fn gate_only_blocks_devices_that_want_confirmation() {
        let cfg = config();
        assert!(connect_gate(true, "p11", None).is_err());
        assert!(connect_gate(true, "p11", Some("0")).is_err());
        assert!(connect_gate(true, "p11", Some("1")).is_ok());
        assert!(connect_gate(false, "zf10", None).is_ok());
        assert!(cfg.devices.contains_key("p11"));
    }

    /// The first line of the answer to a WebSocket upgrade request for `path`.
    async fn upgrade_status(addr: &str, path: &str) -> String {
        let mut conn = tokio::net::TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
        );
        conn.write_all(req.as_bytes()).await.unwrap();
        let mut buf = vec![0u8; 512];
        let n = conn.read(&mut buf).await.unwrap();
        String::from_utf8_lossy(&buf[..n])
            .lines()
            .next()
            .unwrap_or("")
            .to_owned()
    }

    #[tokio::test]
    async fn stream_endpoint_demands_confirmed_for_confirm_devices() {
        let dir = std::env::temp_dir().join(format!("adbhub-confirm-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = Config {
            cache_dir: dir.clone(),
            ..config()
        };
        let registry = DeviceRegistry::new(
            AdbClient::new("127.0.0.1:1"),
            BTreeMap::new(),
            cfg.devices.clone(),
            Vec::new(),
        );
        let state = Arc::new(AppState {
            apps: AppCatalog::new(dir.clone(), None),
            declaroid_jobs: Default::default(),
            staging: crate::apk::stage::Stage::new(dir.join("install-spool")),
            push: crate::push::Push::load(&dir).unwrap(),
            scan: None,
            qr_sessions: Default::default(),
            streams: Default::default(),
            keep_awake: crate::keepawake::KeepAwake::load(&dir),
            unmute: crate::unmute::Unmute::load(&dir),
            hidden: crate::hidden::HiddenStore::in_memory(),
            joins: crate::join::JoinHub::load(&dir).await.unwrap(),
            registry,
            config: cfg,
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        tokio::spawn(async move { axum::serve(listener, router(state)).await });

        let status = upgrade_status(&addr, "/api/ws/scrcpy/p11").await;
        assert!(status.contains("409"), "got {status}");
        let status = upgrade_status(&addr, "/api/ws/scrcpy/p11?confirmed=0").await;
        assert!(status.contains("409"), "got {status}");
        let status = upgrade_status(&addr, "/api/ws/scrcpy/p11?confirmed=1").await;
        assert!(status.contains("101"), "got {status}");
        let status = upgrade_status(&addr, "/api/ws/scrcpy/zf10").await;
        assert!(status.contains("101"), "got {status}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
