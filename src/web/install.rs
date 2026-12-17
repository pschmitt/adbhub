//! Installing APKs and split bundles from the web UI, the CLI and the TUI.
//!
//! * `POST /api/apk/inspect?name=<file>[&device=<id>]`: the raw upload (an
//!   APK, `.apks`, `.xapk` or `.apkm`, with its Content-Length) is spooled
//!   to a file, read once, and answered with what it holds (package, label,
//!   version, icon, splits, and, with `device`, how it compares with what is
//!   installed and which splits would be installed). The answer carries a
//!   `token` for the next call.
//! * `POST /api/devices/{id}/install?stage=<token>[&stage=<token>...]
//!   [&replace=0][&downgrade=1][&grant=1]`: installs the staged uploads.
//!   Splits uploaded separately are grouped by package.
//! * `GET /api/apk/plan?device=<id>&stage=<token>...`: what several staged
//!   uploads make together.
//! * `DELETE /api/apk/inspect/{token}`: drops an upload.
//! * `POST /api/devices/{id}/install?name=<file.apk>`: the same install for
//!   one APK streamed straight to the device, without the spool.

use std::io;
use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use futures_util::StreamExt;
use serde_json::json;

use super::AppState;
use crate::apk::api::{UploadInfo, describe};
use crate::apk::bundle::{Package, merge};
use crate::apk::stage::StageError;
use crate::apps::install::{InstallOpts, Refusal, accept_name, check_size, install_stream};
use crate::apps::session::{device_profile, install_package};

type Params = Vec<(String, String)>;

fn param<'a>(q: &'a Params, key: &str) -> Option<&'a str> {
    q.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn flag(q: &Params, key: &str, default: bool) -> bool {
    match param(q, key) {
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

fn stage_status(e: &StageError) -> StatusCode {
    match e {
        StageError::Busy(_) => StatusCode::TOO_MANY_REQUESTS,
        StageError::Space(_) => StatusCode::INSUFFICIENT_STORAGE,
        StageError::Upload(_) => StatusCode::BAD_REQUEST,
        StageError::Invalid(_) => StatusCode::UNPROCESSABLE_ENTITY,
        StageError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn icon_url(pkg: &Package) -> Option<String> {
    pkg.icon.as_ref().map(|p| {
        format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(p)
        )
    })
}

pub(super) async fn inspect(
    State(state): State<Arc<AppState>>,
    Query(q): Query<Params>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let name = param(&q, "name").unwrap_or_default().to_owned();
    let size = match precheck(&name, &headers, state.config.web.max_install_mb) {
        Ok(s) => s,
        Err((status, msg)) => return error(status, msg),
    };
    let ctx = match param(&q, "device") {
        Some(id) => match state.registry.resolve(id).await {
            Ok(d) if d.is_online() => Some((id.to_owned(), d)),
            Ok(d) => return error(StatusCode::CONFLICT, format!("{id} is {}", d.state)),
            Err(e) => return error(StatusCode::NOT_FOUND, e),
        },
        None => None,
    };
    let data = body.into_data_stream().map(|r| r.map_err(io::Error::other));
    let staged = match state.staging.put(&name, size, data).await {
        Ok(s) => s,
        Err(e) => return error(stage_status(&e), e),
    };
    let packages = describe_all(&state, ctx, &staged.packages).await;
    Json(UploadInfo {
        token: staged.token.clone(),
        name: staged.name.clone(),
        size: staged.bytes,
        packages,
    })
    .into_response()
}

/// Everything the dialog shows about `packages`, compared with the device
/// when there is one (its profile and the installed versions are asked in parallel).
async fn describe_all(
    state: &AppState,
    ctx: Option<(String, crate::adb::AdbDevice)>,
    packages: &[Package],
) -> Vec<crate::apk::api::PackageInfo> {
    let device = match ctx {
        Some((id, dev)) => {
            let adb = state.registry.adb_for(&dev);
            let (profile, installed) =
                tokio::join!(
                    device_profile(adb, &dev.serial),
                    futures_util::future::join_all(packages.iter().map(|p| {
                        crate::apps::installed::query(adb, &dev.serial, &p.info.package)
                    }))
                );
            Some((id, profile, installed))
        }
        None => None,
    };
    packages
        .iter()
        .enumerate()
        .map(|(n, p)| {
            describe(
                p,
                device
                    .as_ref()
                    .map(|(id, profile, inst)| (id.as_str(), profile, inst[n].as_ref())),
                icon_url(p),
            )
        })
        .collect()
}

/// `GET /api/apk/plan?device=<id>&stage=<token>...`: what the staged
/// uploads make together (splits uploaded one by one are one app), for the
/// confirmation of a drop of several files.
pub(super) async fn plan(State(state): State<Arc<AppState>>, Query(q): Query<Params>) -> Response {
    let mut all = Vec::new();
    for (_, t) in q.iter().filter(|(k, _)| k == "stage") {
        match state.staging.get(t) {
            Some(s) => all.extend(s.packages.clone()),
            None => {
                return error(
                    StatusCode::GONE,
                    "the upload expired or was dropped: upload the file again",
                );
            }
        }
    }
    let ctx = match param(&q, "device") {
        Some(id) => match state.registry.resolve(id).await {
            Ok(d) if d.is_online() => Some((id.to_owned(), d)),
            Ok(d) => return error(StatusCode::CONFLICT, format!("{id} is {}", d.state)),
            Err(e) => return error(StatusCode::NOT_FOUND, e),
        },
        None => None,
    };
    let packages = describe_all(&state, ctx, &merge(all)).await;
    Json(json!({ "packages": packages })).into_response()
}

pub(super) async fn discard(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
) -> Response {
    state.staging.discard(&token);
    StatusCode::NO_CONTENT.into_response()
}

fn opts_of(q: &Params) -> InstallOpts {
    InstallOpts {
        replace: flag(q, "replace", true),
        downgrade: flag(q, "downgrade", false),
        grant: flag(q, "grant", false),
    }
}

pub(super) async fn install(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<Params>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let tokens: Vec<&str> = q
        .iter()
        .filter(|(k, _)| k == "stage")
        .map(|(_, v)| v.as_str())
        .collect();
    if !tokens.is_empty() {
        return install_staged(&state, &id, &tokens, opts_of(&q)).await;
    }
    install_direct(&state, &id, &q, &headers, body).await
}

async fn install_staged(
    state: &AppState,
    id: &str,
    tokens: &[&str],
    opts: InstallOpts,
) -> Response {
    let mut all = Vec::new();
    for t in tokens {
        match state.staging.get(t) {
            Some(s) => all.extend(s.packages.clone()),
            None => {
                return error(
                    StatusCode::GONE,
                    "the upload expired or was dropped: upload the file again",
                );
            }
        }
    }
    let dev = match state.registry.resolve(id).await {
        Ok(d) => d,
        Err(err) => return error(StatusCode::NOT_FOUND, err),
    };
    if !dev.is_online() {
        return error(StatusCode::CONFLICT, format!("{id} is {}", dev.state));
    }
    let adb = state.registry.adb_for(&dev);
    let profile = device_profile(adb, &dev.serial).await;
    let packages = merge(all);
    let mut results = Vec::new();
    let mut every_ok = true;
    for pkg in &packages {
        let plan = pkg.plan(&profile);
        let base = json!({
            "package": pkg.info.package,
            "label": pkg.info.label,
        });
        let mut r = match install_package(adb, &dev.serial, pkg, &plan, opts).await {
            Ok(o) => {
                let mut v = serde_json::to_value(&o).unwrap_or_default();
                v["parts"] = json!(plan.chosen.len());
                v
            }
            Err(msg) => json!({ "ok": false, "message": msg, "output": "" }),
        };
        every_ok &= r["ok"].as_bool().unwrap_or(false);
        if let (Some(r), Some(b)) = (r.as_object_mut(), base.as_object()) {
            r.extend(b.clone());
        }
        results.push(r);
    }
    if results.iter().any(|r| r["ok"].as_bool() == Some(true)) {
        state.apps.invalidate(id).await;
    }
    // A failed install keeps its upload for a retry (downgrade, other flags).
    if every_ok {
        for t in tokens {
            state.staging.discard(t);
        }
    }
    Json(json!({ "results": results })).into_response()
}

async fn install_direct(
    state: &AppState,
    id: &str,
    q: &Params,
    headers: &HeaderMap,
    body: Body,
) -> Response {
    let name = param(q, "name").unwrap_or_default();
    if !name.to_ascii_lowercase().ends_with(".apk") && accept_name(name).is_ok() {
        return error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            format!(
                "{name} is a split bundle: upload it to /api/apk/inspect, then install with stage=<token>"
            ),
        );
    }
    let size = match precheck(name, headers, state.config.web.max_install_mb) {
        Ok(s) => s,
        Err((status, msg)) => return error(status, msg),
    };
    let dev = match state.registry.resolve(id).await {
        Ok(d) => d,
        Err(err) => return error(StatusCode::NOT_FOUND, err),
    };
    if !dev.is_online() {
        return error(StatusCode::CONFLICT, format!("{id} is {}", dev.state));
    }
    let data = body.into_data_stream().map(|r| r.map_err(io::Error::other));
    let adb = state.registry.adb_for(&dev);
    match install_stream(adb, &dev.serial, size, opts_of(q), data).await {
        Ok(outcome) => {
            if outcome.ok {
                state.apps.invalidate(id).await;
            }
            let mut v = serde_json::to_value(&outcome).unwrap_or_default();
            v["name"] = json!(name);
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
        assert_eq!(precheck("a.apks", &len("100"), 1).unwrap(), 100);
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
        let q: Params = vec![("replace".into(), "0".into()), ("grant".into(), "1".into())];
        assert!(!flag(&q, "replace", true));
        assert!(flag(&q, "grant", false));
        assert!(flag(&q, "missing", true));
        assert!(!flag(&q, "missing", false));
    }
}
