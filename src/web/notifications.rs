//! The notification manager: a live stream of a device's notifications
//! with commands (WebSocket), a cross-device summary for the dashboard,
//! Do not disturb and muting an app.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum::Json;
use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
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
use crate::notifications::{
    Command, Event, Request, dnd_arg, parse_notifications_muted, parse_zen_mode, summarize,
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
    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(l)) => {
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
            bail!("{}", v["error"].as_str().unwrap_or("the device refused"));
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
    let req = match Request::for_command(1, cmd) {
        Ok(r) => r,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    // Mark first: the device's removal event can beat the command's result.
    // The browser's copy is already gone, so no close push for this one.
    let tag = format!("{id}/{key}");
    state.push.mark_web_origin(&tag);
    match run_command(&state, &id, &req).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => {
            state.push.take_web_origin(&tag);
            error(StatusCode::BAD_GATEWAY, format!("{e:#}"))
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

async fn summary(State(state): State<Arc<AppState>>) -> Json<Value> {
    let devices = state.registry.snapshot().await;
    let reads = devices.iter().filter(|d| d.online).map(|d| {
        let state = state.clone();
        let id = d.id.clone();
        async move {
            let res = tokio::time::timeout(SUMMARY_TIMEOUT, read_snapshot(&state, &id)).await;
            match res {
                Ok(Ok(events)) => {
                    let s = summarize(&events, helper::HELPER_PKG);
                    json!({ "device": id, "available": true, "summary": s })
                }
                _ => json!({ "device": id, "available": false }),
            }
        }
    });
    Json(Value::Array(futures_util::future::join_all(reads).await))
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
