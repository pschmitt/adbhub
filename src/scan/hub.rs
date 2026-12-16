//! The hub's view of scanning: its own host and every cluster node, the stored
//! results with their status against the devices, and the actions on them.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};

use super::api::{HostView, Outcome, Overview, valid_target};
use super::scanner::{Progress, ScanOpts, ScanReply};
use super::service::ScanService;
use super::store::Row;
use crate::adb::{DeviceRegistry, DeviceView};
use crate::cluster::hub::HubCtx;

/// A host a scan runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    /// The machine the hub runs on.
    Local,
    Node(String),
}

pub struct ScanHub {
    svc: Arc<ScanService>,
    ctx: Option<Arc<HubCtx>>,
    registry: Arc<DeviceRegistry>,
    /// Nodes with a scan in flight (one scan per host at a time).
    remote_running: Mutex<HashSet<String>>,
}

/// Removes a node from the running set when dropped.
struct RunningGuard<'a> {
    hub: &'a ScanHub,
    node: String,
}

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        self.hub
            .remote_running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.node);
    }
}

impl ScanHub {
    pub fn new(
        svc: Arc<ScanService>,
        ctx: Option<Arc<HubCtx>>,
        registry: Arc<DeviceRegistry>,
    ) -> Arc<Self> {
        Arc::new(Self {
            svc,
            ctx,
            registry,
            remote_running: Mutex::new(HashSet::new()),
        })
    }

    pub fn service(&self) -> &Arc<ScanService> {
        &self.svc
    }

    /// The host a request names: nothing, `local` or the hub's hostname mean the hub.
    pub fn host(&self, name: Option<&str>) -> Result<Host> {
        let name = name.map(str::trim).filter(|n| !n.is_empty());
        match name {
            None | Some("local") => Ok(Host::Local),
            Some(n) if n == self.svc.host() => Ok(Host::Local),
            Some(n) if self.registry.cluster().iter().any(|p| p.name == n) => {
                Ok(Host::Node(n.to_owned()))
            }
            Some(n) => bail!("unknown scan host {n:?}: use the hub or a cluster node"),
        }
    }

    /// The name `host`'s results are kept under.
    pub fn name(&self, host: &Host) -> String {
        match host {
            Host::Local => self.svc.host().to_owned(),
            Host::Node(n) => n.clone(),
        }
    }

    /// Every host with its latest results.
    pub async fn overview(&self) -> Overview {
        let devices = self.registry.snapshot().await;
        let store = self.svc.snapshot();
        let view = |host: &str, local: bool, online: bool, scanning: bool| {
            let results = store.rows(host, &devices);
            HostView {
                host: host.to_owned(),
                local,
                online,
                scanning,
                scanned_at: store.hosts.get(host).map(|h| h.scanned_at),
                results,
            }
        };
        let mut hosts = vec![view(self.svc.host(), true, true, self.svc.busy())];
        let running = self
            .remote_running
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for peer in self.registry.cluster() {
            hosts.push(view(
                &peer.name,
                false,
                peer.status.up,
                running.contains(&peer.name),
            ));
        }
        drop(running);
        Overview {
            enabled: true,
            hosts,
            new: store.new_count(&devices),
        }
    }

    /// The results of `host` as the `result` event carries them.
    pub async fn outcome(&self, host: &Host, problems: Vec<String>) -> Outcome {
        let devices = self.registry.snapshot().await;
        self.svc.outcome(&self.name(host), &devices, problems)
    }

    /// Scan on `host` and keep the results. A node scans through the cluster channel.
    pub async fn run(
        &self,
        host: &Host,
        opts: &ScanOpts,
        manual: bool,
        progress: &(dyn Fn(Progress) + Send + Sync),
    ) -> Result<ScanReply> {
        match host {
            Host::Local => self.svc.run_local(opts, manual, progress).await,
            Host::Node(node) => {
                let ctx = self
                    .ctx
                    .as_ref()
                    .context("this hub has no cluster listener")?;
                let _guard = {
                    let mut running = self
                        .remote_running
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if !running.insert(node.clone()) {
                        bail!("a scan is already running on {node}");
                    }
                    RunningGuard {
                        hub: self,
                        node: node.clone(),
                    }
                };
                progress(Progress {
                    phase: "remote".to_owned(),
                    done: 0,
                    total: 0,
                    found: 0,
                });
                let json = ctx.scan_node(node, &serde_json::to_string(opts)?).await?;
                let reply: ScanReply =
                    serde_json::from_str(&json).context("decoding the node's scan results")?;
                if let Some(err) = &reply.error {
                    bail!("{node}: {err}");
                }
                self.svc.record(node, reply.found.clone());
                Ok(reply)
            }
        }
    }

    /// Dismiss (or, with `undo`, restore) a result; false when nothing changed.
    pub fn dismiss(&self, host: &Host, target: &str, undo: bool) -> Result<bool> {
        if !valid_target(target) {
            bail!("{target:?} is not an ip:port");
        }
        let name = self.name(host);
        Ok(self.svc.with_store(|s| {
            if undo {
                s.undismiss(&name, target)
            } else {
                s.dismiss(&name, target)
            }
        }))
    }

    /// `adb connect` on `host`'s adb server.
    pub async fn connect(&self, host: &Host, target: &str) -> Result<String> {
        if !valid_target(target) {
            bail!("{target:?} is not an ip:port");
        }
        let server = match host {
            Host::Local => None,
            Host::Node(n) => Some(n.as_str()),
        };
        let adb = self
            .registry
            .adb_server(server)
            .context("unknown cluster node")?;
        let msg = connect_outcome(&adb.connect(target).await?)?;
        let _ = self.registry.refresh_once().await;
        Ok(msg)
    }

    /// The devices, for callers that classify results themselves.
    pub async fn devices(&self) -> Vec<DeviceView> {
        self.registry.snapshot().await
    }

    pub fn rows_of(&self, host: &Host, devices: &[DeviceView]) -> Vec<Row> {
        self.svc.snapshot().rows(&self.name(host), devices)
    }
}

/// The adb server answers `OKAY` even when it could not connect: read its message.
pub fn connect_outcome(message: &str) -> Result<String> {
    let msg = message.trim();
    let lower = msg.to_lowercase();
    if ["failed", "cannot", "unable", "error"]
        .iter()
        .any(|w| lower.starts_with(w))
    {
        bail!("{msg}");
    }
    Ok(msg.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_messages_are_read() {
        assert_eq!(
            connect_outcome("connected to 10.0.0.2:5555\n").unwrap(),
            "connected to 10.0.0.2:5555"
        );
        assert_eq!(
            connect_outcome("already connected to 10.0.0.2:5555").unwrap(),
            "already connected to 10.0.0.2:5555"
        );
        let err = connect_outcome("failed to connect to '10.0.0.2:5555': Connection refused")
            .unwrap_err();
        assert!(err.to_string().contains("refused"));
        assert!(connect_outcome("cannot connect to 10.0.0.2:5555").is_err());
    }
}
