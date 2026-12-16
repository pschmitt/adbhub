//! Unmute for audio: a muted media stream (`STREAM_MUSIC`) on the device makes
//! the forwarded sound silent. While a stream with audio runs, adbhub unmutes
//! the device and puts the mute back when the last such stream ends. Only the
//! mute flag is touched, never the level.
//!
//! The bookkeeping is the keep-awake [`Ledger`]: the first audio session of a
//! device that finds it muted saves "muted" once (`unmute.json` in the cache
//! directory) and unmutes; the last session to end re-mutes and deletes the
//! record. A record that outlives the process (a crash, an offline device) is
//! restored by [`Unmute::recover`]. A device that was not muted gets no
//! record, so nothing is restored.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tracing::{info, warn};

use crate::adb::AdbClient;
use crate::keepawake::Ledger;
use crate::volume;

/// What the record stores: the device was muted before adbhub unmuted it.
const WAS_MUTED: &str = "muted";

pub struct Unmute {
    path: PathBuf,
    ledger: tokio::sync::Mutex<Ledger>,
}

impl Unmute {
    pub fn load(cache_dir: &Path) -> Arc<Self> {
        let path = cache_dir.join("unmute.json");
        let saved = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Arc::new(Self {
            path,
            ledger: tokio::sync::Mutex::new(Ledger::from_saved(saved)),
        })
    }

    fn persist(&self, ledger: &Ledger) {
        let result = if ledger.saved().is_empty() {
            match std::fs::remove_file(&self.path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        } else {
            serde_json::to_vec(ledger.saved())
                .map_err(std::io::Error::other)
                .and_then(|b| std::fs::write(&self.path, b))
        };
        if let Err(err) = result {
            warn!("could not store the unmute record: {err}");
        }
    }

    /// An audio session starts: unmutes the device when it is muted. A
    /// failure is logged, not fatal: the stream works, only silent.
    pub async fn acquire(self: &Arc<Self>, adb: &AdbClient, serial: &str, id: &str) -> Hold {
        let mut ledger = self.ledger.lock().await;
        if ledger.acquire(id) {
            match volume::get(adb, serial).await {
                Ok(v) if v.muted => match volume::set_muted(adb, serial, false).await {
                    Ok(v) if !v.muted => {
                        ledger.save_original(id, WAS_MUTED);
                        self.persist(&ledger);
                        info!(%id, "unmuted media for audio streaming");
                    }
                    Ok(_) => warn!(%id, "unmute for audio: the device stays muted"),
                    Err(err) => warn!(%id, "unmute for audio failed: {err:#}"),
                },
                Ok(_) => {}
                Err(err) => warn!(%id, "unmute for audio: cannot read the volume: {err:#}"),
            }
        }
        Hold {
            owner: self.clone(),
            adb: adb.clone(),
            serial: serial.to_owned(),
            id: id.to_owned(),
        }
    }

    async fn release(&self, adb: &AdbClient, serial: &str, id: &str) {
        let mut ledger = self.ledger.lock().await;
        if ledger.release(id).is_none() {
            // Other sessions remain, or nothing was changed.
            return;
        }
        match volume::set_muted(adb, serial, true).await {
            Ok(_) => {
                ledger.settled(id);
                self.persist(&ledger);
                info!(%id, "restored mute after audio streaming");
            }
            Err(err) => warn!(%id, "restoring mute failed, will retry: {err:#}"),
        }
    }

    /// Restores every record nobody holds whose device is reachable (see
    /// [`crate::keepawake::KeepAwake::recover`]).
    pub async fn recover<F, Fut>(&self, target: F)
    where
        F: Fn(String) -> Fut,
        Fut: std::future::Future<Output = Option<(AdbClient, String)>>,
    {
        let orphans = self.ledger.lock().await.orphans();
        for (id, _) in orphans {
            let Some((adb, serial)) = target(id.clone()).await else {
                continue;
            };
            let mut ledger = self.ledger.lock().await;
            if ledger.held(&id) {
                continue;
            }
            match volume::set_muted(&adb, &serial, true).await {
                Ok(_) => {
                    ledger.settled(&id);
                    self.persist(&ledger);
                    info!(%id, "recovered the mute after audio streaming");
                }
                Err(err) => warn!(%id, "mute recovery failed: {err:#}"),
            }
        }
    }
}

/// One audio session. Dropping it lets go of the device; the last one
/// restores the mute.
pub struct Hold {
    owner: Arc<Unmute>,
    adb: AdbClient,
    serial: String,
    id: String,
}

impl Drop for Hold {
    fn drop(&mut self) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (owner, adb, serial, id) = (
            self.owner.clone(),
            self.adb.clone(),
            self.serial.clone(),
            self.id.clone(),
        );
        rt.spawn(async move { owner.release(&adb, &serial, &id).await });
    }
}

/// Spawns the recovery loop: at start and then every half minute.
pub fn spawn_recovery(state: Arc<crate::web::AppState>) {
    tokio::spawn(async move {
        loop {
            let s = state.clone();
            state
                .unmute
                .recover(move |id| {
                    let s = s.clone();
                    async move {
                        let dev = s.registry.resolve(&id).await.ok()?;
                        dev.is_online()
                            .then(|| (s.registry.adb_for(&dev).clone(), dev.serial.clone()))
                    }
                })
                .await;
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        }
    });
}
