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
use crate::apps::jobs::{JobView, already_done};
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
    let (job, fresh) = state.apps.jobs.submit(&id, req.action, &req.packages);
    if fresh {
        tokio::spawn(run_job(state.clone(), id, dev, job.clone()));
    }
    (StatusCode::ACCEPTED, Json(job)).into_response()
}

/// Runs the items of `job` one after the other, whoever is watching.
async fn run_job(state: Arc<AppState>, id: String, dev: crate::adb::AdbDevice, job: JobView) {
    let jobs = &state.apps.jobs;
    let action = job.action;
    let info = if action == AppAction::Uninstall {
        Some(
            state
                .apps
                .system_info(state.registry.adb_for(&dev), &dev.serial)
                .await,
        )
    } else {
        None
    };
    let mut changed: Vec<String> = Vec::new();
    for item in &job.items {
        let pkg = &item.package;
        jobs.start_item(&job.id, pkg);
        if info.as_ref().is_some_and(|i| uninstall_blocked(i, pkg)) {
            let r = uninstall_blocked_result(pkg);
            jobs.finish_item(&job.id, pkg, false, &r.output, false);
            continue;
        }
        let r = run_action(state.registry.adb_for(&dev), &dev.serial, action, pkg).await;
        let already = if r.ok {
            None
        } else {
            already_done(action, &r.output)
        };
        let ok = r.ok || already.is_some();
        let output = already.map_or(r.output.as_str(), |s| s);
        if ok {
            changed.push(pkg.clone());
            // The hub's app list follows at once (and tells every viewer): a
            // removal only needs a check on the device, no list read.
            if matches!(action, AppAction::Uninstall | AppAction::UninstallUser) {
                sync_catalog(&state, &id, &dev, std::slice::from_ref(pkg)).await;
            }
        }
        jobs.finish_item(&job.id, pkg, ok, output, already.is_some());
    }
    if matches!(action, AppAction::Disable | AppAction::Enable) && !changed.is_empty() {
        sync_catalog(&state, &id, &dev, &changed).await;
    }
}

/// Applies a known change to the hub's app list of the device.
async fn sync_catalog(
    state: &AppState,
    id: &str,
    dev: &crate::adb::AdbDevice,
    packages: &[String],
) {
    let adb = state.registry.adb_for(dev);
    if state
        .apps
        .refresh_packages(adb, id, &dev.serial, packages)
        .await
        .is_err()
    {
        state.apps.invalidate(id).await;
    }
}

/// `GET /api/devices/{id}/apps/jobs`: running and recent jobs of a device.
pub(super) async fn app_jobs(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    Json(state.apps.jobs.list(Some(&id))).into_response()
}

/// `GET /api/apps/jobs`: running and recent jobs of all devices.
pub(super) async fn app_jobs_all(State(state): State<Arc<AppState>>) -> Response {
    Json(state.apps.jobs.list(None)).into_response()
}

/// `GET /api/apps/jobs/{job}`: one job.
pub(super) async fn app_job(
    State(state): State<Arc<AppState>>,
    Path(job): Path<String>,
) -> Response {
    match state.apps.jobs.get(&job) {
        Some(j) => Json(j).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "no such job (jobs are kept for ten minutes)" })),
        )
            .into_response(),
    }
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
