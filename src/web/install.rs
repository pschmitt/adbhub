//! `POST /api/devices/{id}/install?name=<file.apk>[&replace=0][&downgrade=1][&grant=1]`:
//! the raw request body (an APK, with its Content-Length) is streamed to the
//! device's package manager. Nothing is buffered or stored on the hub.

use std::io;
use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::json;

use super::AppState;
use crate::apps::install::{InstallOpts, Refusal, accept_name, check_size, install_stream};

#[derive(Deserialize)]
pub(super) struct InstallQuery {
    name: String,
    replace: Option<String>,
    downgrade: Option<String>,
    grant: Option<String>,
}

fn on(v: &Option<String>, default: bool) -> bool {
    match v.as_deref() {
        Some("1" | "true" | "yes") => true,
        Some(_) => false,
        None => default,
    }
}

fn error(status: StatusCode, msg: impl ToString) -> Response {
    (status, Json(json!({ "error": msg.to_string() }))).into_response()
}

/// The checks that run before a byte is read; `Err` is the status and text.
fn precheck(name: &str, headers: &HeaderMap, max_mb: u64) -> Result<u64, (StatusCode, String)> {
    accept_name(name).map_err(|r| (StatusCode::UNSUPPORTED_MEDIA_TYPE, r.message().to_owned()))?;
    let len = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    check_size(len, max_mb).map_err(|r| {
        let status = match (&r, len) {
            (Refusal::Size(_), None) => StatusCode::LENGTH_REQUIRED,
            (Refusal::Size(_), Some(0)) => StatusCode::BAD_REQUEST,
            _ => StatusCode::PAYLOAD_TOO_LARGE,
        };
        (status, r.message().to_owned())
    })
}

pub(super) async fn install(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<InstallQuery>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let size = match precheck(&q.name, &headers, state.config.web.max_install_mb) {
        Ok(s) => s,
        Err((status, msg)) => return error(status, msg),
    };
    let dev = match state.registry.resolve(&id).await {
        Ok(d) => d,
        Err(err) => return error(StatusCode::NOT_FOUND, err),
    };
    if !dev.is_online() {
        return error(StatusCode::CONFLICT, format!("{id} is {}", dev.state));
    }
    let opts = InstallOpts {
        replace: on(&q.replace, true),
        downgrade: on(&q.downgrade, false),
        grant: on(&q.grant, false),
    };
    let data = body.into_data_stream().map(|r| r.map_err(io::Error::other));
    let adb = state.registry.adb_for(&dev);
    match install_stream(adb, &dev.serial, size, opts, data).await {
        Ok(outcome) => {
            if outcome.ok {
                state.apps.invalidate(&id).await;
            }
            let mut v = serde_json::to_value(&outcome).unwrap_or_default();
            v["name"] = json!(q.name);
            v["size"] = json!(size);
            Json(v).into_response()
        }
        Err(msg) => error(StatusCode::BAD_GATEWAY, msg),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn len(n: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::CONTENT_LENGTH, n.parse().unwrap());
        h
    }

    #[test]
    fn prechecks() {
        assert_eq!(precheck("a.apk", &len("100"), 1).unwrap(), 100);
        let (s, _) = precheck("a.apk", &HeaderMap::new(), 1).unwrap_err();
        assert_eq!(s, StatusCode::LENGTH_REQUIRED);
        let (s, m) = precheck("a.apk", &len("2097152"), 1).unwrap_err();
        assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(m.contains("1 MiB"), "{m}");
        let (s, _) = precheck("a.zip", &len("1"), 1).unwrap_err();
        assert_eq!(s, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        let (s, _) = precheck("a.apk", &len("0"), 1).unwrap_err();
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn flags() {
        assert!(on(&None, true));
        assert!(!on(&Some("0".into()), true));
        assert!(on(&Some("1".into()), false));
        assert!(!on(&None, false));
    }
}
