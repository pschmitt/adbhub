//! The notification manager: a live stream of a device's notifications
//! with commands (WebSocket), a cross-device summary for the dashboard,
//! Do not disturb and muting an app.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum::Json;
use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tracing::{debug, info};

use super::AppState;
use crate::adb::AdbDevice;
use crate::apps::admin::is_valid_package;
use crate::helper;
use crate::hidden::Target;
use crate::notifications::{
    Command, Event, HiddenRules, Request, Visibility, dnd_arg, list, parse_notifications_muted,
    parse_zen_mode, summarize, system_packages, valid_key,
};

const SHELL_TIMEOUT: Duration = Duration::from_secs(15);
const SUMMARY_TIMEOUT: Duration = Duration::from_secs(6);
/// The listener needs a moment to bind its socket after (re)installing.
const CONNECT_ATTEMPTS: u32 = 10;
const POST_NOTIFICATIONS: &str = "android.permission.POST_NOTIFICATIONS";

/// Installing the helper must not run twice at once (two tabs opening).
static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/devices/{id}/notifications/stream", get(stream))
        .route("/api/devices/{id}/notifications/command", post(command))
        .route("/api/devices/{id}/notifications", get(list_notifications))
        .route("/api/devices/{id}/notifications/rules", get(rules_get))
        .route(
            "/api/devices/{id}/notifications/rules/hide",
            post(rule_hide),
        )
        .route(
            "/api/devices/{id}/notifications/rules/unhide",
            post(rule_unhide),
        )
        .route("/api/devices/{id}/notifications/{key}/hide", post(key_hide))
        .route(
            "/api/devices/{id}/notifications/{key}/unhide",
            post(key_unhide),
        )
        .route("/api/notifications/summary", get(summary))
        .route("/api/devices/{id}/dnd", get(dnd_get).post(dnd_set))
        .route(
            "/api/devices/{id}/apps/{pkg}/notifications",
            get(mute_get).post(mute_set),
        )
}

fn error(status: StatusCode, msg: impl ToString) -> Response {
    (status, Json(json!({ "error": msg.to_string() }))).into_response()
}

async fn device_of(state: &AppState, id: &str) -> Result<AdbDevice, Response> {
    match state.registry.resolve(id).await {
        Ok(d) => Ok(d),
        Err(e) => Err(error(StatusCode::NOT_FOUND, e)),
    }
}

async fn shell(state: &AppState, dev: &AdbDevice, cmd: &str) -> Result<String> {
    let out = tokio::time::timeout(
        SHELL_TIMEOUT,
        state.registry.adb_for(dev).shell(&dev.serial, cmd),
    )
    .await
    .context("the device did not answer in time")??;
    Ok(out)
}

// --- Live stream --------------------------------------------------------------

async fn stream(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| run_stream(socket, state, id))
}

fn text(v: &Value) -> Message {
    Message::Text(v.to_string().into())
}

/// Installs the helper if needed and opens its notification socket.
async fn connect(state: &AppState, id: &str, ws: &mut WebSocket) -> Result<TcpStream> {
    let dev = state.registry.resolve(id).await?;
    let adb = state.registry.adb_for(&dev);
    {
        let _guard = INSTALL.lock().await;
        let _ = ws
            .send(text(
                &json!({ "event": "status", "message": "Preparing the helper app…" }),
            ))
            .await;
        helper::ensure_installed(adb, &dev.serial).await?;
    }
    let mut last = None;
    for attempt in 0..CONNECT_ATTEMPTS {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        match adb
            .open_device_service(&dev.serial, helper::NOTIFY_SOCKET)
            .await
        {
            Ok(s) => return Ok(s),
            Err(e) => last = Some(anyhow::Error::from(e)),
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("cannot reach the helper")))
}

/// The fields of a helper line the stream needs for pruning.
#[derive(Deserialize)]
struct Probe {
    event: String,
    #[serde(default)]
    key: String,
}

/// What the view hides (and which packages count as system), sent to the web
/// UI on connect and whenever it changes.
fn view_event(state: &AppState, id: &str) -> Value {
    let rules = state.hidden.rules(id);
    json!({
        "event": "view",
        "notifications": rules.notifications,
        "apps": rules.apps,
        "channels": rules.channels,
        "system_packages": system_packages(&state.config.notifications),
    })
}

async fn run_stream(mut socket: WebSocket, state: Arc<AppState>, id: String) {
    let dev_stream = match connect(&state, &id, &mut socket).await {
        Ok(s) => s,
        Err(e) => {
            let _ = socket
                .send(text(
                    &json!({ "event": "error", "message": format!("{e:#}") }),
                ))
                .await;
            return;
        }
    };
    info!(device = %id, "notification manager connected");
    let (dev_read, mut dev_write) = dev_stream.into_split();
    let mut lines = BufReader::new(dev_read).lines();
    let (mut tx, mut rx) = socket.split();
    let mut ping = tokio::time::interval(Duration::from_secs(25));
    let mut changes = state.hidden.subscribe();
    // The keys the device has, collected until "ready" (for pruning).
    let mut present: Option<std::collections::HashSet<String>> =
        Some(std::collections::HashSet::new());
    if tx.send(text(&view_event(&state, &id))).await.is_err() {
        return;
    }
    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(l)) => {
                    if let Ok(p) = serde_json::from_str::<Probe>(&l) {
                        match p.event.as_str() {
                            "snapshot" => {
                                if let Some(set) = present.as_mut() {
                                    set.insert(p.key);
                                }
                            }
                            "ready" => {
                                if let Some(set) = present.take() {
                                    state.hidden.prune(&id, &set);
                                }
                            }
                            "removed" => state.hidden.forget(&id, &p.key),
                            _ => {}
                        }
                    }
                    if tx.send(Message::Text(l.into())).await.is_err() {
                        break;
                    }
                }
                _ => {
                    let _ = tx.send(text(&json!({ "event": "closed" }))).await;
                    break;
                }
            },
            msg = rx.next() => match msg {
                Some(Ok(Message::Text(t))) => match Request::parse(&t) {
                    Ok(req) => {
                        debug!(device = %id, ?req, "notification command");
                        if dev_write.write_all(req.to_line().as_bytes()).await.is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let id = serde_json::from_str::<Value>(&t)
                            .ok()
                            .and_then(|v| v.get("id").cloned())
                            .unwrap_or(Value::Null);
                        let res = json!({ "event": "result", "id": id, "ok": false, "error": e });
                        if tx.send(text(&res)).await.is_err() {
                            break;
                        }
                    }
                },
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
            changed = changes.recv() => {
                let ours = match changed {
                    Ok(device) => device == id,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => true,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => false,
                };
                if ours && tx.send(text(&view_event(&state, &id))).await.is_err() {
                    break;
                }
            }
            _ = ping.tick() => {
                if tx.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
        }
    }
    debug!(device = %id, "notification manager disconnected");
}

// --- One command (from a browser notification) --------------------------------

/// What the helper says when the notification is not on the device any more.
/// The only place that knows the wording: everything else matches [`Gone`].
const GONE_MESSAGE: &str = "the notification is gone";

fn is_gone_message(msg: &str) -> bool {
    msg == GONE_MESSAGE
}

/// The notification a command targets is not on the device any more.
#[derive(Debug)]
struct Gone;

impl std::fmt::Display for Gone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(GONE_MESSAGE)
    }
}

impl std::error::Error for Gone {}

/// The app to start instead when a tap finds its notification gone: tapping
/// is "take me to the app", so that still holds. Only for a tap (other
/// commands act on the notification itself), and the package comes from the
/// key (`user|package|id|tag|uid`).
fn launch_fallback(cmd: &Command, err: &anyhow::Error) -> Option<String> {
    if !err.is::<Gone>() {
        return None;
    }
    let Command::Open { key } = cmd else {
        return None;
    };
    let pkg = key.split('|').nth(1)?;
    is_valid_package(pkg).then(|| pkg.to_owned())
}

/// Starts the app's launcher activity.
async fn launch_package(state: &AppState, id: &str, pkg: &str) -> Result<()> {
    let dev = state.registry.resolve(id).await?;
    let out = shell(
        state,
        &dev,
        &format!("monkey -p {pkg} -c android.intent.category.LAUNCHER 1 2>&1"),
    )
    .await?;
    check_launch_output(&out)
}

/// `monkey` exits 0 whatever happens: judge by its output.
fn check_launch_output(out: &str) -> Result<()> {
    if out.contains("No activities found") {
        bail!("{NOT_INSTALLED}");
    }
    if out.contains("Error:") || out.contains("Aborted") {
        bail!("the app did not start");
    }
    Ok(())
}

const NOT_INSTALLED: &str = "the app is not installed or cannot be opened";

/// A short explanation for a person, never a raw error of the helper or adb.
fn plain_reason(err: &anyhow::Error) -> String {
    if err.is::<Gone>() {
        return "the notification is no longer on the device".into();
    }
    let text = format!("{err:#}").to_lowercase();
    let reason = if text.contains("not installed") {
        NOT_INSTALLED
    } else if text.contains("did not answer in time") {
        "the device did not answer in time"
    } else if text.contains("no action on tap") {
        "the notification cannot be opened"
    } else if text.contains("cannot be dismissed") {
        "the notification cannot be dismissed"
    } else if text.contains("no such action") {
        "the action does not exist any more"
    } else if text.contains("not found")
        || text.contains("offline")
        || text.contains("closed")
        || text.contains("refused")
        || text.contains("connect")
        || text.contains("no such device")
        || text.contains("unauthorized")
    {
        "the device is offline"
    } else {
        "the device could not do it"
    };
    reason.to_owned()
}

/// Longest wait for the helper's `result`.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

/// Sends one command over a fresh helper connection and waits for its result.
async fn run_command(state: &AppState, id: &str, req: &Request) -> Result<()> {
    let dev = state.registry.resolve(id).await?;
    let stream = state
        .registry
        .adb_for(&dev)
        .open_device_service(&dev.serial, helper::NOTIFY_SOCKET)
        .await?;
    let (read, mut write) = stream.into_split();
    write.write_all(req.to_line().as_bytes()).await?;
    let mut lines = BufReader::new(read).lines();
    let wait = async {
        while let Some(line) = lines.next_line().await? {
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v["event"] != "result" || v["id"] != req.id {
                continue;
            }
            if v["ok"].as_bool() == Some(true) {
                return Ok(());
            }
            let msg = v["error"].as_str().unwrap_or("the device refused");
            if is_gone_message(msg) {
                return Err(Gone.into());
            }
            bail!("{msg}");
        }
        bail!("the helper closed the connection")
    };
    tokio::time::timeout(COMMAND_TIMEOUT, wait)
        .await
        .context("the device did not answer in time")?
}

/// Tap, dismiss, action or reply on a notification, as sent by the service
/// worker of a browser notification. Behind the normal sign-in like every
/// other API route (the worker's same-origin fetch carries the cookie).
async fn command(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(cmd): Json<Command>,
) -> Response {
    if !cmd.allowed_from_push() {
        return error(StatusCode::BAD_REQUEST, "command not allowed here");
    }
    let key = cmd.notification_key().unwrap_or_default().to_owned();
    let req = match Request::for_command(1, cmd.clone()) {
        Ok(r) => r,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    // Mark first: the device's removal event can beat the command's result.
    // The browser's copy is already gone, so no close push for this one.
    let tag = format!("{id}/{key}");
    state.push.mark_web_origin(&tag);
    let mut res = run_command(&state, &id, &req).await;
    if let Err(e) = &res
        && let Some(pkg) = launch_fallback(&cmd, e)
    {
        // Nothing to open any more (handled on the phone meanwhile): the app is
        // the sensible place to land.
        info!(device = %id, %pkg, "notification is gone, launching its app");
        res = launch_package(&state, &id, &pkg).await;
    }
    match res {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => {
            state.push.take_web_origin(&tag);
            debug!(device = %id, "push command failed: {e:#}");
            error(StatusCode::BAD_GATEWAY, plain_reason(&e))
        }
    }
}

// --- Dashboard summary --------------------------------------------------------

/// The active notifications of a device, read from the helper's snapshot.
/// Fails when the helper is not installed (the dashboard never installs it).
async fn read_snapshot(state: &AppState, id: &str) -> Result<Vec<Event>> {
    let dev = state.registry.resolve(id).await?;
    let stream = state
        .registry
        .adb_for(&dev)
        .open_device_service(&dev.serial, helper::NOTIFY_SOCKET)
        .await?;
    let mut lines = BufReader::new(stream).lines();
    let mut events = Vec::new();
    while let Some(line) = lines.next_line().await? {
        let Ok(ev) = serde_json::from_str::<Event>(&line) else {
            continue;
        };
        match ev.event.as_str() {
            "ready" => return Ok(events),
            "snapshot" => events.push(ev),
            _ => {}
        }
    }
    bail!("the helper closed the stream")
}

/// The filters of the dashboard summary and the list.
#[derive(Debug, Default, Deserialize)]
struct ViewQuery {
    #[serde(default)]
    show_hidden: bool,
    #[serde(default)]
    hide_silent: bool,
    #[serde(default)]
    hide_system: bool,
}

/// Drops the hide of notifications the device does not have any more.
fn prune_gone(state: &AppState, id: &str, events: &[Event]) {
    let present = events
        .iter()
        .filter(|e| e.event == "snapshot")
        .map(|e| e.key.clone())
        .collect();
    state.hidden.prune(id, &present);
}

async fn summary(State(state): State<Arc<AppState>>, Query(q): Query<ViewQuery>) -> Json<Value> {
    let system = system_packages(&state.config.notifications);
    let devices = state.registry.snapshot().await;
    let reads = devices.iter().filter(|d| d.online).map(|d| {
        let state = state.clone();
        let system = &system;
        let q = &q;
        let id = d.id.clone();
        async move {
            let res = tokio::time::timeout(SUMMARY_TIMEOUT, read_snapshot(&state, &id)).await;
            match res {
                Ok(Ok(events)) => {
                    prune_gone(&state, &id, &events);
                    let rules = state.hidden.rules(&id);
                    let vis = Visibility {
                        rules: &rules,
                        system,
                        show_hidden: false,
                        hide_silent: q.hide_silent,
                        hide_system: q.hide_system,
                    };
                    let s = summarize(&events, helper::HELPER_PKG, &vis);
                    json!({ "device": id, "available": true, "summary": s })
                }
                _ => json!({ "device": id, "available": false }),
            }
        }
    });
    Json(Value::Array(futures_util::future::join_all(reads).await))
}

// --- Hiding from the view ------------------------------------------------------

/// The device's notifications as the view shows them, for the CLI and TUI
/// (the web UI follows the live stream instead). Installs the helper first.
async fn list_notifications(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<ViewQuery>,
) -> Response {
    let dev = match device_of(&state, &id).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    let events = async {
        {
            let _guard = INSTALL.lock().await;
            helper::ensure_installed(state.registry.adb_for(&dev), &dev.serial).await?;
        }
        let mut last = None;
        for attempt in 0..CONNECT_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            match tokio::time::timeout(SHELL_TIMEOUT, read_snapshot(&state, &id)).await {
                Ok(Ok(events)) => return Ok(events),
                Ok(Err(e)) => last = Some(e),
                Err(_) => bail!("the device did not answer in time"),
            }
        }
        Err(last.unwrap_or_else(|| anyhow::anyhow!("cannot reach the helper")))
    }
    .await;
    match events {
        Ok(events) => {
            prune_gone(&state, &id, &events);
            let rules = state.hidden.rules(&id);
            let system = system_packages(&state.config.notifications);
            let vis = Visibility {
                rules: &rules,
                system: &system,
                show_hidden: q.show_hidden,
                hide_silent: q.hide_silent,
                hide_system: q.hide_system,
            };
            Json(list(&events, &vis)).into_response()
        }
        Err(e) => error(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

async fn rules_get(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let HiddenRules {
        notifications,
        apps,
        channels,
    } = state.hidden.rules(&id);
    Json(json!({
        "notifications": notifications,
        "apps": apps,
        "channels": channels,
        "system_packages": system_packages(&state.config.notifications),
    }))
    .into_response()
}

/// The rules are kept even while the device is offline, so no device lookup:
/// only a sane id.
async fn set_hidden(state: &AppState, id: &str, target: Target, hide: bool) -> Response {
    if id.is_empty() || id.len() > 128 || id.chars().any(char::is_control) {
        return error(StatusCode::BAD_REQUEST, "bad device id");
    }
    match state.hidden.set(id, &target, hide) {
        Ok(changed) => Json(json!({ "hidden": hide, "changed": changed })).into_response(),
        Err(e) => error(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

async fn key_hide(
    State(state): State<Arc<AppState>>,
    Path((id, key)): Path<(String, String)>,
) -> Response {
    if !valid_key(&key) {
        return error(StatusCode::BAD_REQUEST, "bad notification key");
    }
    set_hidden(&state, &id, Target::Notification(key), true).await
}

async fn key_unhide(
    State(state): State<Arc<AppState>>,
    Path((id, key)): Path<(String, String)>,
) -> Response {
    if !valid_key(&key) {
        return error(StatusCode::BAD_REQUEST, "bad notification key");
    }
    set_hidden(&state, &id, Target::Notification(key), false).await
}

/// An app or channel rule: `{"app": "pkg"}` or `{"channel": "pkg:channel"}`.
#[derive(Deserialize)]
struct RuleReq {
    app: Option<String>,
    channel: Option<String>,
}

impl RuleReq {
    fn target(self) -> Result<Target, &'static str> {
        match (self.app, self.channel) {
            (Some(app), None) if is_valid_package(&app) => Ok(Target::App(app)),
            (None, Some(channel)) => match crate::notifications::split_channel_rule(&channel) {
                Some((pkg, ch)) if is_valid_package(pkg) && valid_key(ch) => {
                    Ok(Target::Channel(channel))
                }
                _ => Err("a channel is PACKAGE:CHANNEL"),
            },
            (Some(_), None) => Err("invalid package name"),
            _ => Err("give an app or a channel"),
        }
    }
}

async fn rule_hide(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<RuleReq>,
) -> Response {
    match req.target() {
        Ok(t) => set_hidden(&state, &id, t, true).await,
        Err(e) => error(StatusCode::BAD_REQUEST, e),
    }
}

async fn rule_unhide(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<RuleReq>,
) -> Response {
    match req.target() {
        Ok(t) => set_hidden(&state, &id, t, false).await,
        Err(e) => error(StatusCode::BAD_REQUEST, e),
    }
}

// --- Do not disturb -----------------------------------------------------------

async fn read_zen(state: &AppState, dev: &AdbDevice) -> Result<u8> {
    let out = shell(state, dev, "settings get global zen_mode").await?;
    parse_zen_mode(&out).with_context(|| format!("unexpected zen_mode: {:?}", out.trim()))
}

fn dnd_json(mode: u8) -> Value {
    json!({ "on": mode != 0, "mode": mode })
}

async fn dnd_get(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let dev = match device_of(&state, &id).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    match read_zen(&state, &dev).await {
        Ok(mode) => Json(dnd_json(mode)).into_response(),
        Err(e) => error(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct DndReq {
    on: bool,
}

async fn dnd_set(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<DndReq>,
) -> Response {
    let dev = match device_of(&state, &id).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    let cmd = format!("cmd notification set_dnd {} 2>&1", dnd_arg(req.on));
    let result = async {
        let out = shell(&state, &dev, &cmd).await?;
        let mode = read_zen(&state, &dev).await?;
        if (mode != 0) != req.on {
            bail!("the device did not change Do not disturb: {}", out.trim());
        }
        Ok(mode)
    }
    .await;
    match result {
        Ok(mode) => Json(dnd_json(mode)).into_response(),
        Err(e) => error(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

// --- Muting an app ------------------------------------------------------------

/// Android 13 made POST_NOTIFICATIONS a runtime permission, which the
/// shell user can revoke and grant again; before that there is no way
/// without root.
const MUTE_MIN_SDK: u32 = 33;

async fn read_muted(state: &AppState, dev: &AdbDevice, pkg: &str) -> Result<(u32, bool)> {
    let out = shell(
        state,
        dev,
        &format!("getprop ro.build.version.sdk; cmd appops get {pkg} POST_NOTIFICATION 2>&1"),
    )
    .await?;
    let (sdk, rest) = out.split_once('\n').unwrap_or((&out, ""));
    Ok((
        sdk.trim().parse().unwrap_or(0),
        parse_notifications_muted(rest),
    ))
}

async fn mute_get(
    State(state): State<Arc<AppState>>,
    Path((id, pkg)): Path<(String, String)>,
) -> Response {
    if !is_valid_package(&pkg) {
        return error(StatusCode::BAD_REQUEST, "invalid package name");
    }
    let dev = match device_of(&state, &id).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    match read_muted(&state, &dev, &pkg).await {
        Ok((sdk, muted)) => {
            Json(json!({ "muted": muted, "supported": sdk >= MUTE_MIN_SDK })).into_response()
        }
        Err(e) => error(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct MuteReq {
    muted: bool,
}

async fn mute_set(
    State(state): State<Arc<AppState>>,
    Path((id, pkg)): Path<(String, String)>,
    Json(req): Json<MuteReq>,
) -> Response {
    if !is_valid_package(&pkg) {
        return error(StatusCode::BAD_REQUEST, "invalid package name");
    }
    if pkg == helper::HELPER_PKG {
        return error(
            StatusCode::BAD_REQUEST,
            "the helper's notifications cannot be muted",
        );
    }
    let dev = match device_of(&state, &id).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    let result = async {
        let (sdk, _) = read_muted(&state, &dev, &pkg).await?;
        if sdk < MUTE_MIN_SDK {
            bail!("muting an app needs Android 13 or newer");
        }
        let verb = if req.muted { "revoke" } else { "grant" };
        let out = shell(
            &state,
            &dev,
            &format!("pm {verb} {pkg} {POST_NOTIFICATIONS} 2>&1"),
        )
        .await?;
        let (_, muted) = read_muted(&state, &dev, &pkg).await?;
        if muted != req.muted {
            let out = out.trim();
            bail!(
                "{}",
                if out.is_empty() {
                    "the device kept the old setting"
                } else {
                    out
                }
            );
        }
        Ok(muted)
    }
    .await;
    match result {
        Ok(muted) => Json(json!({ "muted": muted, "supported": true })).into_response(),
        Err(e) => error(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::adb::{AdbClient, DeviceRegistry};
    use crate::apps::AppCatalog;
    use crate::config::Config;

    async fn serve() -> (String, Arc<AppState>) {
        let dir = std::env::temp_dir().join(format!("adbhub-nm-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = Config {
            cache_dir: dir.clone(),
            ..Config::default()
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
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = super::super::router(state.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (format!("http://{addr}"), state)
    }

    #[tokio::test]
    async fn the_hide_api_stores_keys_and_rules() {
        let (base, state) = serve().await;
        let http = reqwest::Client::new();
        let key = "0|com.x.mail|12|a/b|10123";
        let enc = "0%7Ccom.x.mail%7C12%7Ca%2Fb%7C10123";
        let res = http
            .post(format!("{base}/api/devices/p11/notifications/{enc}/hide"))
            .send()
            .await
            .unwrap();
        assert!(res.status().is_success(), "{}", res.status());
        assert!(state.hidden.rules("p11").notifications.contains(key));
        let rule = |app: Option<&str>, channel: Option<&str>| serde_json::json!({ "app": app, "channel": channel });
        let post = |path: &str, body: serde_json::Value| {
            http.post(format!("{base}/api/devices/p11/notifications/{path}"))
                .json(&body)
                .send()
        };
        assert!(
            post("rules/hide", rule(Some("g.ms"), None))
                .await
                .unwrap()
                .status()
                .is_success()
        );
        assert!(
            post("rules/hide", rule(None, Some("a.b:promo")))
                .await
                .unwrap()
                .status()
                .is_success()
        );
        // Bad rules are refused.
        for bad in [
            rule(Some("not a package!"), None),
            rule(None, Some("nocolon")),
            rule(None, None),
            rule(Some("a.b"), Some("a.b:c")),
        ] {
            let r = post("rules/hide", bad).await.unwrap();
            assert_eq!(r.status(), 400);
        }
        let v: serde_json::Value = http
            .get(format!("{base}/api/devices/p11/notifications/rules"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(v["apps"], serde_json::json!(["g.ms"]));
        assert_eq!(v["channels"], serde_json::json!(["a.b:promo"]));
        assert_eq!(v["notifications"], serde_json::json!([key]));
        assert!(
            v["system_packages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p == "android")
        );
        // Unhide takes each one out again.
        let res = http
            .post(format!("{base}/api/devices/p11/notifications/{enc}/unhide"))
            .send()
            .await
            .unwrap();
        assert!(res.status().is_success());
        assert!(
            post("rules/unhide", rule(Some("g.ms"), None))
                .await
                .unwrap()
                .status()
                .is_success()
        );
        assert!(
            post("rules/unhide", rule(None, Some("a.b:promo")))
                .await
                .unwrap()
                .status()
                .is_success()
        );
        assert!(state.hidden.rules("p11").is_empty());
    }

    #[test]
    fn a_tap_on_a_gone_notification_launches_the_app() {
        let gone: anyhow::Error = Gone.into();
        let open = Command::Open {
            key: "0|de.traderepublic.app|7|null|10123".into(),
        };
        assert_eq!(
            launch_fallback(&open, &gone).as_deref(),
            Some("de.traderepublic.app")
        );
        // Not for other failures, other commands or odd keys.
        assert_eq!(launch_fallback(&open, &anyhow::anyhow!("timeout")), None);
        let dismiss = Command::Dismiss {
            key: "0|a.b|1|null|1".into(),
        };
        assert_eq!(launch_fallback(&dismiss, &gone), None);
        let bad = Command::Open {
            key: "0|a b;rm|1|null|1".into(),
        };
        assert_eq!(launch_fallback(&bad, &gone), None);
        let short = Command::Open {
            key: "nokey".into(),
        };
        assert_eq!(launch_fallback(&short, &gone), None);
    }

    #[test]
    fn the_helper_wording_is_recognised_in_one_place() {
        assert!(is_gone_message("the notification is gone"));
        assert!(!is_gone_message("this notification has no action on tap"));
        assert_eq!(GONE_MESSAGE, Gone.to_string());
    }

    #[test]
    fn launch_output_is_judged() {
        assert!(
            check_launch_output("Events injected: 1\n## Network stats: elapsed time=9ms").is_ok()
        );
        let e = check_launch_output("** No activities found to run, monkey aborted.").unwrap_err();
        assert!(plain_reason(&e).contains("not installed"));
        assert!(check_launch_output("Error: Unable to connect").is_err());
    }

    #[test]
    fn reasons_are_plain_language() {
        let gone: anyhow::Error = Gone.into();
        assert_eq!(
            plain_reason(&gone),
            "the notification is no longer on the device"
        );
        let off = anyhow::anyhow!("device 'x' not found");
        assert_eq!(plain_reason(&off), "the device is offline");
        let slow = anyhow::anyhow!("the device did not answer in time");
        assert_eq!(plain_reason(&slow), "the device did not answer in time");
        let raw = anyhow::anyhow!("java.lang.SecurityException: weird");
        assert!(!plain_reason(&raw).contains("Exception"));
    }

    #[test]
    fn the_view_event_carries_the_rules_and_system_packages() {
        let cfg = Config::default();
        assert!(system_packages(&cfg.notifications).contains(&"android".to_owned()));
    }
}
