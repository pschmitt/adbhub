//! Node side: dial the hub, keep a control connection, and open data
//! connections to the local adb server when the hub asks.
//!
//! The hub has an ordered list of routes (NetBird, Tailscale, ...): each new
//! connection tries the route that worked last first, then the others in
//! order. A background probe tries the earlier routes again every few minutes
//! and, when one works, the control connection moves back to it. Nothing
//! listens on a node for the cluster; the only listeners are the local ones:
//! the CLI's unix socket ([`super::local_api`]) and, per device the CLI asked
//! for, a loopback port that relays adb connections to the hub (`PROXY`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use super::handshake::{self, Psk};
use super::{IDLE_TIMEOUT, PING_INTERVAL, PeerStatus, unix_now};
use crate::adb::DeviceView;
use crate::config::{ClusterConfig, DEFAULT_CLUSTER_PORT, DEFAULT_RELAY_PORT_BASE};
use crate::scan::scanner::{ScanOpts, ScanReply};
use crate::scan::service::ScanService;

/// Connect timeout per route.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// How often earlier routes are probed again.
pub const PROBE_INTERVAL: Duration = Duration::from_secs(300);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// How long the hub gets to answer a `DEVICES` request.
const DEVICES_TIMEOUT: Duration = Duration::from_secs(8);

/// The node's connection state and the requests the local API makes through it.
pub struct Shared {
    name: String,
    routes: Vec<String>,
    psk: Psk,
    adb_addr: String,
    preferred: AtomicUsize,
    status: watch::Sender<PeerStatus>,
    /// Wakes the control loop when a more preferred route works again.
    switch: Notify,
    /// Lines for the control connection (`DEVICES`, `LOCALPROXY`).
    outbox: mpsc::Sender<String>,
    outbox_rx: tokio::sync::Mutex<mpsc::Receiver<String>>,
    /// Open `DEVICES` requests by id.
    requests: Mutex<HashMap<String, oneshot::Sender<String>>>,
    /// Loopback relay port per device, stable for the daemon's lifetime.
    proxies: tokio::sync::Mutex<HashMap<String, u16>>,
    /// See `HubConfig::relay_port_base`.
    relay_port_base: AtomicU16,
    /// Answers the hub's `SCAN` requests (unset: scanning is off on this node).
    scan: OnceLock<Arc<ScanService>>,
}

/// The loopback port to relay `id` on: the hub's pinned `relay_port` for it, else
/// `base` plus its position among all of the hub's configured device IDs (sorted).
/// Both come with the device list, independent of what this node may reach or what
/// is online, so the port of a device never shifts.
pub fn preferred_port(devices: &[DeviceView], id: &str, base: u16) -> Option<u16> {
    let view = devices.iter().find(|d| d.id == id)?;
    view.relay_port
        .or_else(|| base.checked_add(view.relay_index?))
}

fn random_id() -> String {
    use rand::RngCore;
    let mut raw = [0u8; 8];
    rand::rng().fill_bytes(&mut raw);
    raw.iter().map(|b| format!("{b:02x}")).collect()
}

/// Device IDs travel in a request line: no spaces or control characters.
fn valid_device(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':'))
}

fn with_port(addr: &str) -> String {
    match addr.rsplit_once(':') {
        Some((_, port)) if port.parse::<u16>().is_ok() => addr.to_owned(),
        _ => format!("{addr}:{DEFAULT_CLUSTER_PORT}"),
    }
}

impl Shared {
    async fn dial(&self, idx: usize) -> Result<TcpStream, String> {
        let route = &self.routes[idx];
        let mut stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(route))
            .await
            .map_err(|_| format!("{route}: connect timed out"))?
            .map_err(|e| format!("{route}: {e}"))?;
        let _ = stream.set_nodelay(true);
        handshake::client(&mut stream, &self.psk)
            .await
            .map_err(|e| format!("{route}: {e}"))?;
        Ok(stream)
    }

    fn note_route(&self, idx: usize) {
        self.preferred.store(idx, Ordering::Relaxed);
        let route = self.routes[idx].clone();
        self.status.send_if_modified(|s| {
            let changed = s.route_index != Some(idx);
            if changed {
                s.route = Some(route);
                s.route_index = Some(idx);
            }
            changed
        });
    }

    /// An authenticated connection over the first route that works, starting
    /// with the one that worked last.
    async fn connect_any(&self) -> Result<(TcpStream, usize), String> {
        let first = self.preferred.load(Ordering::Relaxed);
        let order = std::iter::once(first).chain((0..self.routes.len()).filter(|i| *i != first));
        let mut errors = Vec::new();
        for idx in order {
            match self.dial(idx).await {
                Ok(stream) => {
                    if idx != first {
                        info!(route = %self.routes[idx], "cluster hub route switched");
                    }
                    self.note_route(idx);
                    return Ok((stream, idx));
                }
                Err(err) => errors.push(err),
            }
        }
        Err(errors.join("; "))
    }

    /// One control connection, until it breaks or a preferred route is back.
    async fn control_once(self: &Arc<Self>) -> Result<(), String> {
        let (mut stream, idx) = self.connect_any().await?;
        let route = &self.routes[idx];
        stream
            .write_all(format!("CONTROL {} {route}\n", self.name).as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        for port in self.proxies.lock().await.values() {
            stream
                .write_all(format!("LOCALPROXY {port}\n").as_bytes())
                .await
                .map_err(|e| e.to_string())?;
        }
        info!(%route, "connected to the cluster hub");
        self.status.send_modify(|s| {
            s.up = true;
            s.since = Some(unix_now());
            s.last_error = None;
        });
        let mut outbox = self.outbox_rx.lock().await;

        let (read, mut write) = tokio::io::split(stream);
        let mut lines = BufReader::new(read).lines();
        let mut ping = tokio::time::interval(PING_INTERVAL);
        ping.tick().await;
        let idle = tokio::time::sleep(IDLE_TIMEOUT);
        tokio::pin!(idle);
        loop {
            tokio::select! {
                line = lines.next_line() => {
                    let line = line.map_err(|e| e.to_string())?.ok_or("the hub closed the connection")?;
                    idle.as_mut().reset(tokio::time::Instant::now() + IDLE_TIMEOUT);
                    if let Some(rest) = line.strip_prefix("DEVICES ") {
                        if let Some((id, json)) = rest.split_once(' ')
                            && let Some(waiter) = self.take_request(id)
                        {
                            let _ = waiter.send(json.to_owned());
                        }
                    } else if let Some(rest) = line.strip_prefix("SCAN ") {
                        if let Some((id, json)) = rest.split_once(' ') {
                            let shared = self.clone();
                            let (id, json) = (id.to_owned(), json.to_owned());
                            tokio::spawn(async move { shared.answer_scan(&id, &json).await });
                        }
                    } else if let Some(id) = line.strip_prefix("OPEN ") {
                        let shared = self.clone();
                        let id = id.trim().to_owned();
                        tokio::spawn(async move {
                            if let Err(err) = shared.data(&id).await {
                                debug!("cluster data connection failed: {err}");
                            }
                        });
                    }
                }
                _ = ping.tick() => {
                    write.write_all(b"PING\n").await.map_err(|e| e.to_string())?;
                }
                Some(line) = outbox.recv() => {
                    write.write_all(line.as_bytes()).await.map_err(|e| e.to_string())?;
                }
                () = &mut idle => return Err("the hub went silent".to_owned()),
                () = self.switch.notified() => {
                    info!("moving the control connection to a preferred route");
                    return Ok(());
                }
            }
        }
    }

    fn take_request(&self, id: &str) -> Option<oneshot::Sender<String>> {
        self.requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id)
    }

    /// This node's name, as the hub lists it.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The adb server this node serves to the hub.
    pub fn adb_addr(&self) -> &str {
        &self.adb_addr
    }

    pub fn status(&self) -> PeerStatus {
        self.status.borrow().clone()
    }

    /// The device list (JSON) the hub shows this node.
    pub async fn devices_json(&self) -> Result<String> {
        anyhow::ensure!(self.status.borrow().up, "not connected to the cluster hub");
        let id = random_id();
        let (tx, rx) = oneshot::channel();
        self.requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), tx);
        let sent = self.outbox.send(format!("DEVICES {id}\n")).await;
        let answer = match sent {
            Ok(()) => tokio::time::timeout(DEVICES_TIMEOUT, rx).await.ok(),
            Err(_) => None,
        };
        match answer {
            Some(Ok(json)) => Ok(json),
            _ => {
                self.take_request(&id);
                anyhow::bail!("the hub did not answer the device list request (is it too old?)")
            }
        }
    }

    /// The scan service (`None`: scanning is off on this node).
    pub fn scan(&self) -> Option<&Arc<ScanService>> {
        self.scan.get()
    }

    /// Let this node answer `SCAN` requests with `service`.
    pub fn set_scan(&self, service: Arc<ScanService>) {
        let _ = self.scan.set(service);
    }

    /// Run the scan the hub asked for and send the reply.
    async fn answer_scan(&self, id: &str, opts: &str) {
        let reply = match (self.scan.get(), serde_json::from_str::<ScanOpts>(opts)) {
            (None, _) => ScanReply::failed("scanning is disabled on this node (scan.enable)"),
            (_, Err(err)) => ScanReply::failed(format!("bad scan request: {err}")),
            (Some(svc), Ok(opts)) => match svc.run_local(&opts, true, &|_| {}).await {
                Ok(reply) => reply,
                Err(err) => ScanReply::failed(format!("{err:#}")),
            },
        };
        if let Ok(json) = serde_json::to_string(&reply) {
            let _ = self.outbox.send(format!("SCAN {id} {json}\n")).await;
        }
    }

    #[allow(dead_code)] // used by the periodic scan
    /// Tell the hub the result of a scan this node ran on its own.
    pub async fn report_scan(&self, reply: &ScanReply) {
        if let Ok(json) = serde_json::to_string(reply) {
            let _ = self.outbox.send(format!("SCANREPORT {json}\n")).await;
        }
    }

    pub fn set_relay_port_base(&self, base: u16) {
        self.relay_port_base.store(base, Ordering::Relaxed);
    }

    /// The relay ports opened so far, by device ID.
    pub async fn relays(&self) -> HashMap<String, u16> {
        self.proxies.lock().await.clone()
    }

    /// The relay port of `device`: the one it already has, else a new one on its
    /// preferred port (see [`preferred_port`]; needs the hub's device list).
    pub async fn relay_port(self: &Arc<Self>, device: &str) -> Result<u16> {
        anyhow::ensure!(valid_device(device), "invalid device id {device:?}");
        if let Some(port) = self.proxies.lock().await.get(device) {
            return Ok(*port);
        }
        let views: Vec<DeviceView> = serde_json::from_str(&self.devices_json().await?)
            .context("decoding the hub's device list")?;
        let base = self.relay_port_base.load(Ordering::Relaxed);
        self.proxy_port(device, preferred_port(&views, device, base))
            .await
    }

    /// The loopback port that relays adb connections to `device` on the hub through the
    /// authenticated cluster channel; the same port for the daemon's lifetime. It is
    /// bound on `preferred` when that is free, else on an ephemeral port.
    pub async fn proxy_port(self: &Arc<Self>, device: &str, preferred: Option<u16>) -> Result<u16> {
        anyhow::ensure!(valid_device(device), "invalid device id {device:?}");
        let mut proxies = self.proxies.lock().await;
        if let Some(port) = proxies.get(device) {
            return Ok(*port);
        }
        let listener = match preferred {
            Some(port) => match TcpListener::bind(("127.0.0.1", port)).await {
                Ok(l) => l,
                Err(err) => {
                    warn!(%device, port, "relay port unavailable ({err}); using another one");
                    TcpListener::bind("127.0.0.1:0")
                        .await
                        .context("binding the loopback relay")?
                }
            },
            None => TcpListener::bind("127.0.0.1:0")
                .await
                .context("binding the loopback relay")?,
        };
        let port = listener.local_addr()?.port();
        proxies.insert(device.to_owned(), port);
        let _ = self.outbox.try_send(format!("LOCALPROXY {port}\n"));
        let shared = self.clone();
        let device = device.to_owned();
        tokio::spawn(async move {
            loop {
                let Ok((conn, _)) = listener.accept().await else {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                };
                let (shared, device) = (shared.clone(), device.clone());
                tokio::spawn(async move {
                    if let Err(err) = shared.relay(&device, conn).await {
                        debug!(%device, "cluster proxy connection failed: {err}");
                    }
                });
            }
        });
        Ok(port)
    }

    /// Splice a local adb connection to the hub's transport for `device`.
    async fn relay(&self, device: &str, mut local: TcpStream) -> Result<(), String> {
        let _ = local.set_nodelay(true);
        let (mut hub, _) = self.connect_any().await?;
        hub.write_all(format!("PROXY {} {device}\n", self.name).as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        let _ = tokio::io::copy_bidirectional(&mut hub, &mut local).await;
        Ok(())
    }

    /// Answer an `OPEN`: a new connection to the hub, spliced to the local adb server.
    async fn data(&self, id: &str) -> Result<(), String> {
        let mut adb = TcpStream::connect(&self.adb_addr)
            .await
            .map_err(|e| format!("local adb server {}: {e}", self.adb_addr))?;
        let _ = adb.set_nodelay(true);
        let (mut hub, _) = self.connect_any().await?;
        hub.write_all(format!("DATA {} {id}\n", self.name).as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        let _ = tokio::io::copy_bidirectional(&mut hub, &mut adb).await;
        Ok(())
    }

    async fn run(self: Arc<Self>) {
        let mut backoff = Duration::from_secs(1);
        let mut warned = false;
        loop {
            let started = tokio::time::Instant::now();
            let result = self.control_once().await;
            self.status.send_modify(|s| s.up = false);
            match result {
                Ok(()) => backoff = Duration::from_secs(1),
                Err(err) => {
                    if !warned || started.elapsed() > Duration::from_secs(60) {
                        warn!("cluster hub connection lost: {err}; retrying");
                    } else {
                        debug!("cluster hub connection failed: {err}");
                    }
                    warned = true;
                    self.status.send_modify(|s| s.last_error = Some(err));
                    if started.elapsed() > Duration::from_secs(60) {
                        backoff = Duration::from_secs(1);
                    }
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                }
            }
        }
    }

    /// Move back to a more preferred route once it works again.
    async fn probe(self: Arc<Self>, interval: Duration) {
        loop {
            tokio::time::sleep(interval).await;
            let current = self.preferred.load(Ordering::Relaxed);
            for idx in 0..current {
                if self.dial(idx).await.is_ok() {
                    info!(route = %self.routes[idx], "preferred cluster route is back");
                    self.note_route(idx);
                    self.switch.notify_one();
                    break;
                }
            }
        }
    }
}

/// The node's status feed and its background tasks.
pub type NodeHandle = (watch::Receiver<PeerStatus>, Vec<JoinHandle<()>>);

/// Start the node client from the config. No-op without `cluster.hub`.
pub fn start(cfg: &ClusterConfig, adb_addr: &str) -> Result<Option<(NodeHandle, Arc<Shared>)>> {
    let Some(hub) = &cfg.hub else {
        return Ok(None);
    };
    anyhow::ensure!(!hub.name.is_empty(), "cluster.hub.name is empty");
    anyhow::ensure!(!hub.routes.is_empty(), "cluster.hub.routes is empty");
    let psk_file = cfg
        .psk_file
        .as_deref()
        .context("cluster.hub is set but cluster.psk_file is not")?;
    let psk = Psk::load(psk_file)?;
    Ok(Some(spawn_shared(
        &hub.name,
        &hub.routes,
        psk,
        adb_addr,
        PROBE_INTERVAL,
    )))
}

#[cfg(test)]
pub fn spawn(
    name: &str,
    routes: &[String],
    psk: Psk,
    adb_addr: &str,
    probe_interval: Duration,
) -> NodeHandle {
    spawn_shared(name, routes, psk, adb_addr, probe_interval).0
}

pub fn spawn_shared(
    name: &str,
    routes: &[String],
    psk: Psk,
    adb_addr: &str,
    probe_interval: Duration,
) -> (NodeHandle, Arc<Shared>) {
    let routes: Vec<String> = routes.iter().map(|r| with_port(r)).collect();
    let (status, rx) = watch::channel(PeerStatus {
        routes: routes.clone(),
        ..PeerStatus::default()
    });
    let (outbox, outbox_rx) = mpsc::channel(16);
    let shared = Arc::new(Shared {
        name: name.to_owned(),
        routes,
        psk,
        adb_addr: adb_addr.to_owned(),
        preferred: AtomicUsize::new(0),
        status,
        switch: Notify::new(),
        outbox,
        outbox_rx: tokio::sync::Mutex::new(outbox_rx),
        requests: Mutex::new(HashMap::new()),
        proxies: tokio::sync::Mutex::new(HashMap::new()),
        relay_port_base: AtomicU16::new(DEFAULT_RELAY_PORT_BASE),
        scan: OnceLock::new(),
    });
    let tasks = vec![
        tokio::spawn(shared.clone().run()),
        tokio::spawn(shared.clone().probe(probe_interval)),
    ];
    ((rx, tasks), shared)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::cluster::hub::{HubCtx, build, serve};
    use crate::cluster::{BoxFuture, Cidr, HubServices, PeerLink};

    fn psk() -> Psk {
        Psk::new(&[b'k'; 40]).unwrap()
    }

    /// A fake adb server answering every request with `OKAY` + a fixed length-prefixed payload.
    async fn fake_adb() -> String {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut len = [0u8; 4];
                    if s.read_exact(&mut len).await.is_err() {
                        return;
                    }
                    let n = usize::from_str_radix(std::str::from_utf8(&len).unwrap(), 16).unwrap();
                    let mut req = vec![0u8; n];
                    let _ = s.read_exact(&mut req).await;
                    let _ = s.write_all(b"OKAY0004beef").await;
                });
            }
        });
        addr
    }

    struct TestHub {
        addr: String,
        ctx: Arc<HubCtx>,
        link: PeerLink,
    }

    async fn hub_with(allowed: &str, nodes: &[&str]) -> TestHub {
        let nodes: Vec<String> = nodes.iter().map(|s| (*s).to_owned()).collect();
        let (ctx, mut links) = build(psk(), vec![Cidr::parse(allowed).unwrap()], &nodes)
            .await
            .unwrap();
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        tokio::spawn(serve(l, ctx.clone()));
        let link = links.remove(&nodes[0]).unwrap();
        TestHub { addr, ctx, link }
    }

    async fn wait_for<T: Clone>(
        rx: &mut watch::Receiver<T>,
        what: &str,
        cond: impl Fn(&T) -> bool,
    ) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if cond(&rx.borrow()) {
                    return;
                }
                rx.changed().await.unwrap();
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
    }

    #[tokio::test]
    async fn end_to_end_node_dials_hub() {
        let adb = fake_adb().await;
        let hub = hub_with("127.0.0.0/8", &["n1"]).await;
        let (mut node_rx, _t) = spawn(
            "n1",
            std::slice::from_ref(&hub.addr),
            psk(),
            &adb,
            PROBE_INTERVAL,
        );
        let mut rx = hub.link.subscribe();
        wait_for(&mut rx, "node up", |s| s.up).await;
        wait_for(&mut node_rx, "node status", |s| s.up).await;
        let st = hub.link.status();
        assert_eq!(st.route.as_deref(), Some(hub.addr.as_str()));
        assert!(st.remote.is_some() && st.since.is_some());
        assert_eq!(
            hub.link.client.server_query("host:version").await.unwrap(),
            "beef"
        );
        // Several connections in a row (each one is a reverse dial).
        for _ in 0..3 {
            assert_eq!(
                hub.link.client.server_query("host:version").await.unwrap(),
                "beef"
            );
        }
    }

    fn scan_service() -> (Arc<ScanService>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "adbhub-node-scan-{}-{}",
            std::process::id(),
            random_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = crate::config::Config {
            cache_dir: dir.clone(),
            ..Default::default()
        };
        (ScanService::new(&cfg).unwrap(), dir)
    }

    #[tokio::test]
    async fn hub_asks_a_node_to_scan_and_gets_its_results() {
        let adb = fake_adb().await;
        let hub = hub_with("127.0.0.0/8", &["n1"]).await;
        let (_handle, shared) = spawn_shared(
            "n1",
            std::slice::from_ref(&hub.addr),
            psk(),
            &adb,
            PROBE_INTERVAL,
        );
        let (svc, dir) = scan_service();
        shared.set_scan(svc.clone());
        let mut rx = hub.link.subscribe();
        wait_for(&mut rx, "node up", |s| s.up).await;
        // Port 1 on a loopback /30: nothing answers, the scan still completes.
        let json = hub
            .ctx
            .scan_node("n1", r#"{"subnets":["127.0.0.0/30"],"ports":[1]}"#)
            .await
            .unwrap();
        let reply: ScanReply = serde_json::from_str(&json).unwrap();
        assert!(reply.error.is_none(), "{reply:?}");
        assert!(reply.found.is_empty());
        // The node kept its own results too.
        assert!(svc.snapshot().hosts.contains_key(svc.host()));
        assert!(hub.ctx.scan_node("nope", "{}").await.is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_node_without_a_scan_service_says_so() {
        let adb = fake_adb().await;
        let hub = hub_with("127.0.0.0/8", &["n1"]).await;
        let (_handle, _shared) = spawn_shared(
            "n1",
            std::slice::from_ref(&hub.addr),
            psk(),
            &adb,
            PROBE_INTERVAL,
        );
        let mut rx = hub.link.subscribe();
        wait_for(&mut rx, "node up", |s| s.up).await;
        let json = hub.ctx.scan_node("n1", "{}").await.unwrap();
        let reply: ScanReply = serde_json::from_str(&json).unwrap();
        assert!(reply.error.unwrap().contains("disabled"));
    }

    #[tokio::test]
    async fn a_node_reports_a_scan_on_its_own() {
        let adb = fake_adb().await;
        let hub = hub_with("127.0.0.0/8", &["n1"]).await;
        let (tx, mut reports) = mpsc::unbounded_channel();
        hub.ctx.set_scan_reports(tx);
        let (_handle, shared) = spawn_shared(
            "n1",
            std::slice::from_ref(&hub.addr),
            psk(),
            &adb,
            PROBE_INTERVAL,
        );
        let mut rx = hub.link.subscribe();
        wait_for(&mut rx, "node up", |s| s.up).await;
        shared.report_scan(&ScanReply::failed("boom")).await;
        let (node, json) = tokio::time::timeout(Duration::from_secs(5), reports.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(node, "n1");
        let reply: ScanReply = serde_json::from_str(&json).unwrap();
        assert_eq!(reply.error.as_deref(), Some("boom"));
    }

    #[tokio::test]
    async fn wrong_psk_never_connects() {
        let adb = fake_adb().await;
        let hub = hub_with("127.0.0.0/8", &["n1"]).await;
        let other = Psk::new(&[b'z'; 40]).unwrap();
        let (_rx, _t) = spawn(
            "n1",
            std::slice::from_ref(&hub.addr),
            other,
            &adb,
            PROBE_INTERVAL,
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!hub.link.status().up);
        assert!(hub.link.client.server_query("host:version").await.is_err());
    }

    #[tokio::test]
    async fn unlisted_node_name_is_rejected() {
        let adb = fake_adb().await;
        let hub = hub_with("127.0.0.0/8", &["n1"]).await;
        let (rx, _t) = spawn(
            "intruder",
            std::slice::from_ref(&hub.addr),
            psk(),
            &adb,
            PROBE_INTERVAL,
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!hub.link.status().up);
        assert!(!rx.borrow().up);
    }

    #[tokio::test]
    async fn disallowed_source_is_dropped() {
        let adb = fake_adb().await;
        let hub = hub_with("100.64.0.0/10", &["n1"]).await;
        let (_rx, _t) = spawn(
            "n1",
            std::slice::from_ref(&hub.addr),
            psk(),
            &adb,
            PROBE_INTERVAL,
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!hub.link.status().up);
    }

    #[tokio::test]
    async fn node_disconnect_marks_it_down() {
        let adb = fake_adb().await;
        let hub = hub_with("127.0.0.0/8", &["n1"]).await;
        let (_rx, tasks) = spawn(
            "n1",
            std::slice::from_ref(&hub.addr),
            psk(),
            &adb,
            PROBE_INTERVAL,
        );
        let mut rx = hub.link.subscribe();
        wait_for(&mut rx, "node up", |s| s.up).await;
        for t in tasks {
            t.abort();
        }
        wait_for(&mut rx, "node down", |s| !s.up).await;
        assert!(hub.link.client.server_query("host:version").await.is_err());
    }

    #[tokio::test]
    async fn fails_over_and_switches_back_to_the_preferred_route() {
        let adb = fake_adb().await;
        let hub = hub_with("127.0.0.0/8", &["n1"]).await;
        // Reserve a port for the preferred route, but do not listen yet.
        let reserve = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let first = reserve.local_addr().unwrap().to_string();
        drop(reserve);

        let (mut node_rx, _t) = spawn(
            "n1",
            &[first.clone(), hub.addr.clone()],
            psk(),
            &adb,
            Duration::from_millis(100),
        );
        let mut rx = hub.link.subscribe();
        wait_for(&mut rx, "node up", |s| s.up).await;
        assert_eq!(node_rx.borrow().route_index, Some(1));
        assert_eq!(hub.link.status().route.as_deref(), Some(hub.addr.as_str()));
        assert_eq!(
            hub.link.client.server_query("host:version").await.unwrap(),
            "beef"
        );

        // The preferred route comes up (same hub); the probe moves the node back to it.
        let l = TcpListener::bind(&first).await.unwrap();
        tokio::spawn(serve(l, hub.ctx.clone()));
        wait_for(&mut node_rx, "switch back", |s| s.route_index == Some(0)).await;
        wait_for(&mut rx, "reconnect on the preferred route", |s| {
            s.up && s.route.as_deref() == Some(first.as_str())
        })
        .await;
        assert_eq!(
            hub.link.client.server_query("host:version").await.unwrap(),
            "beef"
        );
    }

    fn view(id: &str, index: Option<u16>, pinned: Option<u16>) -> DeviceView {
        serde_json::from_value(serde_json::json!({
            "id": id, "label": id, "configured": index.is_some(), "online": true,
            "state": "device", "transports": [], "form_factor": "phone",
            "connect_targets": [], "commands": [],
            "can_unlock": false, "usb_stuck": false,
            "relay_index": index, "relay_port": pinned,
        }))
        .unwrap()
    }

    #[test]
    fn relay_ports_are_stable() {
        // mp4 p11 px5 zf10: the hub's sorted configured IDs; this node sees only some.
        let devices = vec![
            view("zf10", Some(3), None),
            view("px5", Some(2), None),
            view("p11", Some(1), Some(60000)),
        ];
        assert_eq!(preferred_port(&devices, "px5", 55555), Some(55557));
        assert_eq!(preferred_port(&devices, "zf10", 55555), Some(55558));
        // A pinned port wins.
        assert_eq!(preferred_port(&devices, "p11", 55555), Some(60000));
        // Unknown, or unconfigured (no slot): none.
        assert_eq!(preferred_port(&devices, "nope", 55555), None);
        let extra = vec![view("gk4-ABC", None, None)];
        assert_eq!(preferred_port(&extra, "gk4-ABC", 55555), None);
        assert_eq!(preferred_port(&devices, "zf10", u16::MAX), None);
    }

    #[tokio::test]
    async fn busy_preferred_port_falls_back_to_another() {
        let adb = fake_adb().await;
        let hub = hub_with("127.0.0.0/8", &["n1"]).await;
        let (_h, node) = spawn_shared(
            "n1",
            std::slice::from_ref(&hub.addr),
            psk(),
            &adb,
            PROBE_INTERVAL,
        );
        let busy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let busy_port = busy.local_addr().unwrap().port();
        let port = node.proxy_port("a", Some(busy_port)).await.unwrap();
        assert_ne!(port, busy_port);
        // A free preferred port is used, and kept.
        let free = {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            l.local_addr().unwrap().port()
        };
        assert_eq!(node.proxy_port("b", Some(free)).await.unwrap(), free);
        assert_eq!(node.proxy_port("b", None).await.unwrap(), free);
        assert_eq!(node.relays().await.len(), 2);
    }

    #[test]
    fn device_ids_are_validated() {
        assert!(valid_device("zf10"));
        assert!(!valid_device("a b"));
        assert!(!valid_device("a\nb"));
    }

    struct FakeServices {
        denied: &'static str,
    }

    impl HubServices for FakeServices {
        fn devices_json(&self, node: &str) -> BoxFuture<String> {
            let json = format!("[\"for {node}\"]");
            Box::pin(async move { json })
        }
        fn may_reach(&self, _node: &str, device: &str) -> bool {
            device != self.denied
        }
        fn proxy(&self, _node: &str, device: &str, mut stream: TcpStream) -> BoxFuture<()> {
            let device = device.to_owned();
            Box::pin(async move {
                let _ = stream.write_all(format!("hello {device}").as_bytes()).await;
            })
        }
    }

    #[tokio::test]
    async fn devices_request_and_device_proxy_over_the_cluster_channel() {
        let adb = fake_adb().await;
        let hub = hub_with("127.0.0.0/8", &["n1"]).await;
        hub.ctx
            .set_services(Arc::new(FakeServices { denied: "secret" }));
        let ((mut node_rx, _t), node) = spawn_shared(
            "n1",
            std::slice::from_ref(&hub.addr),
            psk(),
            &adb,
            PROBE_INTERVAL,
        );
        wait_for(&mut node_rx, "node up", |s| s.up).await;
        assert_eq!(node.devices_json().await.unwrap(), "[\"for n1\"]");

        // An allowed device is relayed through a stable loopback port.
        let port = node.proxy_port("zf10", None).await.unwrap();
        assert_eq!(node.proxy_port("zf10", None).await.unwrap(), port);
        let mut conn = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let mut got = String::new();
        conn.read_to_string(&mut got).await.unwrap();
        assert_eq!(got, "hello zf10");
        // The hub knows the port, so the node's own adb listing can ignore it.
        tokio::time::timeout(Duration::from_secs(5), async {
            while !hub.link.is_proxy_port(port) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("hub learns the relay port");

        // A denied device is dropped without a byte.
        let denied = node.proxy_port("secret", None).await.unwrap();
        let mut conn = TcpStream::connect(("127.0.0.1", denied)).await.unwrap();
        let mut got = String::new();
        conn.read_to_string(&mut got).await.unwrap();
        assert!(got.is_empty());
    }

    #[test]
    fn default_port_is_added() {
        assert_eq!(with_port("hub.example"), "hub.example:5038");
        assert_eq!(with_port("hub.example:6000"), "hub.example:6000");
    }
}
