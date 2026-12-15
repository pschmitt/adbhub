//! Hub side: the cluster listener.
//!
//! Nodes dial in and authenticate with the pre-shared key; the first line after
//! the handshake says what the connection is:
//!
//! * `CONTROL <name> <route>`: the node's persistent control connection. The
//!   hub sends `OPEN <id>` when it needs an adb connection; both sides send
//!   `PING` lines as keepalive.
//! * `DATA <name> <id>`: a connection the node opened in answer to `OPEN <id>`.
//!   It is spliced to the local connection that asked, which is the loopback
//!   "adb server" the registry's `AdbClient` talks to.
//!
//! * `PROXY <name> <device>`: a node's connection to a configured device's adb
//!   transport, served like the device's proxy port but over the authenticated
//!   channel, when the node may reach that device (`cluster.node_devices`).
//!
//! Besides, a node may send these lines on its control connection:
//! `DEVICES <id>` (answered with `DEVICES <id> <json>`, the device list it may see)
//! and `LOCALPROXY <port>` (a loopback port it relays hub devices on).
//!
//! Network scans (see `docs/scan.md`): the hub sends `SCAN <id> <json opts>` and the
//! node answers `SCAN <id> <json reply>` once its scan is done; a node that scans on
//! a schedule sends `SCANREPORT <json reply>` by itself. Hubs and nodes ignore lines
//! they do not know, so either side may be older: an old node never answers a `SCAN`
//! and the request times out.
//!
//! The nodes are named up front (`cluster.nodes`), so each has a stable
//! loopback port whether or not it is connected.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use rand::RngCore;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc, oneshot, watch};
use tracing::{debug, info, warn};

use super::handshake::{self, Psk};
use super::{
    Cidr, HubServices, IDLE_TIMEOUT, PING_INTERVAL, PeerLink, PeerStatus, allowed, parse_cidrs,
    unix_now,
};
use crate::adb::AdbClient;
use crate::config::{ClusterConfig, DEFAULT_CLUSTER_PORT};

/// Connections that have not finished the handshake yet.
const MAX_UNAUTHENTICATED: usize = 32;
/// Failed handshakes per source IP per window before connections are dropped unread.
const MAX_FAILURES: u32 = 10;
const FAILURE_WINDOW: Duration = Duration::from_secs(60);
const BIND_RETRY: Duration = Duration::from_secs(10);

/// Failed-handshake bookkeeping per source IP; logs at most once a minute per IP.
#[derive(Default)]
pub struct FailureLimiter {
    inner: Mutex<HashMap<IpAddr, Failures>>,
}

struct Failures {
    window_start: Instant,
    count: u32,
    unlogged: u32,
    last_log: Option<Instant>,
}

impl FailureLimiter {
    /// Whether `ip` may still try a handshake.
    pub fn permitted(&self, ip: IpAddr) -> bool {
        let map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match map.get(&ip) {
            Some(f) if f.window_start.elapsed() < FAILURE_WINDOW => f.count < MAX_FAILURES,
            _ => true,
        }
    }

    /// Record a failure; returns the number of failures to report when a log line is due.
    pub fn record(&self, ip: IpAddr) -> Option<u32> {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        map.retain(|_, f| f.window_start.elapsed() < FAILURE_WINDOW * 5);
        let f = map.entry(ip).or_insert(Failures {
            window_start: now,
            count: 0,
            unlogged: 0,
            last_log: None,
        });
        if f.window_start.elapsed() >= FAILURE_WINDOW {
            f.window_start = now;
            f.count = 0;
        }
        f.count += 1;
        f.unlogged += 1;
        if f.last_log
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(60))
        {
            f.last_log = Some(now);
            Some(std::mem::take(&mut f.unlogged))
        } else {
            None
        }
    }
}

/// Longest wait for the node's answer to an `OPEN`.
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest first line after the handshake.
const MAX_LINE: usize = 256;
const LINE_TIMEOUT: Duration = Duration::from_secs(5);

/// The control connection of a node: a queue of lines for it, tagged with a
/// generation so a replaced connection does not clear its successor.
struct Control {
    generation: u64,
    tx: mpsc::Sender<String>,
}

/// A configured node: its loopback adb server and live state.
pub struct NodeSlot {
    name: String,
    status: watch::Sender<PeerStatus>,
    control: Mutex<Option<Control>>,
    next_generation: Mutex<u64>,
    pending: Mutex<HashMap<String, oneshot::Sender<TcpStream>>>,
    proxy_ports: Arc<Mutex<HashSet<u16>>>,
    /// Open `SCAN` requests by id.
    scans: Mutex<HashMap<String, oneshot::Sender<String>>>,
}

impl NodeSlot {
    fn lock_control(&self) -> std::sync::MutexGuard<'_, Option<Control>> {
        self.control.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_pending(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<String, oneshot::Sender<TcpStream>>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Make `tx` the node's control connection (a previous one is dropped).
    fn install(&self, tx: mpsc::Sender<String>, route: &str, remote: IpAddr) -> u64 {
        let generation = {
            let mut next = self
                .next_generation
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *next += 1;
            *next
        };
        *self.lock_control() = Some(Control { generation, tx });
        self.status.send_modify(|s| {
            s.up = true;
            s.route = Some(route.to_owned());
            s.since = Some(unix_now());
            s.remote = Some(remote.to_string());
            s.last_error = None;
        });
        generation
    }

    fn clear(&self, generation: u64, reason: &str) {
        let mut control = self.lock_control();
        if control.as_ref().is_some_and(|c| c.generation == generation) {
            *control = None;
            drop(control);
            self.lock_pending().clear();
            self.scans.lock().unwrap_or_else(|e| e.into_inner()).clear();
            self.proxy_ports
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            self.status.send_modify(|s| {
                s.up = false;
                s.last_error = Some(reason.to_owned());
            });
        }
    }

    /// Ask the node for a fresh data connection and wait for it.
    async fn open(&self) -> Option<TcpStream> {
        let tx = self.lock_control().as_ref().map(|c| c.tx.clone())?;
        let mut raw = [0u8; 16];
        rand::rng().fill_bytes(&mut raw);
        let id: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let (answer, wait) = oneshot::channel();
        self.lock_pending().insert(id.clone(), answer);
        if tx.send(format!("OPEN {id}\n")).await.is_err() {
            self.lock_pending().remove(&id);
            return None;
        }
        match tokio::time::timeout(OPEN_TIMEOUT, wait).await {
            Ok(Ok(stream)) => Some(stream),
            _ => {
                self.lock_pending().remove(&id);
                None
            }
        }
    }
}

/// Everything the listener needs to serve connections.
pub struct HubCtx {
    psk: Psk,
    allowed: Vec<Cidr>,
    limiter: FailureLimiter,
    pending_handshakes: Semaphore,
    nodes: BTreeMap<String, Arc<NodeSlot>>,
    services: OnceLock<Arc<dyn HubServices>>,
    /// Where `SCANREPORT` lines go: `(node, json)`.
    scan_reports: OnceLock<mpsc::UnboundedSender<(String, String)>>,
}

/// Longest wait for a node's answer to a `SCAN` (a scan of a /22 takes seconds).
#[allow(dead_code)] // used by the hub's scan service
const SCAN_TIMEOUT: Duration = Duration::from_secs(60);

impl HubCtx {
    /// Enable `DEVICES` and `PROXY` requests (once; later calls are ignored).
    pub fn set_services(&self, services: Arc<dyn HubServices>) {
        let _ = self.services.set(services);
    }

    #[allow(dead_code)] // used by the hub's scan service
    /// Receive the scan results nodes report on their own (once).
    pub fn set_scan_reports(&self, tx: mpsc::UnboundedSender<(String, String)>) {
        let _ = self.scan_reports.set(tx);
    }

    #[allow(dead_code)] // used by the hub's scan service
    /// Ask `node` to scan its networks: `opts` goes out as JSON, the node's JSON
    /// reply comes back. Fails when the node is not connected or does not answer
    /// (a node from before scans ignores the request).
    pub async fn scan_node(&self, node: &str, opts: &str) -> Result<String> {
        let slot = self
            .nodes
            .get(node)
            .with_context(|| format!("unknown cluster node {node:?}"))?;
        let tx = slot
            .lock_control()
            .as_ref()
            .map(|c| c.tx.clone())
            .with_context(|| format!("node {node} is not connected"))?;
        let mut raw = [0u8; 8];
        rand::rng().fill_bytes(&mut raw);
        let id: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let (answer, wait) = oneshot::channel();
        slot.scans
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), answer);
        let forget = || {
            slot.scans
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
        };
        if tx.send(format!("SCAN {id} {opts}\n")).await.is_err() {
            forget();
            anyhow::bail!("node {node} is not connected");
        }
        match tokio::time::timeout(SCAN_TIMEOUT, wait).await {
            Ok(Ok(json)) => Ok(json),
            _ => {
                forget();
                anyhow::bail!("node {node} did not answer the scan request (is it too old?)")
            }
        }
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn parse_listen(spec: &str) -> Result<SocketAddr> {
    if let Ok(addr) = spec.parse::<SocketAddr>() {
        return Ok(addr);
    }
    let ip: IpAddr = spec
        .parse()
        .with_context(|| format!("invalid cluster listen address {spec:?} (want ip:port)"))?;
    Ok(SocketAddr::new(ip, DEFAULT_CLUSTER_PORT))
}

/// Create the node slots with their loopback adb servers (no network listener yet).
pub async fn build(
    psk: Psk,
    allowed: Vec<Cidr>,
    node_names: &[String],
) -> Result<(Arc<HubCtx>, BTreeMap<String, PeerLink>)> {
    let mut nodes = BTreeMap::new();
    let mut links = BTreeMap::new();
    for name in node_names {
        anyhow::ensure!(valid_name(name), "invalid cluster node name {name:?}");
        let (status, status_rx) = watch::channel(PeerStatus::default());
        let proxy_ports = Arc::new(Mutex::new(HashSet::new()));
        let slot = Arc::new(NodeSlot {
            name: name.clone(),
            status,
            control: Mutex::new(None),
            next_generation: Mutex::new(0),
            pending: Mutex::new(HashMap::new()),
            proxy_ports: proxy_ports.clone(),
            scans: Mutex::new(HashMap::new()),
        });
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .context("binding cluster loopback relay")?;
        let client = AdbClient::new(listener.local_addr()?.to_string());
        tokio::spawn(relay(listener, slot.clone()));
        links.insert(
            name.clone(),
            PeerLink {
                client,
                status: status_rx,
                proxy_ports,
            },
        );
        nodes.insert(name.clone(), slot);
    }
    let ctx = Arc::new(HubCtx {
        psk,
        allowed,
        limiter: FailureLimiter::default(),
        pending_handshakes: Semaphore::new(MAX_UNAUTHENTICATED),
        nodes,
        services: OnceLock::new(),
        scan_reports: OnceLock::new(),
    });
    Ok((ctx, links))
}

/// Loopback side: every local connection is spliced to a fresh data connection of the node.
async fn relay(listener: TcpListener, slot: Arc<NodeSlot>) {
    loop {
        let Ok((mut local, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        let slot = slot.clone();
        tokio::spawn(async move {
            let _ = local.set_nodelay(true);
            match slot.open().await {
                Some(mut data) => {
                    let _ = tokio::io::copy_bidirectional(&mut local, &mut data).await;
                }
                None => debug!(node = %slot.name, "no data connection from the node"),
            }
        });
    }
}

/// Start the hub from the config: listeners plus a link per node. No-op without
/// `listen` addresses. Fails when the PSK is missing or too short; an address
/// that cannot be bound yet (interface not up) is retried in the background.
pub async fn start(
    cfg: &ClusterConfig,
) -> Result<(BTreeMap<String, PeerLink>, Option<Arc<HubCtx>>)> {
    if cfg.listen.is_empty() {
        anyhow::ensure!(
            cfg.nodes.is_empty(),
            "cluster.nodes is set but cluster.listen is not"
        );
        return Ok((BTreeMap::new(), None));
    }
    anyhow::ensure!(
        !cfg.nodes.is_empty(),
        "cluster.listen is set but cluster.nodes is empty: no node would be accepted"
    );
    let psk_file = cfg
        .psk_file
        .as_deref()
        .context("cluster.listen is set but cluster.psk_file is not")?;
    let psk = Psk::load(psk_file)?;
    let cidrs = parse_cidrs(&cfg.allowed_cidrs)?;
    let addrs = cfg
        .listen
        .iter()
        .map(|s| parse_listen(s))
        .collect::<Result<Vec<_>>>()?;
    let (ctx, links) = build(psk, cidrs, &cfg.nodes).await?;
    for addr in addrs {
        let ctx = ctx.clone();
        tokio::spawn(async move {
            let listener = loop {
                match TcpListener::bind(addr).await {
                    Ok(l) => break l,
                    Err(err) => {
                        warn!(%addr, "cluster listener bind failed: {err}; retrying");
                        tokio::time::sleep(BIND_RETRY).await;
                    }
                }
            };
            info!(%addr, "cluster listener up");
            serve(listener, ctx).await;
        });
    }
    Ok((links, Some(ctx)))
}

/// Accept loop for one bound listener.
pub async fn serve(listener: TcpListener, ctx: Arc<HubCtx>) {
    loop {
        match listener.accept().await {
            Ok((stream, peer)) => {
                let ctx = ctx.clone();
                tokio::spawn(async move { handle(stream, peer, &ctx).await });
            }
            Err(err) => {
                warn!("cluster accept failed: {err}");
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

/// Read one `\n`-terminated line without consuming anything after it.
async fn read_line(stream: &mut TcpStream) -> std::io::Result<String> {
    let mut line = Vec::new();
    loop {
        let byte = stream.read_u8().await?;
        if byte == b'\n' {
            return String::from_utf8(line).map_err(|_| std::io::ErrorKind::InvalidData.into());
        }
        if line.len() >= MAX_LINE {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        line.push(byte);
    }
}

fn reject(ctx: &HubCtx, ip: IpAddr, why: &str) {
    if let Some(n) = ctx.limiter.record(ip) {
        warn!(%ip, count = n, "cluster connection rejected: {why}");
    }
}

async fn handle(mut stream: TcpStream, peer: SocketAddr, ctx: &HubCtx) {
    let ip = peer.ip();
    if !allowed(&ctx.allowed, ip) {
        reject(ctx, ip, "source address not allowed");
        return;
    }
    if !ctx.limiter.permitted(ip) {
        return;
    }
    let Ok(permit) = ctx.pending_handshakes.try_acquire() else {
        debug!(%ip, "too many unauthenticated cluster connections; dropping");
        return;
    };
    let _ = stream.set_nodelay(true);
    let authenticated = async {
        handshake::server(&mut stream, &ctx.psk)
            .await
            .map_err(|e| e.to_string())?;
        tokio::time::timeout(LINE_TIMEOUT, read_line(&mut stream))
            .await
            .map_err(|_| "no request line".to_owned())?
            .map_err(|e| e.to_string())
    }
    .await;
    drop(permit);
    let line = match authenticated {
        Ok(line) => line,
        Err(err) => return reject(ctx, ip, &err),
    };
    let mut words = line.split(' ');
    match (words.next(), words.next(), words.next(), words.next()) {
        (Some("CONTROL"), Some(name), Some(route), None) => {
            let Some(slot) = ctx.nodes.get(name) else {
                return reject(ctx, ip, "node name not in cluster.nodes");
            };
            run_control(stream, ctx, slot, route, ip).await;
        }
        (Some("DATA"), Some(name), Some(id), None) => {
            let slot = ctx.nodes.get(name);
            let waiter = slot.and_then(|s| s.lock_pending().remove(id));
            match waiter {
                Some(waiter) => {
                    let _ = waiter.send(stream);
                }
                None => debug!(%ip, "cluster data connection without a pending request"),
            }
        }
        (Some("PROXY"), Some(name), Some(device), None) => {
            if !ctx.nodes.contains_key(name) {
                return reject(ctx, ip, "node name not in cluster.nodes");
            }
            let Some(services) = ctx.services.get() else {
                return debug!(%ip, "cluster proxy request before the hub is ready");
            };
            if !services.may_reach(name, device) {
                warn!(node = %name, %device, %ip, "cluster proxy denied: node may not reach this device");
                return;
            }
            info!(node = %name, %device, %ip, "cluster proxy access");
            services.proxy(name, device, stream).await;
        }
        _ => reject(ctx, ip, "malformed request line"),
    }
}

/// One line from a node's control connection.
fn control_line(ctx: &HubCtx, slot: &NodeSlot, tx: &mpsc::WeakSender<String>, line: &str) {
    if let Some(id) = line.strip_prefix("DEVICES ") {
        let id = id.trim().to_owned();
        let Some(services) = ctx.services.get().cloned() else {
            return;
        };
        let (tx, node) = (tx.clone(), slot.name.clone());
        tokio::spawn(async move {
            let json = services.devices_json(&node).await;
            if let Some(tx) = tx.upgrade() {
                let _ = tx.send(format!("DEVICES {id} {json}\n")).await;
            }
        });
    } else if let Some(rest) = line.strip_prefix("SCAN ") {
        if let Some((id, json)) = rest.split_once(' ')
            && let Some(waiter) = slot
                .scans
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(id)
        {
            let _ = waiter.send(json.to_owned());
        }
    } else if let Some(json) = line.strip_prefix("SCANREPORT ") {
        if let Some(tx) = ctx.scan_reports.get() {
            let _ = tx.send((slot.name.clone(), json.to_owned()));
        }
    } else if let Some(port) = line.strip_prefix("LOCALPROXY ")
        && let Ok(port) = port.trim().parse::<u16>()
    {
        slot.proxy_ports
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(port);
    }
}

async fn run_control(
    stream: TcpStream,
    ctx: &HubCtx,
    slot: &NodeSlot,
    route: &str,
    remote: IpAddr,
) {
    let (read, mut write) = tokio::io::split(stream);
    let mut lines = BufReader::new(read).lines();
    let (tx, mut rx) = mpsc::channel::<String>(16);
    // Weak, so that a replaced connection (its sender dropped) still ends.
    let reply = tx.downgrade();
    let generation = slot.install(tx, route, remote);
    info!(node = %slot.name, %remote, %route, "cluster node connected");

    let mut ping = tokio::time::interval(PING_INTERVAL);
    ping.tick().await;
    let idle = tokio::time::sleep(IDLE_TIMEOUT);
    tokio::pin!(idle);
    let reason = loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(line)) => {
                    idle.as_mut().reset(tokio::time::Instant::now() + IDLE_TIMEOUT);
                    control_line(ctx, slot, &reply, &line);
                }
                Ok(None) => break "node closed the connection".to_owned(),
                Err(err) => break err.to_string(),
            },
            msg = rx.recv() => match msg {
                Some(msg) => {
                    if let Err(err) = write.write_all(msg.as_bytes()).await {
                        break err.to_string();
                    }
                }
                None => break "replaced by a newer connection".to_owned(),
            },
            _ = ping.tick() => {
                if let Err(err) = write.write_all(b"PING\n").await {
                    break err.to_string();
                }
            }
            () = &mut idle => break "node went silent".to_owned(),
        }
    };
    info!(node = %slot.name, %reason, "cluster node disconnected");
    slot.clear(generation, &reason);
}
