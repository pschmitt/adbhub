use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use base64::Engine;
use num_bigint::BigUint;
use rand::RngCore;
use sha2::{Digest, Sha256};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, Notify, mpsc};
use tracing::{debug, info, warn};

use crate::adb::{AdbClient, AdbDevice, DeviceRegistry};
use crate::cluster::{BoxFuture, HubServices};
use crate::config::{ClusterConfig, Config, DeviceConfig};

const A_CNXN: u32 = 0x4E58_4E43;
const A_AUTH: u32 = 0x4854_5541;
const A_OPEN: u32 = 0x4E45_504F;
const A_OKAY: u32 = 0x5941_4B4F;
const A_CLSE: u32 = 0x4553_4C43;
const A_WRTE: u32 = 0x4554_5257;

const AUTH_TOKEN: u32 = 1;
const AUTH_SIGNATURE: u32 = 2;
const AUTH_RSAPUBLICKEY: u32 = 3;

const ADB_VERSION: u32 = 0x0100_0001;
const MAX_PAYLOAD: u32 = 256 * 1024;
const MAX_INCOMING_PACKET: usize = 16 * 1024 * 1024;
const TOKEN_SIZE: usize = 20;
const CONNECT_MIN_INTERVAL: Duration = Duration::from_secs(10);

/// Transport features this relay does not implement itself.
const EXCLUDED_FEATURES: &[&str] = &["delayed_ack"];

/// ASN.1 DER DigestInfo prefix for SHA-1.
const SHA1_DIGEST_INFO: &[u8] = &[
    0x30, 0x21, 0x30, 0x09, 0x06, 0x05, 0x2b, 0x0e, 0x03, 0x02, 0x1a, 0x05, 0x00, 0x04, 0x14,
];

#[derive(Debug, Clone)]
pub struct AdbPubKey {
    pub n: BigUint,
    pub e: BigUint,
}

/// Parse an Android-format RSA public key (`adbkey.pub` line).
pub fn parse_adb_pubkey(line: &str) -> Result<AdbPubKey> {
    let token = line
        .split_whitespace()
        .next()
        .ok_or_else(|| anyhow!("empty pubkey line"))?;
    let blob = base64::engine::general_purpose::STANDARD
        .decode(token)
        .context("base64 decode adbkey.pub")?;
    if blob.len() < 12 {
        return Err(anyhow!("adbkey blob too short"));
    }
    let words = u32::from_le_bytes(blob[0..4].try_into().unwrap()) as usize;
    let size = words
        .checked_mul(4)
        .ok_or_else(|| anyhow!("invalid words"))?;
    let e_offset = 8 + 2 * size;
    if blob.len() < e_offset + 4 {
        return Err(anyhow!("adbkey blob truncated"));
    }
    let n = BigUint::from_bytes_le(&blob[8..8 + size]);
    let e_val = u32::from_le_bytes(blob[e_offset..e_offset + 4].try_into().unwrap());
    Ok(AdbPubKey {
        n,
        e: BigUint::from(e_val),
    })
}

pub fn load_authorized_keys(path: &std::path::Path) -> Result<Vec<AdbPubKey>> {
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("reading authorized keys {}", path.display()))?;
    let mut keys = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        match parse_adb_pubkey(trimmed) {
            Ok(k) => keys.push(k),
            Err(err) => warn!("skipping unreadable adb key: {err}"),
        }
    }
    Ok(keys)
}

/// Verify an ADB `AUTH_SIGNATURE` (RSASSA-PKCS1-v1_5 with SHA-1 DigestInfo over the 20-byte token).
pub fn verify_signature(keys: &[AdbPubKey], token: &[u8], signature: &[u8]) -> bool {
    let sig = BigUint::from_bytes_be(signature);
    for key in keys {
        let size = (key.n.bits() as usize).div_ceil(8);
        if signature.len() != size || sig >= key.n {
            continue;
        }
        let Some(padding) = size
            .checked_sub(3)
            .and_then(|v| v.checked_sub(SHA1_DIGEST_INFO.len()))
            .and_then(|v| v.checked_sub(token.len()))
        else {
            continue;
        };
        let mut expected = Vec::with_capacity(size);
        expected.extend_from_slice(&[0x00, 0x01]);
        expected.resize(expected.len() + padding, 0xff);
        expected.push(0x00);
        expected.extend_from_slice(SHA1_DIGEST_INFO);
        expected.extend_from_slice(token);

        let recovered = sig.modpow(&key.e, &key.n).to_bytes_be();
        let mut padded_recovered = vec![0u8; size.saturating_sub(recovered.len())];
        padded_recovered.extend_from_slice(&recovered);
        if padded_recovered == expected {
            return true;
        }
    }
    false
}

fn short_id(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    format!(
        "{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    )
}

#[derive(Clone)]
pub struct DeviceProxyContext {
    name: String,
    device: DeviceConfig,
    /// adb server for `connect` targets: the pinned node's, else the local one.
    adb: AdbClient,
    registry: Arc<DeviceRegistry>,
    authorized_keys_file: Option<PathBuf>,
    last_connect: Arc<Mutex<Option<Instant>>>,
}

impl DeviceProxyContext {
    /// The device wherever it is attached (local adb server or a cluster node).
    async fn find_device(&self) -> Result<Option<AdbDevice>> {
        if let Ok(dev) = self.registry.resolve(&self.name).await {
            return Ok(Some(dev));
        }
        // The tracker may lag behind a fresh plug-in or connect.
        self.registry.refresh_once().await?;
        Ok(self.registry.resolve(&self.name).await.ok())
    }

    async fn connect_targets(&self) {
        for target in &self.device.connect {
            match self.adb.connect(target).await {
                Ok(res) => info!(device = %self.name, %target, result = %res.trim(), "adb connect"),
                Err(err) => {
                    warn!(device = %self.name, %target, "adb connect failed: {err}");
                    continue;
                }
            }
            for _ in 0..10 {
                tokio::time::sleep(Duration::from_millis(500)).await;
                if matches!(self.find_device().await, Ok(Some(_))) {
                    return;
                }
            }
        }
    }

    async fn resolve_device(&self) -> Result<Option<AdbDevice>> {
        if let Some(dev) = self.find_device().await? {
            return Ok(Some(dev));
        }
        if self.device.connect.is_empty() {
            return Ok(None);
        }
        let should_connect = {
            let mut last = self.last_connect.lock().await;
            let ready = last.is_none_or(|t| t.elapsed() >= CONNECT_MIN_INTERVAL);
            if ready {
                *last = Some(Instant::now());
            }
            ready
        };
        if should_connect {
            self.connect_targets().await;
            return self.find_device().await;
        }
        Ok(None)
    }
}

/// What a hub offers its cluster nodes: the device list they may see and the
/// device proxies, served over the authenticated cluster channel instead of a TCP port.
pub struct ClusterServices {
    registry: Arc<DeviceRegistry>,
    cluster: ClusterConfig,
    devices: HashMap<String, DeviceProxyContext>,
}

impl ClusterServices {
    /// The devices (and the registry) whose access `cluster.node_devices` limits.
    pub fn new(cfg: &Config, registry: &Arc<DeviceRegistry>, proxies: ProxyDevices) -> Self {
        Self {
            registry: registry.clone(),
            cluster: cfg.cluster.clone(),
            devices: proxies,
        }
    }
}

impl HubServices for ClusterServices {
    fn devices_json(&self, node: &str) -> BoxFuture<String> {
        let registry = self.registry.clone();
        let cluster = self.cluster.clone();
        let node = node.to_owned();
        Box::pin(async move {
            let views: Vec<_> = registry
                .snapshot()
                .await
                .into_iter()
                .filter(|v| {
                    (v.configured && cluster.node_may_reach(&node, &v.id))
                        || v.server.as_deref() == Some(node.as_str())
                })
                .collect();
            serde_json::to_string(&views).unwrap_or_else(|_| "[]".to_owned())
        })
    }

    fn may_reach(&self, node: &str, device: &str) -> bool {
        self.devices.contains_key(device) && self.cluster.node_may_reach(node, device)
    }

    fn proxy(&self, node: &str, device: &str, stream: TcpStream) -> BoxFuture<()> {
        let ctx = self.devices.get(device).cloned();
        let peer = format!("node {node}");
        Box::pin(async move {
            if let Some(ctx) = ctx
                && let Err(err) = handle_client(stream, peer.clone(), ctx, false).await
            {
                debug!(%peer, "cluster proxy ended: {err}");
            }
        })
    }
}

/// The per-device proxy contexts, by device name.
pub type ProxyDevices = HashMap<String, DeviceProxyContext>;

/// Spawn all configured device ADB TCP proxies and reconnect loops.
pub async fn spawn_proxies(cfg: &Config, registry: &Arc<DeviceRegistry>) -> Result<ProxyDevices> {
    let mut contexts = HashMap::new();
    for (name, dev) in &cfg.devices {
        // A device bound to a cluster peer is reached through that peer's adb server.
        let adb = registry
            .adb_server(dev.server.as_deref())
            .with_context(|| format!("device {name}: unknown cluster peer"))?
            .clone();
        let ctx = DeviceProxyContext {
            name: name.clone(),
            device: dev.clone(),
            adb: adb.clone(),
            registry: registry.clone(),
            authorized_keys_file: cfg.authorized_keys_file.clone(),
            last_connect: Arc::new(Mutex::new(None)),
        };
        contexts.insert(name.clone(), ctx.clone());

        if dev.usb_selfheal {
            crate::usbheal::spawn(name.clone(), dev.clone(), registry.clone());
        }

        // Background reconnect loop if `connect` targets are configured
        if !dev.connect.is_empty() {
            let bg_ctx = ctx.clone();
            let interval = Duration::from_secs(cfg.connect_interval.max(5));
            tokio::spawn(async move {
                loop {
                    if let Err(err) = bg_ctx.resolve_device().await {
                        debug!(device = %bg_ctx.name, "reconnect check failed: {err}");
                    }
                    tokio::time::sleep(interval).await;
                }
            });
        }

        let Some(proxy) = dev.proxy.as_ref().filter(|p| p.enable) else {
            continue;
        };

        for spec in proxy.listen_specs(cfg.proxy_listen.as_deref()) {
            let listener = bind_listener(&spec)
                .with_context(|| format!("binding ADB proxy for {name} on {spec}"))?;
            info!(device = %name, listen = %spec, "ADB proxy listening");
            let task_ctx = ctx.clone();
            tokio::spawn(async move {
                loop {
                    match listener.accept().await {
                        Ok((stream, peer)) => {
                            let _ = stream.set_nodelay(true);
                            let c = task_ctx.clone();
                            tokio::spawn(async move {
                                if let Err(err) =
                                    handle_client(stream, peer.to_string(), c, true).await
                                {
                                    debug!(%peer, "adb proxy client ended: {err}");
                                }
                            });
                        }
                        Err(err) => {
                            warn!(listen = %spec, "accept failed: {err}");
                            tokio::time::sleep(Duration::from_millis(200)).await;
                        }
                    }
                }
            });
        }
    }
    Ok(contexts)
}

fn bind_listener(spec: &str) -> Result<TcpListener> {
    let (target, port_str) = spec
        .rsplit_once(':')
        .ok_or_else(|| anyhow!("invalid listen spec {spec:?}"))?;
    let port: u16 = port_str.parse()?;

    let (domain, addr, iface): (Domain, SocketAddr, Option<&str>) =
        if let Some(iface) = target.strip_prefix('%') {
            (
                Domain::IPV6,
                SocketAddr::new(IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED), port),
                Some(iface),
            )
        } else {
            let ip: IpAddr = target.trim_matches(&['[', ']'][..]).parse()?;
            let domain = if ip.is_ipv6() {
                Domain::IPV6
            } else {
                Domain::IPV4
            };
            (domain, SocketAddr::new(ip, port), None)
        };

    let sock = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?;
    sock.set_reuse_address(true)?;
    if domain == Domain::IPV6 {
        sock.set_only_v6(iface.is_none())?;
    }
    #[cfg(target_os = "linux")]
    if let Some(iface_name) = iface {
        sock.bind_device(Some(iface_name.as_bytes()))?;
    }
    sock.bind(&addr.into())?;
    sock.listen(16)?;
    sock.set_nonblocking(true)?;
    Ok(TcpListener::from_std(sock.into())?)
}

#[derive(Debug)]
struct AdbPacket {
    command: u32,
    arg0: u32,
    arg1: u32,
    payload: Vec<u8>,
}

impl AdbPacket {
    fn encode(&self) -> Vec<u8> {
        let checksum: u32 = self
            .payload
            .iter()
            .fold(0u32, |acc, &b| acc.wrapping_add(b as u32));
        let mut buf = Vec::with_capacity(24 + self.payload.len());
        buf.extend_from_slice(&self.command.to_le_bytes());
        buf.extend_from_slice(&self.arg0.to_le_bytes());
        buf.extend_from_slice(&self.arg1.to_le_bytes());
        buf.extend_from_slice(&(self.payload.len() as u32).to_le_bytes());
        buf.extend_from_slice(&checksum.to_le_bytes());
        buf.extend_from_slice(&(self.command ^ 0xFFFF_FFFF).to_le_bytes());
        buf.extend_from_slice(&self.payload);
        buf
    }
}

async fn read_packet<R: AsyncReadExt + Unpin>(reader: &mut R) -> Result<AdbPacket> {
    let mut hdr = [0u8; 24];
    reader.read_exact(&mut hdr).await?;
    let command = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
    let arg0 = u32::from_le_bytes(hdr[4..8].try_into().unwrap());
    let arg1 = u32::from_le_bytes(hdr[8..12].try_into().unwrap());
    let length = u32::from_le_bytes(hdr[12..16].try_into().unwrap()) as usize;
    let magic = u32::from_le_bytes(hdr[20..24].try_into().unwrap());
    if magic != (command ^ 0xFFFF_FFFF) {
        return Err(anyhow!("bad adb packet magic"));
    }
    if length > MAX_INCOMING_PACKET {
        return Err(anyhow!("adb packet too large ({length} bytes)"));
    }
    let mut payload = vec![0u8; length];
    if length > 0 {
        reader.read_exact(&mut payload).await?;
    }
    Ok(AdbPacket {
        command,
        arg0,
        arg1,
        payload,
    })
}

struct RelayStream {
    remote_id: u32,
    writer: tokio::net::tcp::OwnedWriteHalf,
    acked: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}

/// Serve one adb client on `stream`. `require_keys` applies `authorized_keys_file`;
/// cluster connections skip it, the PSK handshake already authenticated them.
async fn handle_client<S>(
    stream: S,
    peer: String,
    ctx: DeviceProxyContext,
    require_keys: bool,
) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + 'static,
{
    let (mut client_read, mut client_write) = tokio::io::split(stream);

    let cnxn = read_packet(&mut client_read).await?;
    if cnxn.command != A_CNXN {
        return Err(anyhow!("expected CNXN"));
    }
    let max_payload = cnxn.arg1.clamp(4096, MAX_PAYLOAD) as usize;

    // Optional RSA key authentication
    if let Some(keys_path) = ctx.authorized_keys_file.as_ref().filter(|_| require_keys) {
        let keys = load_authorized_keys(keys_path)?;
        let mut token = [0u8; TOKEN_SIZE];
        rand::rng().fill_bytes(&mut token);
        let pkt = AdbPacket {
            command: A_AUTH,
            arg0: AUTH_TOKEN,
            arg1: 0,
            payload: token.to_vec(),
        };
        client_write.write_all(&pkt.encode()).await?;
        client_write.flush().await?;

        loop {
            let resp = read_packet(&mut client_read).await?;
            if resp.command != A_AUTH {
                continue;
            }
            if resp.arg0 == AUTH_SIGNATURE {
                if verify_signature(&keys, &token, &resp.payload) {
                    break;
                }
                rand::rng().fill_bytes(&mut token);
                let retry = AdbPacket {
                    command: A_AUTH,
                    arg0: AUTH_TOKEN,
                    arg1: 0,
                    payload: token.to_vec(),
                };
                client_write.write_all(&retry.encode()).await?;
                client_write.flush().await?;
            } else if resp.arg0 == AUTH_RSAPUBLICKEY {
                let key_str = String::from_utf8_lossy(
                    resp.payload
                        .split(|&b| b == 0)
                        .next()
                        .unwrap_or(&resp.payload),
                );
                warn!(
                    %peer,
                    key = %short_id(&key_str),
                    "rejected unauthorized adb client key"
                );
                // Hold connection open like adbd so client does not spin-reconnect
                while read_packet(&mut client_read).await.is_ok() {}
                return Ok(());
            }
        }
    }

    let Some(device) = ctx.resolve_device().await? else {
        debug!(%peer, device = %ctx.name, "no matching online device");
        return Ok(());
    };
    let serial = device.serial.clone();
    info!(%peer, device = %ctx.name, serial_hash = %short_id(&serial), "adb proxy connected");

    let banner = build_banner(ctx.registry.adb_for(&device), &device).await;
    let cnxn_reply = AdbPacket {
        command: A_CNXN,
        arg0: ADB_VERSION,
        arg1: MAX_PAYLOAD,
        payload: banner.into_bytes(),
    };
    client_write.write_all(&cnxn_reply.encode()).await?;
    client_write.flush().await?;

    // Outbound packet writer task
    let (tx, mut rx) = mpsc::channel::<AdbPacket>(128);
    let writer_task = tokio::spawn(async move {
        while let Some(pkt) = rx.recv().await {
            if client_write.write_all(&pkt.encode()).await.is_err() {
                break;
            }
            if client_write.flush().await.is_err() {
                break;
            }
        }
    });

    let streams: Arc<Mutex<HashMap<u32, RelayStream>>> = Arc::new(Mutex::new(HashMap::new()));
    let mut next_local_id: u32 = 1;

    loop {
        let pkt = match read_packet(&mut client_read).await {
            Ok(p) => p,
            Err(_) => break,
        };
        match pkt.command {
            A_OPEN => {
                let service = String::from_utf8_lossy(
                    pkt.payload
                        .split(|&b| b == 0)
                        .next()
                        .unwrap_or(&pkt.payload),
                )
                .into_owned();
                let remote_id = pkt.arg0;
                let local_id = next_local_id;
                next_local_id = next_local_id.wrapping_add(1).max(1);

                let adb = ctx.registry.adb_for(&device).clone();
                let serial = serial.clone();
                let peer = peer.clone();
                let tx = tx.clone();
                let streams = Arc::clone(&streams);

                tokio::spawn(async move {
                    match adb.open_device_service(&serial, &service).await {
                        Ok(dev_stream) => {
                            let (mut dev_read, dev_write) = dev_stream.into_split();
                            let acked = Arc::new(Notify::new());
                            let acked_pump = Arc::clone(&acked);
                            let tx_pump = tx.clone();
                            let streams_pump = Arc::clone(&streams);

                            let pump = tokio::spawn(async move {
                                let mut buf = vec![0u8; max_payload];
                                loop {
                                    match dev_read.read(&mut buf).await {
                                        Ok(0) | Err(_) => break,
                                        Ok(n) => {
                                            if tx_pump
                                                .send(AdbPacket {
                                                    command: A_WRTE,
                                                    arg0: local_id,
                                                    arg1: remote_id,
                                                    payload: buf[..n].to_vec(),
                                                })
                                                .await
                                                .is_err()
                                            {
                                                break;
                                            }
                                            acked_pump.notified().await;
                                        }
                                    }
                                }
                                if streams_pump.lock().await.remove(&local_id).is_some() {
                                    let _ = tx_pump
                                        .send(AdbPacket {
                                            command: A_CLSE,
                                            arg0: local_id,
                                            arg1: remote_id,
                                            payload: Vec::new(),
                                        })
                                        .await;
                                }
                            });

                            streams.lock().await.insert(
                                local_id,
                                RelayStream {
                                    remote_id,
                                    writer: dev_write,
                                    acked,
                                    task: pump,
                                },
                            );
                            let _ = tx
                                .send(AdbPacket {
                                    command: A_OKAY,
                                    arg0: local_id,
                                    arg1: remote_id,
                                    payload: Vec::new(),
                                })
                                .await;
                        }
                        Err(err) => {
                            debug!(%peer, service = %service.split(':').next().unwrap_or(""), "open failed: {err}");
                            let _ = tx
                                .send(AdbPacket {
                                    command: A_CLSE,
                                    arg0: 0,
                                    arg1: remote_id,
                                    payload: Vec::new(),
                                })
                                .await;
                        }
                    }
                });
            }
            A_WRTE => {
                let local_id = pkt.arg1;
                let remote_id = pkt.arg0;
                let mut map = streams.lock().await;
                if let Some(st) = map.get_mut(&local_id) {
                    if st.writer.write_all(&pkt.payload).await.is_ok()
                        && st.writer.flush().await.is_ok()
                    {
                        let _ = tx
                            .send(AdbPacket {
                                command: A_OKAY,
                                arg0: local_id,
                                arg1: st.remote_id,
                                payload: Vec::new(),
                            })
                            .await;
                    } else {
                        if let Some(removed) = map.remove(&local_id) {
                            removed.task.abort();
                        }
                        let _ = tx
                            .send(AdbPacket {
                                command: A_CLSE,
                                arg0: local_id,
                                arg1: remote_id,
                                payload: Vec::new(),
                            })
                            .await;
                    }
                } else {
                    let _ = tx
                        .send(AdbPacket {
                            command: A_CLSE,
                            arg0: local_id,
                            arg1: remote_id,
                            payload: Vec::new(),
                        })
                        .await;
                }
            }
            A_OKAY => {
                let local_id = pkt.arg1;
                if let Some(st) = streams.lock().await.get(&local_id) {
                    st.acked.notify_one();
                }
            }
            A_CLSE => {
                let local_id = pkt.arg1;
                if let Some(st) = streams.lock().await.remove(&local_id) {
                    st.task.abort();
                }
            }
            A_CNXN => break,
            _ => {}
        }
    }

    for (_, st) in streams.lock().await.drain() {
        st.task.abort();
    }
    drop(tx);
    let _ = writer_task.await;
    Ok(())
}

async fn build_banner(adb: &AdbClient, dev: &AdbDevice) -> String {
    let features = adb
        .device_features(&dev.serial)
        .await
        .unwrap_or_default()
        .trim()
        .split(',')
        .filter(|f| !f.is_empty() && !EXCLUDED_FEATURES.contains(f))
        .collect::<Vec<_>>()
        .join(",");
    let product = dev.product.as_deref().unwrap_or("");
    let model = dev.model.as_deref().unwrap_or("");
    let device = dev.device.as_deref().unwrap_or("");
    format!(
        "device::ro.product.name={product};ro.product.model={model};ro.product.device={device};features={features}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_validates_packet_magic() {
        let pkt = AdbPacket {
            command: A_CNXN,
            arg0: ADB_VERSION,
            arg1: MAX_PAYLOAD,
            payload: b"device::".to_vec(),
        };
        let encoded = pkt.encode();
        assert_eq!(encoded.len(), 24 + 8);
        let magic = u32::from_le_bytes(encoded[20..24].try_into().unwrap());
        assert_eq!(magic, A_CNXN ^ 0xFFFF_FFFF);
    }

    #[test]
    fn parses_synthetic_adb_pubkey() {
        // Minimal 64-word (2048-bit) synthetic key blob: words=64, n0inv=0, n=..., rr=..., e=65537
        let words: u32 = 64;
        let size = (words * 4) as usize;
        let mut blob = vec![0u8; 8 + 2 * size + 4];
        blob[0..4].copy_from_slice(&words.to_le_bytes());
        blob[8] = 0x55;
        blob[8 + size - 1] = 0xAA;
        blob[8 + 2 * size..8 + 2 * size + 4].copy_from_slice(&65537u32.to_le_bytes());
        let line = format!(
            "{} user@host",
            base64::engine::general_purpose::STANDARD.encode(&blob)
        );
        let key = parse_adb_pubkey(&line).unwrap();
        assert_eq!(key.e, BigUint::from(65537u32));
        assert!(key.n > BigUint::from(0u32));
    }
}
