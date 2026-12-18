//! `/api/devices/{id}/volume/follow`: the device's media volume follows
//! another device's (a phone running adbhub's page sets itself as the source,
//! so its volume keys drive the device it streams). A follow is a lease: the
//! page renews it while it streams and it ends [`LEASE`] after the last
//! renewal, so a closed page does not leave it running.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use tracing::{debug, info};

use super::AppState;

/// How long a follow runs without a renewal.
const LEASE: Duration = Duration::from_secs(60);

/// The running follows, by target device id.
#[derive(Default)]
pub struct Follows {
    map: Mutex<HashMap<String, Follow>>,
}

struct Follow {
    source: String,
    deadline: Arc<Mutex<Instant>>,
    /// Why it stopped, once it has.
    ended: Arc<Mutex<Option<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Follow {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Deserialize)]
pub struct FollowRequest {
    /// The device whose volume the target follows.
    source: String,
}

fn error(status: StatusCode, text: String) -> Response {
    (status, Json(json!({ "ok": false, "error": text }))).into_response()
}

/// Starts the follow, or renews it when it runs with the same source. A
/// follow that stopped answers with its reason once (the next request
/// starts it again).
pub async fn start(
    State(state): State<Arc<AppState>>,
    Path(target): Path<String>,
    Json(req): Json<FollowRequest>,
) -> Response {
    let (src, dst) = match (
        state.registry.resolve(&req.source).await,
        state.registry.resolve(&target).await,
    ) {
        (Ok(s), Ok(d)) => (s, d),
        (Err(err), _) | (_, Err(err)) => return error(StatusCode::NOT_FOUND, err.to_string()),
    };
    if src.serial == dst.serial {
        return error(
            StatusCode::BAD_REQUEST,
            "a device cannot follow its own volume".into(),
        );
    }
    {
        let mut map = state.volume_follows.map.lock().unwrap();
        let ended = map
            .get(&target)
            .filter(|f| f.source == req.source)
            .map(|f| f.ended.lock().unwrap().clone());
        match ended {
            Some(Some(why)) => {
                map.remove(&target);
                return error(StatusCode::BAD_GATEWAY, why);
            }
            Some(None) => {
                if let Some(f) = map.get(&target) {
                    *f.deadline.lock().unwrap() = Instant::now() + LEASE;
                }
                return Json(json!({ "ok": true, "started": false })).into_response();
            }
            None => {}
        }
    }
    let deadline = Arc::new(Mutex::new(Instant::now() + LEASE));
    let ended = Arc::new(Mutex::new(None));
    let task = {
        let src_adb = state.registry.adb_for(&src).clone();
        let dst_adb = state.registry.adb_for(&dst).clone();
        let deadline = deadline.clone();
        let ended = ended.clone();
        let (source, target) = (req.source.clone(), target.clone());
        tokio::spawn(async move {
            info!(%source, %target, "volume follow started");
            let follow = crate::volume::follow(&src_adb, &src.serial, &dst_adb, &dst.serial, |v| {
                debug!(%target, level = v.level, "volume follow: set");
            });
            let lease = async {
                loop {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    if Instant::now() >= *deadline.lock().unwrap() {
                        break;
                    }
                }
            };
            let why = tokio::select! {
                r = follow => format!("{:#}", r.err().unwrap_or_else(|| anyhow::anyhow!("stopped"))),
                () = lease => "the lease ran out".to_owned(),
            };
            info!(%source, %target, "volume follow stopped: {why}");
            *ended.lock().unwrap() = Some(why);
        })
    };
    state.volume_follows.map.lock().unwrap().insert(
        target,
        Follow {
            source: req.source,
            deadline,
            ended,
            task,
        },
    );
    Json(json!({ "ok": true, "started": true })).into_response()
}

/// Stops the follow of the device, if one runs.
pub async fn stop(State(state): State<Arc<AppState>>, Path(target): Path<String>) -> Response {
    let was = state.volume_follows.map.lock().unwrap().remove(&target);
    Json(json!({ "ok": true, "stopped": was.is_some() })).into_response()
}
