//! The network scan API (see `docs/scan.md`):
//!
//! * `GET /api/scan`: the cached results of every host.
//! * `POST /api/scan` `{host?, subnets?, ports?}`: scan and stream `progress`,
//!   `result`, `error` and `done` as server-sent events.
//! * `POST /api/scan/dismiss` `{host?, target, undo?}`: hide (or restore) a result.
//! * `POST /api/scan/connect` `{host?, target}`: `adb connect` on that host.

use std::convert::Infallible;
use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use serde_json::json;
use tokio_stream::wrappers::ReceiverStream;

use super::AppState;
use crate::scan::api::{Overview, ScanEvent, ScanRequest, TargetRequest};
use crate::scan::hub::ScanHub;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/scan", get(overview).post(run))
        .route("/api/scan/dismiss", post(dismiss))
        .route("/api/scan/connect", post(connect))
}

fn error(status: StatusCode, message: impl std::fmt::Display) -> Response {
    (status, Json(json!({ "error": message.to_string() }))).into_response()
}

fn hub(state: &AppState) -> Result<&Arc<ScanHub>, Response> {
    state.scan.as_ref().ok_or_else(|| {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            "scanning is disabled on this hub (scan.enable)",
        )
    })
}

async fn overview(State(state): State<Arc<AppState>>) -> Response {
    match &state.scan {
        Some(hub) => Json(hub.overview().await).into_response(),
        None => Json(Overview::disabled()).into_response(),
    }
}

async fn run(State(state): State<Arc<AppState>>, Json(req): Json<ScanRequest>) -> Response {
    let hub = match hub(&state) {
        Ok(h) => h.clone(),
        Err(resp) => return resp,
    };
    let host = match hub.host(req.host.as_deref()) {
        Ok(h) => h,
        Err(err) => return error(StatusCode::BAD_REQUEST, err),
    };
    let (tx, rx) = tokio::sync::mpsc::channel::<ScanEvent>(64);
    tokio::spawn(async move {
        let progress_tx = tx.clone();
        let progress = move |p| {
            let _ = progress_tx.try_send(ScanEvent::Progress(p));
        };
        match hub.run(&host, &req.opts, true, &progress).await {
            Ok(reply) => {
                let outcome = hub.outcome(&host, reply.problems).await;
                let _ = tx.send(ScanEvent::Result(outcome)).await;
            }
            Err(err) => {
                let _ = tx.send(ScanEvent::Error(format!("{err:#}"))).await;
            }
        }
    });
    let stream = ReceiverStream::new(rx)
        .map(|ev| {
            let (name, data) = ev.sse();
            Event::default().event(name).data(data)
        })
        .chain(futures_util::stream::once(async {
            Event::default().event("done").data("{}")
        }))
        .map(Ok::<Event, Infallible>);
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

async fn dismiss(State(state): State<Arc<AppState>>, Json(req): Json<TargetRequest>) -> Response {
    let hub = match hub(&state) {
        Ok(h) => h,
        Err(resp) => return resp,
    };
    let result = hub
        .host(req.host.as_deref())
        .and_then(|host| hub.dismiss(&host, req.target.trim(), req.undo));
    match result {
        Ok(changed) => Json(json!({ "ok": true, "changed": changed })).into_response(),
        Err(err) => error(StatusCode::BAD_REQUEST, err),
    }
}

async fn connect(State(state): State<Arc<AppState>>, Json(req): Json<TargetRequest>) -> Response {
    let hub = match hub(&state) {
        Ok(h) => h,
        Err(resp) => return resp,
    };
    let host = match hub.host(req.host.as_deref()) {
        Ok(h) => h,
        Err(err) => return error(StatusCode::BAD_REQUEST, err),
    };
    match hub.connect(&host, req.target.trim()).await {
        Ok(message) => Json(json!({ "ok": true, "message": message })).into_response(),
        Err(err) => error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
    }
}
