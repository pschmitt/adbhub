use std::convert::Infallible;
use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, Uri, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use rust_embed::Embed;
use serde::Deserialize;
use serde_json::json;
use tokio_stream::wrappers::ReceiverStream;
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;
use tracing::{debug, info, warn};

use crate::adb::DeviceRegistry;
use crate::apps::AppCatalog;
use crate::config::Config;
use crate::declaroid::{DeclaroidAction, spawn_declaroid};
use crate::scrcpy::{self, ControlEvent, ScrcpyOptions};

#[derive(Embed)]
#[folder = "web/dist"]
struct WebAssets;

const LOGO_SVG: &str = include_str!("../../assets/logo.svg");

pub struct AppState {
    pub config: Config,
    pub registry: Arc<DeviceRegistry>,
    pub apps: AppCatalog,
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        // Health & device API
        .route("/api/health", get(health))
        .route("/api/devices", get(list_devices))
        .route("/api/devices/{id}/reconnect", post(reconnect_device))
        .route("/api/devices/{id}/apps", get(list_apps))
        .route("/api/devices/{id}/apps/{pkg}/icon.png", get(app_icon))
        // Declaroid SSE endpoints
        .route("/api/devices/{id}/declaroid/diff", get(declaroid_diff))
        .route("/api/devices/{id}/declaroid/apply", post(declaroid_apply))
        // WebSockets
        .route("/api/ws/events", get(ws_events))
        .route("/api/ws/scrcpy/{id}", get(ws_scrcpy))
        // Root PWA assets
        .route("/manifest.webmanifest", get(root_manifest))
        .route("/sw.js", get(root_sw))
        .route("/icon.svg", get(root_icon_svg))
        // Per-remote-app PWA / WebAPK routes
        .route("/app/{device}/{pkg}", get(remote_app_index))
        .route("/app/{device}/{pkg}/", get(remote_app_index))
        .route(
            "/app/{device}/{pkg}/manifest.webmanifest",
            get(remote_app_manifest),
        )
        .route("/app/{device}/{pkg}/icon.png", get(remote_app_icon))
        .route("/app/{device}/{pkg}/sw.js", get(remote_app_sw))
        // Embedded SPA fallback
        .fallback(serve_spa)
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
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

async fn reconnect_device(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let Some(cfg) = state.config.devices.get(&id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("unknown configured device: {id}") })),
        )
            .into_response();
    };
    let mut results = Vec::new();
    for target in &cfg.connect {
        match state.registry.adb().connect(target).await {
            Ok(msg) => results.push(json!({ "target": target, "ok": true, "message": msg.trim() })),
            Err(err) => {
                results.push(json!({ "target": target, "ok": false, "message": err.to_string() }))
            }
        }
    }
    let _ = state.registry.refresh_once().await;
    Json(json!({ "device": id, "results": results })).into_response()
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
            state.registry.adb(),
            &id,
            &dev.serial,
            q.refresh.unwrap_or(false),
        )
        .await
    {
        Ok(apps) => Json(apps).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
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
    let badge = q.badge.unwrap_or(true);
    match state.apps.get_icon_png(&id, &pkg, badge).await {
        Ok(png) => (
            [
                (header::CONTENT_TYPE, "image/png"),
                (header::CACHE_CONTROL, "public, max-age=3600"),
            ],
            png,
        )
            .into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
}

async fn declaroid_diff(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    run_declaroid_sse(state, id, DeclaroidAction::Diff).await
}

#[derive(Deserialize, Default)]
struct DeclaroidApplyQuery {
    enforce: Option<bool>,
}

async fn declaroid_apply(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<DeclaroidApplyQuery>,
) -> Response {
    run_declaroid_sse(
        state,
        id,
        DeclaroidAction::Apply {
            enforce: q.enforce.unwrap_or(false),
        },
    )
    .await
}

async fn run_declaroid_sse(state: Arc<AppState>, id: String, action: DeclaroidAction) -> Response {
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
    let cfg_path = state
        .config
        .devices
        .get(&id)
        .and_then(|d| d.declaroid_config.as_deref())
        .or(state.config.declaroid_config.as_deref());

    let rx = match spawn_declaroid(&state.config.declaroid_bin, cfg_path, &dev.serial, action) {
        Ok(rx) => rx,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": err.to_string() })),
            )
                .into_response();
        }
    };

    let stream =
        ReceiverStream::new(rx).map(|line| Ok::<Event, Infallible>(Event::default().data(line)));
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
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

    let mut rx = state.registry.subscribe();
    loop {
        tokio::select! {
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

async fn ws_scrcpy(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(opts): Query<ScrcpyOptions>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws_scrcpy(socket, state, id, opts))
}

async fn handle_ws_scrcpy(
    socket: WebSocket,
    state: Arc<AppState>,
    id: String,
    opts: ScrcpyOptions,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();

    let dev = match state.registry.resolve(&id).await {
        Ok(d) => d,
        Err(err) => {
            let _ = ws_tx
                .send(Message::Text(
                    json!({ "type": "error", "message": err.to_string() })
                        .to_string()
                        .into(),
                ))
                .await;
            return;
        }
    };

    let jar = match scrcpy::find_scrcpy_server_jar(state.config.scrcpy_server_jar.as_deref()) {
        Ok(p) => p,
        Err(err) => {
            let _ = ws_tx
                .send(Message::Text(
                    json!({ "type": "error", "message": err.to_string() })
                        .to_string()
                        .into(),
                ))
                .await;
            return;
        }
    };

    let mut session = match scrcpy::start_session(
        state.registry.adb(),
        &dev.serial,
        &jar,
        &state.config.scrcpy_server_version,
        &opts,
    )
    .await
    {
        Ok(s) => s,
        Err(err) => {
            warn!(%id, "scrcpy start failed: {err}");
            let _ = ws_tx
                .send(Message::Text(
                    json!({ "type": "error", "message": err.to_string() })
                        .to_string()
                        .into(),
                ))
                .await;
            return;
        }
    };

    info!(%id, codec = %session.meta.codec, w = session.meta.width, h = session.meta.height, "scrcpy session active");
    if let Ok(meta_json) = serde_json::to_string(&json!({
        "type": "meta",
        "meta": session.meta,
    })) && ws_tx.send(Message::Text(meta_json.into())).await.is_err()
    {
        return;
    }

    let is_v5 = session.is_v5;
    let mut current_meta = session.meta.clone();
    let video_task = tokio::spawn(async move {
        loop {
            match scrcpy::read_video_packet(&mut session.video, is_v5).await {
                Ok(scrcpy::VideoPacket::Media(packet)) => {
                    if ws_tx.send(Message::Binary(packet.into())).await.is_err() {
                        break;
                    }
                }
                Ok(scrcpy::VideoPacket::Resize { width, height }) => {
                    current_meta.width = width;
                    current_meta.height = height;
                    if let Ok(meta_json) = serde_json::to_string(&json!({
                        "type": "meta",
                        "meta": current_meta,
                    })) && ws_tx.send(Message::Text(meta_json.into())).await.is_err()
                    {
                        break;
                    }
                }
                Err(err) => {
                    debug!("scrcpy video stream ended: {err}");
                    break;
                }
            }
        }
    });

    while let Some(Ok(msg)) = ws_rx.next().await {
        match msg {
            Message::Text(text) => {
                if let Ok(event) = serde_json::from_str::<ControlEvent>(&text)
                    && let Err(err) = scrcpy::send_control(&mut session.control, &event).await
                {
                    debug!("scrcpy control write failed: {err}");
                    break;
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    video_task.abort();
    info!(%id, "scrcpy session closed");
}

// --- Root & per-remote-app PWA / WebAPK routes ------------------------------

async fn root_manifest() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/manifest+json")],
        Json(json!({
            "name": "adbhub",
            "short_name": "adbhub",
            "start_url": "/",
            "scope": "/",
            "display": "standalone",
            "background_color": "#0f172a",
            "theme_color": "#0f172a",
            "icons": [
                {
                    "src": "/icon.svg",
                    "sizes": "any",
                    "type": "image/svg+xml",
                    "purpose": "any maskable"
                }
            ]
        })),
    )
}

async fn root_sw() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/javascript")],
        "self.addEventListener('install', () => self.skipWaiting());\nself.addEventListener('activate', (e) => e.waitUntil(self.clients.claim()));\nself.addEventListener('fetch', () => {});\n",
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
    let icon = format!("/app/{device}/{pkg}/icon.png");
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

async fn remote_app_icon(
    State(state): State<Arc<AppState>>,
    Path((device, pkg)): Path<(String, String)>,
) -> Response {
    match state.apps.get_icon_png(&device, &pkg, true).await {
        Ok(png) => (
            [
                (header::CONTENT_TYPE, "image/png"),
                (header::CACHE_CONTROL, "public, max-age=3600"),
            ],
            png,
        )
            .into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
}

async fn remote_app_sw() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/javascript")],
        "self.addEventListener('install', () => self.skipWaiting());\nself.addEventListener('activate', (e) => e.waitUntil(self.clients.claim()));\nself.addEventListener('fetch', () => {});\n",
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

    let manifest_tag =
        format!(r#"<link rel="manifest" href="/app/{device}/{pkg}/manifest.webmanifest" />"#);
    let icon_tag = format!(r#"<link rel="icon" href="/app/{device}/{pkg}/icon.png" />"#);
    let sw_meta = format!(r#"<meta name="adbhub-sw" content="/app/{device}/{pkg}/sw.js" />"#);

    html = html.replace(
        r#"<link rel="manifest" href="/manifest.webmanifest" />"#,
        &format!("{manifest_tag}\n    {icon_tag}\n    {sw_meta}"),
    );
    html = html.replace(
        "<title>adbhub</title>",
        &format!("<title>{app_label} ({device})</title>"),
    );

    Html(html).into_response()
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
            return ([(header::CONTENT_TYPE, mime.as_ref().to_owned())], bytes).into_response();
        }
    }

    if let Some(file) = WebAssets::get(rel) {
        let mime = mime_guess::from_path(rel).first_or_octet_stream();
        return (
            [(header::CONTENT_TYPE, mime.as_ref().to_owned())],
            file.data.into_owned(),
        )
            .into_response();
    }

    // SPA client-side routing fallback
    if let Some(html) = load_index_html(&state).await {
        return Html(html).into_response();
    }
    (StatusCode::NOT_FOUND, "not found").into_response()
}
