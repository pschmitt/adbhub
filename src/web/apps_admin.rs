//! `POST /api/devices/{id}/apps/actions`: admin actions on installed apps.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use super::AppState;
use crate::apps::admin::{
    AppAction, AppActionRequest, run_action, uninstall_blocked_result, validate,
};
use crate::apps::system::uninstall_blocked;

pub(super) async fn app_actions(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<AppActionRequest>,
) -> Response {
    if let Err(err) = validate(&req) {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response();
    }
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
    let info = if req.action == AppAction::Uninstall {
        Some(
            state
                .apps
                .system_info(state.registry.adb_for(&dev), &dev.serial)
                .await,
        )
    } else {
        None
    };
    let mut results = Vec::with_capacity(req.packages.len());
    for pkg in &req.packages {
        if info.as_ref().is_some_and(|i| uninstall_blocked(i, pkg)) {
            results.push(uninstall_blocked_result(pkg));
            continue;
        }
        results.push(run_action(state.registry.adb_for(&dev), &dev.serial, req.action, pkg).await);
    }
    if req.action.changes_catalog() && results.iter().any(|r| r.ok) {
        state.apps.invalidate(&id).await;
    }
    Json(results).into_response()
}

/// `GET /api/devices/{id}/apps/inventory`: every installed package with its
/// version and whether it is enabled.
pub(super) async fn app_inventory(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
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
    match crate::apps::inventory::fetch(state.registry.adb_for(&dev), &dev.serial).await {
        Ok(facts) => Json(facts).into_response(),
        Err(err) => (StatusCode::BAD_GATEWAY, Json(json!({ "error": err }))).into_response(),
    }
}
