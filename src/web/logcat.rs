//! The device log over HTTP: a Server-Sent Events stream with server-side
//! filtering, a plain-text download, clearing the buffers and the foreground app.

use std::convert::Infallible;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use super::{AppState, ConfirmQuery, connect_gate};
use crate::logcat::Query as LogQuery;
use crate::logcat::procs;
use crate::logcat::query::{BUFFERS, Plan};
use crate::logcat::stream::{self, Item};
use crate::logcat::timespec::DeviceClock;

/// Most of a download: a dump of a long-running device is huge.
const DOWNLOAD_MAX_BYTES: usize = 32 * 1024 * 1024;

fn error(status: StatusCode, message: impl ToString) -> Response {
    (status, Json(json!({ "error": message.to_string() }))).into_response()
}

struct Target {
    adb: crate::adb::AdbClient,
    serial: String,
    clock: DeviceClock,
    plan: Plan,
}

/// The device, its clock and the compiled filter; an error response otherwise.
async fn target(
    state: &AppState,
    id: &str,
    confirmed: Option<&str>,
    query: &LogQuery,
) -> Result<Target, Response> {
    let needs = super::confirm_of(state, id).await.connect;
    connect_gate(needs, id, confirmed).map_err(|message| {
        (
            StatusCode::CONFLICT,
            Json(json!({ "error": message, "confirm": "connect" })),
        )
            .into_response()
    })?;
    let dev = state
        .registry
        .resolve(id)
        .await
        .map_err(|err| error(StatusCode::NOT_FOUND, err))?;
    let adb = state.registry.adb_for(&dev).clone();
    let clock = stream::device_clock(&adb, &dev.serial).await;
    let plan = query
        .compile(&clock)
        .map_err(|err| error(StatusCode::BAD_REQUEST, format!("{err:#}")))?;
    Ok(Target {
        adb,
        serial: dev.serial,
        clock,
        plan,
    })
}

/// GET /api/devices/{id}/logcat
pub async fn stream(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<LogQuery>,
    Query(confirm): Query<ConfirmQuery>,
) -> Response {
    let t = match target(&state, &id, confirm.confirmed.as_deref(), &query).await {
        Ok(t) => t,
        Err(resp) => return resp,
    };
    let hello = Event::default().event("hello").data(
        json!({
            "command": t.plan.command(),
            "device_time": t.clock.now.display(),
            "year": t.clock.now.year,
        })
        .to_string(),
    );
    let (tx, rx) = mpsc::channel(64);
    tokio::spawn(stream::run(t.adb, t.serial, t.plan, t.clock, tx, true));
    let events = futures_util::stream::once(async move { hello }).chain(
        ReceiverStream::new(rx).map(|item| match item {
            Item::Entries(batch) => Event::default()
                .event("entries")
                .data(serde_json::to_string(&batch).unwrap_or_else(|_| "[]".into())),
            Item::Dropped(n) => Event::default()
                .event("dropped")
                .data(json!({ "n": n }).to_string()),
            Item::Error(message) => Event::default()
                .event("error")
                .data(json!({ "message": message }).to_string()),
            Item::End => Event::default().event("end").data("{}"),
        }),
    );
    Sse::new(events.map(Ok::<Event, Infallible>))
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// GET /api/devices/{id}/logcat/download: what the filter selects, as text.
pub async fn download(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(mut query): Query<LogQuery>,
    Query(confirm): Query<ConfirmQuery>,
) -> Response {
    query.dump = Some("1".into());
    let t = match target(&state, &id, confirm.confirmed.as_deref(), &query).await {
        Ok(t) => t,
        Err(resp) => return resp,
    };
    let (tx, mut rx) = mpsc::channel(64);
    let task = tokio::spawn(stream::run(t.adb, t.serial, t.plan, t.clock, tx, false));
    let mut text = String::new();
    let mut truncated = false;
    'read: while let Some(item) = rx.recv().await {
        match item {
            Item::Entries(batch) => {
                for e in batch {
                    text.push_str(&e.to_text());
                    text.push('\n');
                    if text.len() > DOWNLOAD_MAX_BYTES {
                        truncated = true;
                        break 'read;
                    }
                }
            }
            Item::Error(message) => {
                task.abort();
                return error(StatusCode::BAD_GATEWAY, message);
            }
            Item::Dropped(_) => {}
            Item::End => break,
        }
    }
    task.abort();
    if truncated {
        text.push_str("--- truncated: the download is limited, narrow the filter ---\n");
    }
    let safe: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    (
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"logcat-{safe}.txt\""),
            ),
        ],
        text,
    )
        .into_response()
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ClearBody {
    /// Comma-separated buffers; default: all.
    buffer: Option<String>,
}

/// POST /api/devices/{id}/logcat/clear: `logcat -c`.
pub async fn clear(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(confirm): Query<ConfirmQuery>,
    body: Option<Json<ClearBody>>,
) -> Response {
    let buffer = body.and_then(|b| b.0.buffer).unwrap_or_default();
    let cmd = match clear_command(&buffer) {
        Ok(c) => c,
        Err(message) => return error(StatusCode::BAD_REQUEST, message),
    };
    let needs = super::confirm_of(&state, &id).await.connect;
    if let Err(message) = connect_gate(needs, &id, confirm.confirmed.as_deref()) {
        return error(StatusCode::CONFLICT, message);
    }
    let dev = match state.registry.resolve(&id).await {
        Ok(d) => d,
        Err(err) => return error(StatusCode::NOT_FOUND, err),
    };
    match state.registry.adb_for(&dev).shell(&dev.serial, &cmd).await {
        Ok(out) if out.trim().is_empty() => Json(json!({ "ok": true })).into_response(),
        Ok(out) => error(StatusCode::BAD_GATEWAY, out.trim()),
        Err(err) => error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
    }
}

/// The `logcat -c` command for `buffers` (comma-separated, validated).
fn clear_command(buffers: &str) -> Result<String, String> {
    let list: Vec<&str> = buffers
        .split(',')
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .collect();
    if let Some(bad) = list.iter().find(|b| !BUFFERS.contains(b)) {
        return Err(format!("unknown buffer {bad:?}"));
    }
    Ok(if list.is_empty() {
        "logcat -c".to_owned()
    } else {
        format!("logcat -b {} -c", list.join(","))
    })
}

/// GET /api/devices/{id}/logcat/foreground
pub async fn foreground(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(confirm): Query<ConfirmQuery>,
) -> Response {
    let needs = super::confirm_of(&state, &id).await.connect;
    if let Err(message) = connect_gate(needs, &id, confirm.confirmed.as_deref()) {
        return error(StatusCode::CONFLICT, message);
    }
    let dev = match state.registry.resolve(&id).await {
        Ok(d) => d,
        Err(err) => return error(StatusCode::NOT_FOUND, err),
    };
    match procs::foreground(state.registry.adb_for(&dev), &dev.serial).await {
        Ok(package) => Json(json!({ "package": package })).into_response(),
        Err(err) => error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_commands_are_validated() {
        assert_eq!(clear_command("").unwrap(), "logcat -c");
        assert_eq!(
            clear_command("main, crash").unwrap(),
            "logcat -b main,crash -c"
        );
        assert!(clear_command("main;reboot").is_err());
    }
}
