//! The hub's view of scanning: its own host and every cluster node, the stored
//! results with their status against the devices, and the actions on them.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use tokio::sync::{broadcast, mpsc};

use super::api::{HostView, Outcome, Overview, valid_target};
use super::scanner::{Progress, ScanOpts, ScanReply};
use super::service::ScanService;
use super::store::Status;
use crate::adb::DeviceRegistry;
use crate::cluster::hub::HubCtx;

/// Device addresses learned less than this long ago are not asked for again when a
/// scan's results are matched.
const ADDRESS_MAX_AGE: Duration = Duration::from_secs(120);

/// A host a scan runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    /// The machine the hub runs on.
    Local,
    Node(String),
}

/// A device a background scan found that nobody has seen yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewDevice {
    pub host: String,
    pub target: String,
    /// Model or name, for a message.
    pub title: String,
    pub ip: String,
}

/// What a scan surfaces: the devices that are new, and how many are new in all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScanNotice {
    pub found: Vec<NewDevice>,
    pub new: usize,
}

impl NewDevice {
    /// "New ADB device on gk4: Pixel 4a (192.168.1.9)".
    pub fn text(&self) -> String {
        format!(
            "New ADB device on {}: {} ({})",
            self.host, self.title, self.ip
        )
    }
}

pub struct ScanHub {
    events: broadcast::Sender<ScanNotice>,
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
            events: broadcast::channel(16).0,
            svc,
            ctx,
            registry,
            remote_running: Mutex::new(HashSet::new()),
        })
    }

    pub fn service(&self) -> &Arc<ScanService> {
        &self.svc
    }

    /// Notices of new devices that background scans found.
    pub fn subscribe(&self) -> broadcast::Receiver<ScanNotice> {
        self.events.subscribe()
    }

    /// Mark the new results of `name` as seen; a background scan also tells
    /// subscribers about them (once per host and target).
    async fn surface(&self, name: &str, manual: bool) {
        // Results are matched against what the devices' addresses are.
        self.registry.refresh_addresses(ADDRESS_MAX_AGE).await;
        let devices = self.registry.snapshot().await;
        let (found, new) = self.svc.with_store(|s| {
            let mut found = Vec::new();
            for row in s.rows(name, &devices) {
                let target = row.entry.found.target();
                if row.status == Status::New && s.announce(name, &target) {
                    found.push(NewDevice {
                        host: name.to_owned(),
                        title: row.entry.found.title(),
                        ip: row.entry.found.ip.clone(),
                        target,
                    });
                }
            }
            (found, s.new_count(&devices))
        });
        if !manual && !found.is_empty() {
            let _ = self.events.send(ScanNotice { found, new });
        }
    }

    /// Take what a node's own scan found: keep it and surface the new devices.
    pub async fn node_report(&self, node: &str, json: &str) {
        match serde_json::from_str::<ScanReply>(json) {
            Ok(reply) if reply.error.is_none() => {
                self.svc.record(node, reply.found);
                self.surface(node, false).await;
            }
            Ok(reply) => tracing::warn!(%node, "node scan failed: {:?}", reply.error),
            Err(err) => tracing::warn!(%node, "unreadable scan report: {err}"),
        }
    }

    /// Feed the node reports of the cluster listener into [`Self::node_report`].
    pub fn spawn_node_reports(self: &Arc<Self>, ctx: &HubCtx) {
        let (tx, mut rx) = mpsc::unbounded_channel::<(String, String)>();
        ctx.set_scan_reports(tx);
        let hub = self.clone();
        tokio::spawn(async move {
            while let Some((node, json)) = rx.recv().await {
                hub.node_report(&node, &json).await;
            }
        });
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
        let name = self.name(host);
        let reply = match host {
            Host::Local => self.svc.run_local(opts, manual, progress).await?,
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
                reply
            }
        };
        self.surface(&name, manual).await;
        Ok(reply)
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
}

/// The reserved push "device" browsers subscribe to for new-device notices.
pub const PUSH_DEVICE: &str = "@scan";

/// The most notices pushed for one scan; the rest is summed up in one more.
const MAX_PUSHES: usize = 3;

/// The push payloads of a notice (title, body and tag, opening the scan dialog).
pub fn push_payloads(notice: &ScanNotice) -> Vec<serde_json::Value> {
    let payload = |title: &str, body: String, tag: String| {
        serde_json::json!({
            "title": title,
            "body": body,
            "tag": tag,
            "icon": "/icon.svg",
            "url": "/?scan=1",
        })
    };
    let mut out: Vec<_> = notice
        .found
        .iter()
        .take(MAX_PUSHES)
        .map(|d| {
            payload(
                "adbhub",
                d.text(),
                format!("{PUSH_DEVICE}/{}/{}", d.host, d.target),
            )
        })
        .collect();
    if notice.found.len() > MAX_PUSHES {
        out.push(payload(
            "adbhub",
            format!("{} more new ADB devices", notice.found.len() - MAX_PUSHES),
            format!("{PUSH_DEVICE}/more"),
        ));
    }
    out
}

/// Push every notice to the browsers that subscribed to new devices.
pub fn spawn_push(hub: &Arc<ScanHub>, push: Arc<crate::push::Push>) {
    let mut rx = hub.subscribe();
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(notice) => {
                    for payload in push_payloads(&notice) {
                        push.notify(&crate::push::Message {
                            device: PUSH_DEVICE.to_owned(),
                            package: "scan".to_owned(),
                            app_payload: payload.clone(),
                            hub_payload: payload,
                        })
                        .await;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    });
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

    fn device(n: u8) -> NewDevice {
        NewDevice {
            host: "gk4".into(),
            target: format!("10.0.0.{n}:5555"),
            title: "Pixel 4a".into(),
            ip: format!("10.0.0.{n}"),
        }
    }

    #[test]
    fn a_notice_reads_like_the_message() {
        assert_eq!(
            device(2).text(),
            "New ADB device on gk4: Pixel 4a (10.0.0.2)"
        );
    }

    #[test]
    fn pushes_are_capped_and_open_the_scan_dialog() {
        let one = push_payloads(&ScanNotice {
            found: vec![device(2)],
            new: 1,
        });
        assert_eq!(one.len(), 1);
        assert_eq!(one[0]["body"], "New ADB device on gk4: Pixel 4a (10.0.0.2)");
        assert_eq!(one[0]["url"], "/?scan=1");
        let many = push_payloads(&ScanNotice {
            found: (2..8).map(device).collect(),
            new: 6,
        });
        assert_eq!(many.len(), 4);
        assert_eq!(many[3]["body"], "3 more new ADB devices");
    }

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
