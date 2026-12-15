//! The node's local API for the `adbhub` CLI, on a unix socket.
//!
//! * `GET /api/health`: `ok`.
//! * `GET /api/node`: `{name, up, route, adb_addr}` of this node.
//! * `GET /api/devices`: the devices the hub shows this node (asked over the
//!   cluster control connection), as `/api/devices` on the hub.
//! * `POST /api/devices/{id}/proxy`: `{port}`, a loopback port on this host that
//!   relays adb connections to the hub's device through the authenticated
//!   cluster channel. It is a TCP port because `adb connect` only takes TCP and
//!   scrcpy needs the device on the local adb server (its forward/reverse
//!   tunnels); it listens on 127.0.0.1 only.
//!
//! * `GET /api/relays`: `{device id: port}` of the relays open so far. The port is
//!   the hub's proxy port for the device when it has one, else a stable one (see
//!   `cluster.hub.relay_port_base`), so `adb -s 127.0.0.1:<port>` can be scripted.
//!
//! The socket is mode 0660, owned by the daemon's user and `socket_group`.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use axum::extract::{Path as UrlPath, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;
use tokio::net::UnixListener;
use tracing::info;

use super::node::Shared;

fn error(status: StatusCode, err: impl std::fmt::Display) -> Response {
    (status, Json(json!({ "error": err.to_string() }))).into_response()
}

async fn node_info(State(node): State<Arc<Shared>>) -> Response {
    let st = node.status();
    Json(json!({
        "name": node.name(),
        "up": st.up,
        "route": st.route,
        "adb_addr": node.adb_addr(),
    }))
    .into_response()
}

async fn devices(State(node): State<Arc<Shared>>) -> Response {
    match node.devices_json().await {
        Ok(json) => ([(header::CONTENT_TYPE, "application/json")], json).into_response(),
        Err(err) => error(StatusCode::BAD_GATEWAY, err),
    }
}

async fn proxy(State(node): State<Arc<Shared>>, UrlPath(id): UrlPath<String>) -> Response {
    match node.relay_port(&id).await {
        Ok(port) => Json(json!({ "port": port })).into_response(),
        Err(err) => error(StatusCode::BAD_REQUEST, err),
    }
}

async fn relays(State(node): State<Arc<Shared>>) -> Response {
    Json(node.relays().await).into_response()
}

pub fn router(node: Arc<Shared>) -> Router {
    Router::new()
        .route("/api/health", get(|| async { "ok" }))
        .route("/api/node", get(node_info))
        .route("/api/devices", get(devices))
        .route("/api/devices/{id}/proxy", post(proxy))
        .route("/api/relays", get(relays))
        .with_state(node)
}

/// The gid of the group called `name` (from `/etc/group`).
fn group_id(name: &str) -> Option<u32> {
    let groups = std::fs::read_to_string("/etc/group").ok()?;
    parse_group_id(&groups, name)
}

fn parse_group_id(groups: &str, name: &str) -> Option<u32> {
    groups.lines().find_map(|line| {
        let mut f = line.split(':');
        (f.next()? == name).then(|| f.nth(1)?.parse().ok())?
    })
}

/// Bind the socket (replacing a stale one) with mode 0660 and the group.
pub fn bind(path: &Path, group: Option<&str>) -> Result<UnixListener> {
    use std::os::unix::fs::{PermissionsExt, chown};
    let _ = std::fs::remove_file(path);
    let listener =
        UnixListener::bind(path).with_context(|| format!("binding {}", path.display()))?;
    if let Some(group) = group {
        let gid = group_id(group).with_context(|| format!("unknown group {group:?}"))?;
        chown(path, None, Some(gid))
            .with_context(|| format!("giving {} to group {group}", path.display()))?;
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660))?;
    Ok(listener)
}

/// Serve the local API on `path` until the process ends.
pub async fn serve(path: &Path, group: Option<&str>, node: Arc<Shared>) -> Result<()> {
    let listener = bind(path, group)?;
    info!(socket = %path.display(), "node local API listening");
    axum::serve(listener, router(node)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_group_ids() {
        let groups = "root:x:0:\nadb:x:991:pschmitt,adb\nusers:x:100:\n";
        assert_eq!(parse_group_id(groups, "adb"), Some(991));
        assert_eq!(parse_group_id(groups, "nope"), None);
    }
}
