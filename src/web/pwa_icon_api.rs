//! `/api/devices/{id}/pwa-icon` and `/api/devices/{id}/apps/{pkg}/pwa-icon`:
//! the icon settings of a device's app and of a single remote app (see
//! `crate::pwa_icon`).

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use super::AppState;
use super::device_pwa::ICON_VERSION;
use crate::pwa_icon::{self, Patch, Settings, UploadError};

/// The icon URL version of a single remote app's icon.
pub const APP_ICON_VERSION: u32 = 3;

fn reply(result: std::io::Result<Settings>, pkg: Option<&str>) -> Response {
    let base = if pkg.is_some() {
        APP_ICON_VERSION
    } else {
        ICON_VERSION
    };
    match result {
        Ok(s) => Json(s.view(base)).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
}

fn get(state: &AppState, device: &str, pkg: Option<&str>) -> Response {
    reply(
        Ok(pwa_icon::load(&state.config.cache_dir, device, pkg)),
        pkg,
    )
}

fn put(state: &AppState, device: &str, pkg: Option<&str>, patch: Patch) -> Response {
    reply(
        pwa_icon::update(&state.config.cache_dir, device, pkg, patch),
        pkg,
    )
}

async fn upload(state: &Arc<AppState>, device: &str, pkg: Option<&str>, body: Bytes) -> Response {
    let normalized = tokio::task::spawn_blocking(move || pwa_icon::normalize_upload(&body))
        .await
        .map_err(|e| UploadError::Invalid(e.to_string()))
        .and_then(|r| r);
    match normalized {
        Ok(png) => reply(
            pwa_icon::set_image(&state.config.cache_dir, device, pkg, &png),
            pkg,
        ),
        Err(err @ UploadError::TooLarge) => {
            (StatusCode::PAYLOAD_TOO_LARGE, err.to_string()).into_response()
        }
        Err(err @ UploadError::Svg) => {
            (StatusCode::UNSUPPORTED_MEDIA_TYPE, err.to_string()).into_response()
        }
        Err(err) => (StatusCode::UNPROCESSABLE_ENTITY, err.to_string()).into_response(),
    }
}

fn reset(state: &AppState, device: &str, pkg: Option<&str>) -> Response {
    reply(
        pwa_icon::clear_image(&state.config.cache_dir, device, pkg),
        pkg,
    )
}

pub async fn device_get(State(s): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    get(&s, &id, None)
}

pub async fn device_put(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(patch): Json<Patch>,
) -> Response {
    put(&s, &id, None, patch)
}

pub async fn device_upload(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    upload(&s, &id, None, body).await
}

pub async fn device_reset(State(s): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    reset(&s, &id, None)
}

pub async fn app_get(
    State(s): State<Arc<AppState>>,
    Path((id, pkg)): Path<(String, String)>,
) -> Response {
    get(&s, &id, Some(&pkg))
}

pub async fn app_put(
    State(s): State<Arc<AppState>>,
    Path((id, pkg)): Path<(String, String)>,
    Json(patch): Json<Patch>,
) -> Response {
    put(&s, &id, Some(&pkg), patch)
}

pub async fn app_upload(
    State(s): State<Arc<AppState>>,
    Path((id, pkg)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    upload(&s, &id, Some(&pkg), body).await
}

pub async fn app_reset(
    State(s): State<Arc<AppState>>,
    Path((id, pkg)): Path<(String, String)>,
) -> Response {
    reset(&s, &id, Some(&pkg))
}
