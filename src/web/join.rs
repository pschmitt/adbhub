//! Joining the hub with the helper app (`crate::join`, `docs/join.md`).
//!
//! Signed-in: `/api/joins` (list, codes, remove). Everything under `/join` and
//! `/api/join/` is reachable without a session (`auth::is_public`) and checks a
//! one-time code or the phone's own credential here.
//!
//! The control WebSocket carries text lines. Hub to phone: `OPEN <id> adb|pair`,
//! `ADB <state>`, `PAIRED`, `PAIR_FAILED <why>`. Phone to hub: `READY` (adbd
//! listens, connect to it) and `PAIR <code>` (its pairing service is open).

use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::sync::mpsc;
use tracing::{debug, info};

use super::AppState;
use crate::auth::{forwarded_https, request_host};
use crate::join::JoinError;

/// The hub pings the phone this often; it keeps NAT and proxy timeouts away.
const PING_EVERY: Duration = Duration::from_secs(45);
/// A phone that said nothing for this long is gone.
const SILENT_MAX: Duration = Duration::from_secs(120);
const RELAY_BUF: usize = 64 * 1024;

const PAGE: &str = include_str!("join.html");

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/joins", get(list))
        .route("/api/joins/codes", post(create_code))
        .route("/api/joins/{id}", delete(remove))
        .route("/join", get(page))
        .route("/join/helper.apk", get(helper_apk))
        .route("/join/start", get(start))
        .route(
            "/api/join/redeem",
            post(redeem).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/api/join/leave", post(leave))
        .route("/api/join/control", get(control))
        .route("/api/join/data/{open}", get(data))
}

fn failed(status: StatusCode, error: impl std::fmt::Display) -> Response {
    (status, Json(json!({ "error": error.to_string() }))).into_response()
}

impl IntoResponse for JoinError {
    fn into_response(self) -> Response {
        let status = match self {
            Self::BadCode => StatusCode::FORBIDDEN,
            Self::TooMany | Self::TooManyCodes => StatusCode::TOO_MANY_REQUESTS,
            Self::Store => StatusCode::INTERNAL_SERVER_ERROR,
        };
        failed(status, self)
    }
}

// ---------------------------------------------------------------- signed in

async fn list(State(state): State<Arc<AppState>>) -> Response {
    Json(state.joins.list()).into_response()
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct CodeRequest {
    /// The configured device the phone is; none: a device of its own.
    #[serde(default)]
    pub device: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeReply {
    pub code: String,
    /// The link to open on the phone; what the QR code holds.
    pub url: String,
    /// Seconds.
    pub expires_in: u64,
}

/// The hub's address for phones: `web.public_url`, else where the request came in.
fn hub_url(public_url: Option<&str>, headers: &HeaderMap) -> Option<String> {
    if let Some(url) = public_url {
        return Some(url.trim_end_matches('/').to_owned());
    }
    let scheme = if forwarded_https(headers) {
        "https"
    } else {
        "http"
    };
    Some(format!("{scheme}://{}", request_host(&[], headers)?))
}

async fn create_code(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CodeRequest>,
) -> Response {
    let device = req.device.filter(|d| !d.is_empty());
    if let Some(device) = &device
        && !state.config.devices.contains_key(device)
    {
        return failed(
            StatusCode::NOT_FOUND,
            format!("{device} is not a configured device"),
        );
    }
    let Some(base) = hub_url(state.config.web.public_url.as_deref(), &headers) else {
        return failed(StatusCode::BAD_REQUEST, "the request names no host");
    };
    match state.joins.create_code(device) {
        Ok(code) => (
            [(header::CACHE_CONTROL, "no-store")],
            Json(CodeReply {
                url: format!("{base}/join#{}", code.code),
                code: code.code,
                expires_in: code.expires_in.as_secs(),
            }),
        )
            .into_response(),
        Err(err) => err.into_response(),
    }
}

/// Where the helper sends someone who typed only the hub's address: past the
/// sign-in, on to the join page with a fresh code.
async fn start(State(state): State<Arc<AppState>>) -> Response {
    match state.joins.create_code(None) {
        Ok(code) => (
            [(header::CACHE_CONTROL, "no-store")],
            Redirect::to(&format!("/join#{}", code.code)),
        )
            .into_response(),
        Err(err) => err.into_response(),
    }
}

/// Revokes `id` and drops its connection from the adb server.
async fn drop_phone(state: &AppState, id: &str) -> Response {
    let serial = state.joins.serial(id);
    match state.joins.remove(id) {
        Ok(true) => {
            if let Some(serial) = serial {
                let _ = state.registry.adb().disconnect(&serial).await;
                let _ = state.registry.refresh_once().await;
            }
            Json(json!({ "ok": true })).into_response()
        }
        Ok(false) => failed(StatusCode::NOT_FOUND, "no such joined phone"),
        Err(err) => failed(StatusCode::INTERNAL_SERVER_ERROR, format!("{err:#}")),
    }
}

async fn remove(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    drop_phone(&state, &id).await
}

// ------------------------------------------------------------------- phones

async fn page() -> Response {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_FRAME_OPTIONS, "DENY"),
        ],
        Html(PAGE),
    )
        .into_response()
}

async fn helper_apk() -> Response {
    (
        [
            (
                header::CONTENT_TYPE,
                "application/vnd.android.package-archive",
            ),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"adbhub-helper.apk\"",
            ),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        crate::helper::HELPER_APK,
    )
        .into_response()
}

#[derive(Deserialize)]
struct RedeemRequest {
    code: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    model: String,
}

async fn redeem(State(state): State<Arc<AppState>>, Json(req): Json<RedeemRequest>) -> Response {
    match state.joins.redeem(&req.code, &req.name, &req.model).await {
        Ok(cred) => ([(header::CACHE_CONTROL, "no-store")], Json(cred)).into_response(),
        Err(err) => err.into_response(),
    }
}

/// The phone whose credential the request carries.
fn phone(state: &AppState, headers: &HeaderMap) -> Result<String, Box<Response>> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default();
    state.joins.authenticate(token.trim()).map_err(|err| {
        Box::new(match err {
            // Tells the app that it was removed.
            JoinError::BadCode => failed(StatusCode::UNAUTHORIZED, "this phone is not joined"),
            err => err.into_response(),
        })
    })
}

async fn leave(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    match phone(&state, &headers) {
        Ok(id) => drop_phone(&state, &id).await,
        Err(res) => *res,
    }
}

async fn control(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    match phone(&state, &headers) {
        Ok(id) => ws
            .max_message_size(4096)
            .on_upgrade(move |socket| run_control(state, id, socket)),
        Err(res) => *res,
    }
}

async fn run_control(state: Arc<AppState>, id: String, mut socket: WebSocket) {
    let (tx, mut rx) = mpsc::channel::<String>(16);
    let Some(generation) = state.joins.attach(&id, tx) else {
        return;
    };
    info!(%id, "joined phone connected");
    // Answers of the background tasks; only `rx` ends when the phone is removed.
    let (answers, mut replies) = mpsc::channel::<String>(4);
    let mut connecting: Option<tokio::task::JoinHandle<()>> = None;
    let mut ping = tokio::time::interval(PING_EVERY);
    let mut heard = tokio::time::Instant::now();
    loop {
        let out = tokio::select! {
            line = rx.recv() => match line {
                Some(line) => Message::Text(line.into()),
                // Removed, or connected again.
                None => break,
            },
            Some(line) = replies.recv() => Message::Text(line.into()),
            _ = ping.tick() => {
                if heard.elapsed() > SILENT_MAX {
                    break;
                }
                // The adb server forgets its connections when it restarts.
                if state.joins.worked(&id)
                    && connecting.as_ref().is_none_or(|t| t.is_finished())
                {
                    connecting = Some(tokio::spawn(reconnect(
                        state.clone(), id.clone(), answers.clone(),
                    )));
                }
                Message::Ping(Default::default())
            }
            msg = socket.recv() => {
                let Some(Ok(msg)) = msg else { break };
                heard = tokio::time::Instant::now();
                if let Message::Text(line) = msg {
                    match line.split_once(' ') {
                        None if line.as_str() == "READY" => {
                            if let Some(old) = connecting.take() {
                                old.abort();
                            }
                            connecting = Some(tokio::spawn(connect(
                                state.clone(), id.clone(), answers.clone(),
                            )));
                        }
                        Some(("PAIR", code)) => {
                            tokio::spawn(pair(
                                state.clone(), id.clone(), code.trim().to_owned(), answers.clone(),
                            ));
                        }
                        _ => debug!(%id, "joined phone: unknown message"),
                    }
                }
                continue;
            }
        };
        if socket.send(out).await.is_err() {
            break;
        }
    }
    if let Some(task) = connecting {
        task.abort();
    }
    let _ = socket.send(Message::Close(None)).await;
    let serial = state.joins.serial(&id);
    if state.joins.detach(&id, generation) {
        info!(%id, "joined phone disconnected");
        if let Some(serial) = serial {
            let _ = state.registry.adb().disconnect(&serial).await;
            let _ = state.registry.refresh_once().await;
        }
    }
}

/// Connects again when the hub's adb server no longer knows the phone.
async fn reconnect(state: Arc<AppState>, id: String, answers: mpsc::Sender<String>) {
    let Some(serial) = state.joins.serial(&id) else {
        return;
    };
    match state.registry.adb().list_devices().await {
        Ok(all) if all.iter().any(|d| d.serial == serial) => {}
        _ => connect(state, id, answers).await,
    }
}

/// Connects the hub's adb to the phone, telling the phone how that goes. Tries again
/// when it fails: right after an update of the helper the adb server may still be busy
/// with the end of the old connection.
async fn connect(state: Arc<AppState>, id: String, answers: mpsc::Sender<String>) {
    for wait in [1, 3, 10, 0] {
        let now = try_connect(&state, &id).await;
        let done = now == "device" || now == "unauthorized";
        if answers.send(format!("ADB {now}")).await.is_err() || done {
            return;
        }
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
}

/// One attempt; the state adb reports for the phone then.
async fn try_connect(state: &AppState, id: &str) -> String {
    let Some(serial) = state.joins.serial(id) else {
        return "offline".to_owned();
    };
    let adb = state.registry.adb();
    // Its port on the phone may have changed: start over.
    let _ = adb.disconnect(&serial).await;
    let refused = adb.connect(&serial).await.err();
    if let Some(err) = &refused {
        debug!(%id, "adb connect to the joined phone: {err}");
    }
    let mut now = "offline".to_owned();
    for _ in 0..20 {
        now = adb
            .list_devices()
            .await
            .ok()
            .and_then(|all| all.into_iter().find(|d| d.serial == serial))
            .map_or_else(|| "offline".to_owned(), |d| d.state);
        if now == "device" || now == "unauthorized" || refused.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let _ = state.registry.refresh_once().await;
    if now == "device" {
        state.joins.set_worked(id);
        // Doze would cut the helper's connection while the phone lies idle.
        let cmd = format!("cmd deviceidle whitelist +{}", crate::helper::HELPER_PKG);
        if let Err(err) = adb.shell(&serial, &cmd).await {
            debug!(%id, "battery exemption for the helper: {err}");
        }
    }
    now
}

async fn pair(state: Arc<AppState>, id: String, code: String, answers: mpsc::Sender<String>) {
    let reply = match state.joins.pair(&id, state.registry.adb(), &code).await {
        Ok(_) => {
            info!(%id, "paired with the joined phone");
            "PAIRED".to_owned()
        }
        Err(err) => format!("PAIR_FAILED {}", format!("{err:#}").replace('\n', " ")),
    };
    let _ = answers.send(reply).await;
}

async fn data(
    State(state): State<Arc<AppState>>,
    Path(open): Path<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let id = match phone(&state, &headers) {
        Ok(id) => id,
        Err(res) => return *res,
    };
    let Some(waiter) = state.joins.claim(&id, &open) else {
        return failed(StatusCode::NOT_FOUND, "nobody waits for this connection");
    };
    ws.max_message_size(1024 * 1024)
        .on_upgrade(move |socket| async move {
            let (ours, theirs) = tokio::io::duplex(RELAY_BUF);
            if waiter.send(theirs).is_ok() {
                relay(socket, ours).await;
            }
        })
}

/// Copies between a data WebSocket (binary messages) and the hub's side of it,
/// until either ends.
async fn relay(socket: WebSocket, local: DuplexStream) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (mut read, mut write) = tokio::io::split(local);
    let up = async {
        let mut buf = vec![0u8; RELAY_BUF];
        let mut ping = tokio::time::interval(PING_EVERY);
        loop {
            // `read` is cancel safe: nothing is lost when the ping wins.
            let msg = tokio::select! {
                n = read.read(&mut buf) => match n {
                    Ok(n) if n > 0 => Message::Binary(buf[..n].to_vec().into()),
                    _ => break,
                },
                _ = ping.tick() => Message::Ping(Default::default()),
            };
            if ws_tx.send(msg).await.is_err() {
                break;
            }
        }
        let _ = ws_tx.close().await;
    };
    let down = async {
        while let Some(Ok(msg)) = ws_rx.next().await {
            match msg {
                Message::Binary(chunk) => {
                    if write.write_all(&chunk).await.is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
    };
    tokio::select! {
        () = up => {}
        () = down => {}
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::adb::{AdbClient, DeviceRegistry};
    use crate::apps::AppCatalog;
    use crate::config::Config;

    async fn serve(name: &str) -> (String, Arc<AppState>) {
        let dir = std::env::temp_dir().join(format!("adbhub-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config {
            cache_dir: dir.clone(),
            ..Config::default()
        };
        cfg.devices.insert("px5".into(), Default::default());
        let registry = DeviceRegistry::new(
            AdbClient::new("127.0.0.1:1"),
            BTreeMap::new(),
            cfg.devices.clone(),
            Vec::new(),
        );
        let joins = crate::join::JoinHub::load(&dir).await.unwrap();
        registry.set_joins(joins.clone());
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
            joins,
            registry,
            config: cfg,
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = super::super::router(state.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (format!("http://{addr}"), state)
    }

    #[test]
    fn the_link_names_the_public_address() {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "10.0.0.1:8080".parse().unwrap());
        assert_eq!(hub_url(None, &h).unwrap(), "http://10.0.0.1:8080");
        h.insert("x-forwarded-proto", "https".parse().unwrap());
        h.insert("x-forwarded-host", "adb.example.com".parse().unwrap());
        assert_eq!(hub_url(None, &h).unwrap(), "https://adb.example.com");
        assert_eq!(
            hub_url(Some("https://hub.example.com/"), &h).unwrap(),
            "https://hub.example.com"
        );
    }

    #[tokio::test]
    async fn a_phone_joins_and_leaves() {
        let (base, state) = serve("join-api").await;
        let http = reqwest::Client::new();
        let post = |path: &str| http.post(format!("{base}{path}"));

        let res = post("/api/joins/codes")
            .json(&json!({ "device": "nope" }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 404);
        let code: CodeReply = post("/api/joins/codes")
            .json(&json!({ "device": "px5" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(code.url, format!("{base}/join#{}", code.code));

        let body = json!({ "code": code.code, "name": "Phone", "model": "Pixel 5" });
        let cred: crate::join::Credential = post("/api/join/redeem")
            .json(&body)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let again = post("/api/join/redeem").json(&body).send().await.unwrap();
        assert_eq!(again.status(), 403);
        assert_eq!(state.joins.list()[0].device.as_deref(), Some("px5"));

        let leave = |token: &str| post("/api/join/leave").bearer_auth(token).send();
        assert_eq!(leave("wrong").await.unwrap().status(), 401);
        assert_eq!(leave(&cred.token).await.unwrap().status(), 200);
        assert!(state.joins.list().is_empty());
        assert_eq!(leave(&cred.token).await.unwrap().status(), 401);
    }

    #[tokio::test]
    async fn the_page_and_the_apk_are_served() {
        let (base, _state) = serve("join-page").await;
        let page = reqwest::get(format!("{base}/join")).await.unwrap();
        assert_eq!(page.headers()["referrer-policy"], "no-referrer");
        assert!(page.text().await.unwrap().contains("adbhub://join"));
        let apk = reqwest::get(format!("{base}/join/helper.apk"))
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert!(apk.starts_with(b"PK"));
    }
}
