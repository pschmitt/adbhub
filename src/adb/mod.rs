pub mod addrs;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{RwLock, broadcast};
use tracing::{debug, warn};

use crate::cluster::{PeerLink, PeerStatus};
use crate::config::{ConfirmConfig, DeviceConfig};

#[derive(Debug, Error)]
pub enum AdbError {
    #[error("adb server I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("adb server protocol error: {0}")]
    Protocol(String),
    #[error("adb server rejected request: {0}")]
    Rejected(String),
    #[error("device not found: {0}")]
    DeviceNotFound(String),
}

pub type Result<T> = std::result::Result<T, AdbError>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AdbDevice {
    pub serial: String,
    pub state: String,
    pub usb: Option<String>,
    pub product: Option<String>,
    pub model: Option<String>,
    pub device: Option<String>,
    pub transport_id: Option<String>,
    /// Cluster peer whose adb server reported this device (`None`: the local server).
    #[serde(default)]
    pub server: Option<String>,
}

impl AdbDevice {
    pub fn is_online(&self) -> bool {
        self.state == "device"
    }

    pub fn is_usb(&self) -> bool {
        self.usb.is_some()
    }

    pub fn transport_kind(&self) -> &'static str {
        if self.is_usb() {
            "usb"
        } else if self.serial.starts_with("127.0.0.1:") {
            "tunnel"
        } else {
            "tcp"
        }
    }

    pub fn matches(&self, needle: &str) -> bool {
        let want = needle.to_lowercase();
        if self.serial.to_lowercase().contains(&want) {
            return true;
        }
        for val in [&self.model, &self.product, &self.device]
            .into_iter()
            .flatten()
        {
            if val.to_lowercase().contains(&want) {
                return true;
            }
        }
        false
    }
}

#[derive(Debug, Clone)]
pub struct AdbClient {
    addr: String,
}

impl AdbClient {
    pub fn new(addr: impl Into<String>) -> Self {
        Self { addr: addr.into() }
    }

    /// `host:port` of the adb server this client talks to.
    pub fn addr(&self) -> &str {
        &self.addr
    }

    /// Send a host request to the adb server and return the open stream after `OKAY`.
    pub async fn server_request(&self, request: &str) -> Result<TcpStream> {
        let mut stream = TcpStream::connect(&self.addr).await?;
        let _ = stream.set_nodelay(true);
        write_smart_msg(&mut stream, request).await?;
        read_status(&mut stream).await?;
        Ok(stream)
    }

    /// Send a host request whose reply is a 4-hex-digit length-prefixed string.
    pub async fn server_query(&self, request: &str) -> Result<String> {
        let mut stream = self.server_request(request).await?;
        read_length_prefixed(&mut stream).await
    }

    /// Open a stream to `service` on `serial` through the adb server.
    pub async fn open_device_service(&self, serial: &str, service: &str) -> Result<TcpStream> {
        let mut stream = self
            .server_request(&format!("host:transport:{serial}"))
            .await?;
        write_smart_msg(&mut stream, service).await?;
        read_status(&mut stream).await?;
        Ok(stream)
    }

    /// List all devices via `host:devices-l`.
    pub async fn list_devices(&self) -> Result<Vec<AdbDevice>> {
        let raw = self.server_query("host:devices-l").await?;
        Ok(parse_devices_l(&raw))
    }

    /// Query `host-serial:<serial>:features`.
    pub async fn device_features(&self, serial: &str) -> Result<String> {
        self.server_query(&format!("host-serial:{serial}:features"))
            .await
    }

    /// Ask adb server to `adb connect <target>`.
    pub async fn connect(&self, target: &str) -> Result<String> {
        self.server_query(&format!("host:connect:{target}")).await
    }

    /// Ask adb server to `adb disconnect <target>`.
    pub async fn disconnect(&self, target: &str) -> Result<String> {
        self.server_query(&format!("host:disconnect:{target}"))
            .await
    }

    /// Ask adb server to `adb pair <target> <code>` (Android 11+ Wireless Debugging).
    pub async fn pair(&self, target: &str, code: &str) -> Result<String> {
        self.server_query(&format!("host:pair:{code}:{target}"))
            .await
    }

    /// Execute a shell command and return stdout+stderr as a string.
    pub async fn shell(&self, serial: &str, cmd: &str) -> Result<String> {
        let mut stream = self
            .open_device_service(serial, &format!("shell:{cmd}"))
            .await?;
        let mut out = Vec::new();
        stream.read_to_end(&mut out).await?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    /// Check whether the device screen is awake and whether the lockscreen/keyguard is active.
    pub async fn lock_state(&self, serial: &str) -> Result<(bool, bool)> {
        let out = self
            .shell(
                serial,
                // Only the foreground user ("(current)"): a locked work profile
                // or private space reports deviceLocked=1 too.
                "dumpsys trust 2>/dev/null | awk '/deviceLocked=/{if(/\\(current\\)/){print;f=1;exit} if(!first)first=$0} END{if(!f&&first!=\"\")print first}'; dumpsys window 2>/dev/null | grep -E 'mDreamingLockscreen=|mInputRestricted=|isStatusBarKeyguard=|mShowingLockscreen=' | head -n 8; dumpsys power 2>/dev/null | grep -E 'mWakefulness=|Display Power: state=' | head -n 4",
            )
            .await?;
        let locked = out.contains("deviceLocked=1")
            || out.contains("mDreamingLockscreen=true")
            || out.contains("mInputRestricted=true")
            || out.contains("isStatusBarKeyguard=true")
            || out.contains("mShowingLockscreen=true");
        let screen_on = out.contains("mWakefulness=Awake") || out.contains("state=ON");
        Ok((locked, screen_on))
    }

    /// Wake, dismiss keyguard swipe, and enter `pin` (using digit keyevents for numeric PINs).
    pub async fn unlock_with_pin(&self, serial: &str, pin: &str) -> Result<()> {
        // Wake up screen and swipe up to reveal PIN pad
        let _ = self
            .shell(
                serial,
                "input keyevent 224; sleep 0.3; input swipe 500 1600 500 400 200; sleep 0.4",
            )
            .await?;
        if pin.chars().all(|c| c.is_ascii_digit()) {
            let keycodes: Vec<String> = pin
                .bytes()
                .map(|b| ((b - b'0') as u32 + 7).to_string())
                .collect();
            let cmd = format!("input keyevent {} 66", keycodes.join(" "));
            let _ = self.shell(serial, &cmd).await?;
        } else {
            let escaped = pin.replace('\'', "'\\''");
            let cmd = format!("input text '{escaped}'; input keyevent 66");
            let _ = self.shell(serial, &cmd).await?;
        }
        Ok(())
    }

    /// Push bytes to `remote_path` on the device via ADB `sync:` protocol.
    pub async fn push_bytes(&self, serial: &str, remote_path: &str, data: &[u8]) -> Result<()> {
        let mut stream = self.open_device_service(serial, "sync:").await?;
        let spec = format!("{remote_path},0644");
        let spec_bytes = spec.as_bytes();
        stream.write_all(b"SEND").await?;
        stream
            .write_all(&(spec_bytes.len() as u32).to_le_bytes())
            .await?;
        stream.write_all(spec_bytes).await?;

        const CHUNK: usize = 64 * 1024;
        for chunk in data.chunks(CHUNK) {
            stream.write_all(b"DATA").await?;
            stream
                .write_all(&(chunk.len() as u32).to_le_bytes())
                .await?;
            stream.write_all(chunk).await?;
        }

        let mtime = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as u32;
        stream.write_all(b"DONE").await?;
        stream.write_all(&mtime.to_le_bytes()).await?;
        stream.flush().await?;

        let mut resp = [0u8; 8];
        stream.read_exact(&mut resp).await?;
        if &resp[..4] != b"OKAY" {
            let msg_len = u32::from_le_bytes([resp[4], resp[5], resp[6], resp[7]]) as usize;
            let mut msg = vec![0u8; msg_len.min(4096)];
            if !msg.is_empty() {
                let _ = stream.read_exact(&mut msg).await;
            }
            return Err(AdbError::Rejected(
                String::from_utf8_lossy(&msg).into_owned(),
            ));
        }
        Ok(())
    }

    /// Push a stream of chunks to `remote_path` via the `sync:` protocol
    /// without holding the file in memory. Returns the bytes written.
    pub async fn push_stream<S>(&self, serial: &str, remote_path: &str, mut data: S) -> Result<u64>
    where
        S: futures_util::Stream<Item = std::io::Result<bytes::Bytes>> + Unpin,
    {
        use futures_util::StreamExt;
        let mut stream = self.open_device_service(serial, "sync:").await?;
        let spec = format!("{remote_path},0660");
        stream.write_all(b"SEND").await?;
        stream.write_all(&(spec.len() as u32).to_le_bytes()).await?;
        stream.write_all(spec.as_bytes()).await?;

        const CHUNK: usize = 64 * 1024;
        let mut total = 0u64;
        let mut failed = None;
        'outer: while let Some(item) = data.next().await {
            let bytes = item?;
            for chunk in bytes.chunks(CHUNK) {
                let mut frame = Vec::with_capacity(chunk.len() + 8);
                frame.extend_from_slice(b"DATA");
                frame.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
                frame.extend_from_slice(chunk);
                if let Err(err) = stream.write_all(&frame).await {
                    failed = Some(err);
                    break 'outer;
                }
                total += chunk.len() as u64;
            }
        }
        if failed.is_none() {
            let mtime = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as u32;
            let mut done = b"DONE".to_vec();
            done.extend_from_slice(&mtime.to_le_bytes());
            if let Err(err) = stream.write_all(&done).await {
                failed = Some(err);
            }
        }

        // The device reports a failure (read-only path, no space) in its reply,
        // possibly after it already closed the stream under our writes.
        let mut resp = [0u8; 8];
        match stream.read_exact(&mut resp).await {
            Ok(_) if &resp[..4] == b"OKAY" && failed.is_none() => Ok(total),
            Ok(_) => {
                let msg_len = u32::from_le_bytes([resp[4], resp[5], resp[6], resp[7]]) as usize;
                let mut msg = vec![0u8; msg_len.min(4096)];
                if !msg.is_empty() {
                    let _ = stream.read_exact(&mut msg).await;
                }
                Err(AdbError::Rejected(
                    String::from_utf8_lossy(&msg).into_owned(),
                ))
            }
            Err(err) => Err(failed.unwrap_or(err).into()),
        }
    }
}

async fn write_smart_msg(stream: &mut TcpStream, msg: &str) -> Result<()> {
    let payload = format!("{:04x}{msg}", msg.len());
    stream.write_all(payload.as_bytes()).await?;
    stream.flush().await?;
    Ok(())
}

async fn read_status(stream: &mut TcpStream) -> Result<()> {
    let mut status = [0u8; 4];
    stream.read_exact(&mut status).await?;
    if &status == b"OKAY" {
        return Ok(());
    }
    if &status == b"FAIL" {
        let msg = read_length_prefixed(stream)
            .await
            .unwrap_or_else(|_| "FAIL".to_owned());
        return Err(AdbError::Rejected(msg));
    }
    Err(AdbError::Protocol(format!(
        "unexpected status {:?}",
        String::from_utf8_lossy(&status)
    )))
}

async fn read_length_prefixed(stream: &mut TcpStream) -> Result<String> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf).await?;
    let len_str = std::str::from_utf8(&len_buf)
        .map_err(|_| AdbError::Protocol("invalid hex length".to_owned()))?;
    let len = usize::from_str_radix(len_str, 16)
        .map_err(|_| AdbError::Protocol(format!("invalid hex length {len_str:?}")))?;
    let mut data = vec![0u8; len];
    stream.read_exact(&mut data).await?;
    Ok(String::from_utf8_lossy(&data).into_owned())
}

pub fn parse_devices_l(raw: &str) -> Vec<AdbDevice> {
    let mut devices = Vec::new();
    for line in raw.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 2 {
            continue;
        }
        let serial = parts[0].to_owned();
        let state = parts[1].to_owned();
        let mut usb = None;
        let mut product = None;
        let mut model = None;
        let mut device = None;
        let mut transport_id = None;
        for token in &parts[2..] {
            if let Some((k, v)) = token.split_once(':') {
                match k {
                    "usb" => usb = Some(v.to_owned()),
                    "product" => product = Some(v.to_owned()),
                    "model" => model = Some(v.to_owned()),
                    "device" => device = Some(v.to_owned()),
                    "transport_id" => transport_id = Some(v.to_owned()),
                    _ => {}
                }
            }
        }
        devices.push(AdbDevice {
            serial,
            state,
            usb,
            product,
            model,
            device,
            transport_id,
            server: None,
        });
    }
    devices
}

/// Find the best matching online device, excluding connections to our own proxy ports.
#[cfg(test)]
pub fn select_device<'a>(
    devices: &'a [AdbDevice],
    match_str: &str,
    prefer_usb: bool,
    own_proxy_ports: &[u16],
) -> Option<&'a AdbDevice> {
    let is_it = |d: &AdbDevice| d.matches(match_str);
    select_device_with_pref(devices, is_it, prefer_usb, None, own_proxy_ports)
}

pub fn select_device_with_pref<'a>(
    devices: &'a [AdbDevice],
    is_it: impl Fn(&AdbDevice) -> bool,
    prefer_usb: bool,
    preferred_transport: Option<&str>,
    own_proxy_ports: &[u16],
) -> Option<&'a AdbDevice> {
    let mut first: Option<&AdbDevice> = None;
    let mut usb: Option<&AdbDevice> = None;
    let mut pref: Option<&AdbDevice> = None;
    for dev in devices {
        if !dev.is_online() {
            continue;
        }
        if let Some((_, port_str)) = dev.serial.rsplit_once(':')
            && let Ok(port) = port_str.parse::<u16>()
            && own_proxy_ports.contains(&port)
        {
            continue;
        }
        if !is_it(dev) {
            continue;
        }
        if first.is_none() {
            first = Some(dev);
        }
        if dev.is_usb() && usb.is_none() {
            usb = Some(dev);
        }
        if let Some(want) = preferred_transport
            && dev.transport_kind() == want
            && pref.is_none()
        {
            pref = Some(dev);
        }
    }
    if pref.is_some() {
        pref
    } else if prefer_usb && usb.is_some() {
        usb
    } else {
        first
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceCommandView {
    pub id: String,
    pub label: String,
    pub auto_on_offline_select: bool,
    /// The device's connect command (`role = "connect"` or `auto_on_offline_select`):
    /// the UI swaps it for a Disconnect action while the device is online.
    #[serde(default)]
    pub connect: bool,
}

/// Unified view of a managed or discovered device, exposed over the API.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceView {
    pub id: String,
    pub label: String,
    pub configured: bool,
    pub online: bool,
    pub serial: Option<String>,
    pub state: String,
    pub transport: Option<String>,
    pub transports: Vec<String>,
    pub form_factor: String,
    pub image_url: Option<String>,
    pub model: Option<String>,
    pub product: Option<String>,
    pub device: Option<String>,
    pub proxy_port: Option<u16>,
    pub connect_targets: Vec<String>,
    /// The device's network addresses as far as we know them: what its connect
    /// targets resolve to and what it reported itself (see `addrs`).
    #[serde(default)]
    pub addresses: Vec<String>,
    pub commands: Vec<DeviceCommandView>,
    pub can_unlock: bool,
    /// USB cable attached but adb has no USB transport (see `usbheal`).
    pub usb_stuck: bool,
    /// Cluster peer this device hangs off (`None`: the local adb server).
    #[serde(default)]
    pub server: Option<String>,
    /// Confirmations the user asked for (`devices.<id>.confirm`).
    #[serde(default)]
    pub confirm: ConfirmConfig,
    /// Position among all configured device IDs, sorted (configured devices only):
    /// with the node's relay port base it gives the loopback port of the node's relay.
    #[serde(default)]
    pub relay_index: Option<u16>,
    /// `devices.<id>.relay_port`: the pinned relay port.
    #[serde(default)]
    pub relay_port: Option<u16>,
    /// `devices.<id>.auto_stream`: the web UI's Screen tab starts the stream by itself.
    #[serde(default)]
    pub auto_stream: bool,
    /// Rooted (an `su` binary, or adbd runs as root); `None` until the device was asked.
    #[serde(default)]
    pub rooted: Option<bool>,
}

/// Name of the view ID of an unconfigured device: its serial, prefixed with the peer for remote ones.
fn extra_id(dev: &AdbDevice) -> String {
    match &dev.server {
        Some(peer) => format!("{peer}-{}", dev.serial),
        None => dev.serial.clone(),
    }
}

/// One peer in the cluster status API.
#[derive(Debug, Clone, Serialize)]
pub struct PeerInfo {
    pub name: String,
    #[serde(flatten)]
    pub status: PeerStatus,
}

/// Shared live device tracker backed by `host:track-devices-l` on the local
/// adb server and on every cluster peer's.
pub struct DeviceRegistry {
    adb: AdbClient,
    peers: BTreeMap<String, PeerLink>,
    configured: BTreeMap<String, DeviceConfig>,
    own_proxy_ports: Vec<u16>,
    /// Last device list per server (`None`: local).
    sources: RwLock<BTreeMap<Option<String>, Vec<AdbDevice>>>,
    preferred_transport: RwLock<HashMap<String, String>>,
    events: broadcast::Sender<Vec<DeviceView>>,
    addrs: addrs::AddrCache,
    /// The phones that joined with the helper app.
    joins: std::sync::OnceLock<Arc<crate::join::JoinHub>>,
}

/// View ID of a joined phone that is no configured device.
fn joined_id(id: &str) -> String {
    format!("joined-{id}")
}

impl DeviceRegistry {
    pub fn new(
        adb: AdbClient,
        peers: BTreeMap<String, PeerLink>,
        configured: BTreeMap<String, DeviceConfig>,
        own_proxy_ports: Vec<u16>,
    ) -> Arc<Self> {
        let (events, _) = broadcast::channel(32);
        Arc::new(Self {
            adb,
            peers,
            configured,
            own_proxy_ports,
            sources: RwLock::new(BTreeMap::new()),
            preferred_transport: RwLock::new(HashMap::new()),
            events,
            addrs: addrs::AddrCache::default(),
            joins: std::sync::OnceLock::new(),
        })
    }

    pub fn set_joins(&self, joins: Arc<crate::join::JoinHub>) {
        let _ = self.joins.set(joins);
    }

    /// The joined phone behind `dev`, if it is one.
    fn joined(&self, dev: &AdbDevice) -> Option<crate::join::Tag> {
        if dev.server.is_some() {
            return None;
        }
        self.joins.get()?.tag(&dev.serial)
    }

    /// Whether `dev` is the configured device `id`. A joined phone names its own
    /// model, so for one only the device it was joined as counts.
    fn is_device(&self, dev: &AdbDevice, id: &str, cfg: &DeviceConfig) -> bool {
        match self.joined(dev) {
            Some(tag) => tag.device.as_deref() == Some(id),
            None => dev.matches(&cfg.match_str),
        }
    }

    /// The local adb server. For anything acting on a device use [`Self::adb_for`].
    pub fn adb(&self) -> &AdbClient {
        &self.adb
    }

    /// The adb server `dev` hangs off: the local one or a cluster peer's.
    pub fn adb_for(&self, dev: &AdbDevice) -> &AdbClient {
        self.adb_server(dev.server.as_deref()).unwrap_or(&self.adb)
    }

    /// The adb server named `server` (`None`: local); `None` when no such peer exists.
    pub fn adb_server(&self, server: Option<&str>) -> Option<&AdbClient> {
        match server {
            None => Some(&self.adb),
            Some(name) => self.peers.get(name).map(|p| &p.client),
        }
    }

    /// Status of every configured peer.
    pub fn cluster(&self) -> Vec<PeerInfo> {
        self.peers
            .iter()
            .map(|(name, link)| PeerInfo {
                name: name.clone(),
                status: link.status(),
            })
            .collect()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Vec<DeviceView>> {
        self.events.subscribe()
    }

    async fn live(&self) -> Vec<AdbDevice> {
        self.sources
            .read()
            .await
            .values()
            .flatten()
            .cloned()
            .collect()
    }

    pub async fn snapshot(&self) -> Vec<DeviceView> {
        let live = self.live().await;
        let prefs = self.preferred_transport.read().await;
        self.build_views(&live, &prefs)
    }

    pub async fn set_preferred_transport(&self, id: &str, transport: String) -> Vec<DeviceView> {
        self.preferred_transport
            .write()
            .await
            .insert(id.to_owned(), transport);
        let views = self.snapshot().await;
        let _ = self.events.send(views.clone());
        views
    }

    /// Position of a configured device among all configured IDs (sorted).
    fn relay_index(&self, id: &str) -> Option<u16> {
        u16::try_from(self.configured.keys().position(|k| k == id)?).ok()
    }

    /// Whether `dev` is a connection of ours rather than a device: a tcp serial on one
    /// of our proxy ports, on any server (a node must not show up through the proxy
    /// ports of the hub), or on a loopback port a node relays hub devices on.
    fn is_proxied(&self, dev: &AdbDevice) -> bool {
        let Some((host, port)) = dev.serial.rsplit_once(':') else {
            return false;
        };
        let Ok(port) = port.parse::<u16>() else {
            return false;
        };
        if self.own_proxy_ports.contains(&port) {
            return true;
        }
        host == "127.0.0.1"
            && dev
                .server
                .as_ref()
                .and_then(|s| self.peers.get(s))
                .is_some_and(|p| p.is_proxy_port(port))
    }

    /// The connections of the configured device `id`: on the server it is pinned to,
    /// or on every server (local first) when unpinned. Local connections to our own
    /// proxy ports are never candidates. A connect target that does not match is
    /// listed too, but never selected.
    fn candidates(&self, live: &[AdbDevice], id: &str, cfg: &DeviceConfig) -> Vec<AdbDevice> {
        live.iter()
            .filter(|d| {
                // A phone joined as this device counts even when it is pinned elsewhere.
                self.joined(d).is_some()
                    || cfg
                        .server
                        .as_deref()
                        .is_none_or(|s| d.server.as_deref() == Some(s))
            })
            .filter(|d| !self.is_proxied(d))
            .filter(|d| {
                self.is_device(d, id, cfg)
                    || (self.joined(d).is_none() && cfg.connect.iter().any(|t| t == &d.serial))
            })
            .cloned()
            .collect()
    }

    /// Candidate devices for a configured device (see [`Self::candidates`]).
    pub async fn candidates_for(&self, id: &str, cfg: &DeviceConfig) -> Vec<AdbDevice> {
        let live = self.live().await;
        self.candidates(&live, id, cfg)
    }

    /// Split an unconfigured device ID into its server and the serial part.
    fn split_id<'a>(&'a self, id: &'a str) -> (Option<&'a str>, &'a str) {
        for name in self.peers.keys() {
            if let Some(rest) = id
                .strip_prefix(name.as_str())
                .and_then(|r| r.strip_prefix('-'))
            {
                return (Some(name.as_str()), rest);
            }
        }
        (None, id)
    }

    /// Resolve a device ID (configured name or raw ADB serial/match) to an online `AdbDevice`.
    pub async fn resolve(&self, id: &str) -> Result<AdbDevice> {
        let live = self.live().await;
        let prefs = self.preferred_transport.read().await;
        let pref = prefs.get(id).map(String::as_str);
        if let Some(cfg) = self.configured.get(id) {
            let devs = self.candidates(&live, id, cfg);
            let is_it = |d: &AdbDevice| self.is_device(d, id, cfg);
            if let Some(dev) = select_device_with_pref(&devs, is_it, cfg.prefer_usb, pref, &[]) {
                return Ok(dev.clone());
            }
            return Err(AdbError::DeviceNotFound(id.to_owned()));
        }
        if let Some(dev) = live.iter().find(|d| {
            d.is_online()
                && self
                    .joined(d)
                    .is_some_and(|t| d.serial == id || joined_id(&t.id) == id)
        }) {
            return Ok(dev.clone());
        }
        let (server, needle) = self.split_id(id);
        let devs: Vec<AdbDevice> = live
            .iter()
            .filter(|d| {
                d.server.as_deref() == server && !self.is_proxied(d) && self.joined(d).is_none()
            })
            .cloned()
            .collect();
        let is_it = |d: &AdbDevice| d.matches(needle);
        if let Some(dev) = select_device_with_pref(&devs, is_it, true, pref, &[]) {
            return Ok(dev.clone());
        }
        Err(AdbError::DeviceNotFound(id.to_owned()))
    }

    /// Every online adb serial belonging to a device ID, with its transport kind
    /// (USB, Wi-Fi, tunnel). Unconfigured devices have just the resolved one.
    pub async fn transports_for(&self, id: &str) -> Vec<(String, &'static str)> {
        let live = self.live().await;
        let Some(cfg) = self.configured.get(id) else {
            let (server, needle) = self.split_id(id);
            return live
                .iter()
                .filter(|d| {
                    d.is_online()
                        && (self.joined(d).is_some_and(|t| joined_id(&t.id) == id)
                            || (d.server.as_deref() == server && d.serial == needle))
                })
                .map(|d| (d.serial.clone(), d.transport_kind()))
                .collect();
        };
        self.candidates(&live, id, cfg)
            .iter()
            .filter(|dev| dev.is_online())
            .map(|d| (d.serial.clone(), d.transport_kind()))
            .collect()
    }

    /// Replace the device list of one server and broadcast the new views.
    async fn store(&self, server: Option<&str>, mut devices: Vec<AdbDevice>) -> Vec<DeviceView> {
        for dev in &mut devices {
            dev.server = server.map(str::to_owned);
        }
        self.sources
            .write()
            .await
            .insert(server.map(str::to_owned), devices);
        let views = self.snapshot().await;
        let _ = self.events.send(views.clone());
        views
    }

    /// A peer went away: keep its last devices, but offline.
    async fn mark_offline(&self, server: &str) {
        let mut devices = self
            .sources
            .read()
            .await
            .get(&Some(server.to_owned()))
            .cloned()
            .unwrap_or_default();
        if devices.iter().all(|d| d.state == "offline") {
            return;
        }
        for dev in &mut devices {
            dev.state = "offline".to_owned();
        }
        self.store(Some(server), devices).await;
    }

    /// Re-list the local server now and every peer that is up (peers best effort).
    pub async fn refresh_once(&self) -> Result<Vec<DeviceView>> {
        let devices = self.adb.list_devices().await?;
        let mut views = self.store(None, devices).await;
        for (name, link) in &self.peers {
            if !link.status().up {
                continue;
            }
            if let Ok(devices) = link.client.list_devices().await {
                views = self.store(Some(name), devices).await;
            }
        }
        Ok(views)
    }

    /// Spawn the `host:track-devices-l` background loops (local and per peer).
    pub fn spawn_tracker(self: &Arc<Self>) {
        self.spawn_address_refresher();
        self.spawn_source(None, self.adb.clone(), None);
        for (name, link) in &self.peers {
            self.spawn_source(
                Some(name.clone()),
                link.client.clone(),
                Some(link.subscribe()),
            );
        }
    }

    fn spawn_source(
        self: &Arc<Self>,
        server: Option<String>,
        client: AdbClient,
        mut status: Option<tokio::sync::watch::Receiver<PeerStatus>>,
    ) {
        let reg = Arc::clone(self);
        tokio::spawn(async move {
            let mut backoff = Duration::from_secs(2);
            loop {
                // A node that is not connected has nothing to track yet.
                if let Some(rx) = status.as_mut() {
                    let _ = rx.wait_for(|s| s.up).await;
                    backoff = Duration::from_secs(2);
                }
                let started = std::time::Instant::now();
                let track = reg.track_loop(server.as_deref(), &client);
                let down = async {
                    match status.as_mut() {
                        Some(rx) => loop {
                            if rx.changed().await.is_err() {
                                std::future::pending::<()>().await;
                            }
                            if !rx.borrow().up {
                                break;
                            }
                        },
                        None => std::future::pending::<()>().await,
                    }
                };
                let outcome = tokio::select! {
                    res = track => Some(res),
                    () = down => None,
                };
                if let Some(peer) = &server {
                    reg.mark_offline(peer).await;
                }
                if started.elapsed() > Duration::from_secs(60) {
                    backoff = Duration::from_secs(2);
                }
                let who = server.as_deref().unwrap_or("local");
                match outcome {
                    Some(Ok(())) => debug!(%who, "adb track-devices stream ended; reconnecting"),
                    Some(Err(err)) if server.is_none() => {
                        warn!("adb track-devices error: {err}; retrying in {backoff:?}");
                    }
                    Some(Err(err)) => {
                        debug!(%who, "adb track-devices error: {err}; retrying in {backoff:?}");
                    }
                    None => debug!(%who, "peer went down; tracking paused"),
                }
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        });
    }

    async fn track_loop(&self, server: Option<&str>, client: &AdbClient) -> Result<()> {
        let mut stream = client.server_request("host:track-devices-l").await?;
        loop {
            let payload = read_length_prefixed(&mut stream).await?;
            self.store(server, parse_devices_l(&payload)).await;
        }
    }

    fn build_views(&self, live: &[AdbDevice], prefs: &HashMap<String, String>) -> Vec<DeviceView> {
        let mut views = Vec::new();
        let mut claimed_serials: Vec<(Option<String>, String)> = Vec::new();

        for (name, cfg) in &self.configured {
            let devs = self.candidates(live, name, cfg);
            // Claim every live transport belonging to this configured device (USB, Wi-Fi, tunnel)
            let mut transports = Vec::new();
            for dev in &devs {
                claimed_serials.push((dev.server.clone(), dev.serial.clone()));
                if dev.is_online() {
                    let kind = dev.transport_kind().to_owned();
                    if !transports.contains(&kind) {
                        transports.push(kind);
                    }
                }
            }

            let commands: Vec<DeviceCommandView> = cfg
                .commands
                .iter()
                .map(|(cid, c)| DeviceCommandView {
                    id: cid.clone(),
                    label: if c.label.is_empty() {
                        cid.clone()
                    } else {
                        c.label.clone()
                    },
                    auto_on_offline_select: c.auto_on_offline_select,
                    connect: c.is_connect(),
                })
                .collect();

            let pref = prefs.get(name).map(String::as_str);
            let is_it = |d: &AdbDevice| self.is_device(d, name, cfg);
            let matched = select_device_with_pref(&devs, is_it, cfg.prefer_usb, pref, &[]);
            if let Some(dev) = matched {
                let form_factor = detect_form_factor(
                    name,
                    dev.model.as_deref(),
                    dev.product.as_deref(),
                    dev.device.as_deref(),
                );
                views.push(DeviceView {
                    id: name.clone(),
                    label: cfg
                        .label
                        .clone()
                        .or_else(|| dev.model.clone())
                        .unwrap_or_else(|| name.clone()),
                    configured: true,
                    online: true,
                    serial: Some(dev.serial.clone()),
                    state: dev.state.clone(),
                    transport: Some(dev.transport_kind().to_owned()),
                    transports,
                    form_factor: form_factor.clone(),
                    image_url: cfg.image_url.clone(),
                    model: dev.model.clone(),
                    product: dev.product.clone(),
                    device: dev.device.clone(),
                    proxy_port: cfg.proxy.as_ref().filter(|p| p.enable).map(|p| p.port),
                    connect_targets: cfg.connect.clone(),
                    addresses: self.addrs.for_device(name, &cfg.connect),
                    commands,
                    can_unlock: cfg.rbw_pin.is_some() || cfg.pin_command.is_some(),
                    usb_stuck: crate::usbheal::is_usb_stuck(name),
                    server: dev.server.clone(),
                    confirm: cfg.confirm.resolve(&form_factor),
                    relay_index: self.relay_index(name),
                    relay_port: cfg.relay_port,
                    auto_stream: cfg.auto_stream,
                    rooted: self.addrs.rooted(name),
                });
            } else {
                let form_factor = detect_form_factor(name, Some(&cfg.match_str), None, None);
                views.push(DeviceView {
                    id: name.clone(),
                    label: cfg.label.clone().unwrap_or_else(|| name.clone()),
                    configured: true,
                    online: false,
                    serial: None,
                    state: "offline".to_owned(),
                    transport: None,
                    transports: Vec::new(),
                    form_factor: form_factor.clone(),
                    image_url: cfg.image_url.clone(),
                    model: None,
                    product: None,
                    device: None,
                    proxy_port: cfg.proxy.as_ref().filter(|p| p.enable).map(|p| p.port),
                    connect_targets: cfg.connect.clone(),
                    addresses: self.addrs.for_device(name, &cfg.connect),
                    commands,
                    can_unlock: cfg.rbw_pin.is_some() || cfg.pin_command.is_some(),
                    usb_stuck: crate::usbheal::is_usb_stuck(name),
                    server: cfg.server.clone(),
                    confirm: cfg.confirm.resolve(&form_factor),
                    relay_index: self.relay_index(name),
                    relay_port: cfg.relay_port,
                    auto_stream: cfg.auto_stream,
                    rooted: self.addrs.rooted(name),
                });
            }
        }

        // Deduplicate extra unconfigured ADB devices (USB preferred over TCP for the same model/device)
        let mut seen_extra_models: Vec<(Option<String>, String, String)> = Vec::new();
        let mut extras: Vec<&AdbDevice> = live
            .iter()
            .filter(|dev| {
                if claimed_serials.contains(&(dev.server.clone(), dev.serial.clone())) {
                    return false;
                }
                !self.is_proxied(dev)
            })
            .collect();
        // Sort USB transports first so USB wins deduplication
        extras.sort_by_key(|d| !d.is_usb());

        for dev in extras {
            let joined = self.joined(dev);
            // A joined phone is its own device, whatever model it names.
            if joined.is_none()
                && let (Some(m), Some(d)) = (&dev.model, &dev.device)
            {
                let key = (dev.server.clone(), m.clone(), d.clone());
                if seen_extra_models.contains(&key) {
                    continue;
                }
                seen_extra_models.push(key);
            }
            let kind = dev.transport_kind().to_owned();
            let form_factor = detect_form_factor(
                &dev.serial,
                dev.model.as_deref(),
                dev.product.as_deref(),
                dev.device.as_deref(),
            );
            let id = joined
                .as_ref()
                .map_or_else(|| extra_id(dev), |t| joined_id(&t.id));
            views.push(DeviceView {
                rooted: self.addrs.rooted(&id),
                id,
                label: joined
                    .as_ref()
                    .map(|t| t.name.clone())
                    .or_else(|| dev.model.clone())
                    .unwrap_or_else(|| dev.serial.clone()),
                configured: false,
                online: dev.is_online(),
                serial: Some(dev.serial.clone()),
                state: dev.state.clone(),
                transport: Some(kind.clone()),
                transports: if dev.is_online() {
                    vec![kind]
                } else {
                    Vec::new()
                },
                form_factor: form_factor.clone(),
                image_url: None,
                model: dev.model.clone(),
                product: dev.product.clone(),
                device: dev.device.clone(),
                proxy_port: None,
                connect_targets: Vec::new(),
                addresses: self.addrs.for_device(&extra_id(dev), &[]),
                commands: Vec::new(),
                can_unlock: false,
                usb_stuck: false,
                server: dev.server.clone(),
                confirm: crate::config::ConfirmSetting::default().resolve(&form_factor),
                relay_index: None,
                relay_port: None,
                auto_stream: false,
            });
        }

        views
    }
}

/// Words that mark a television box or stick in a model, product or device name.
const TV_WORDS: &[&str] = &[
    "tv",
    "atv",
    "androidtv",
    "googletv",
    "streamer",
    "chromecast",
    "shield",
    "kirkwood",
    "bravia",
    "mibox",
    "firetv",
    "sabrina",
    "boreal",
];

/// `phone`, `tablet` or `tv`, guessed from the names (`adb devices -l` gives no
/// `ro.build.characteristics`, and reading properties off every device is not
/// worth a shell round trip).
pub fn detect_form_factor(
    name: &str,
    model: Option<&str>,
    product: Option<&str>,
    device: Option<&str>,
) -> String {
    let hay = format!(
        "{} {} {} {}",
        name,
        model.unwrap_or(""),
        product.unwrap_or(""),
        device.unwrap_or("")
    )
    .to_lowercase();
    let is_tv = hay
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| TV_WORDS.contains(&w) || (w.ends_with("tv") && (3..=9).contains(&w.len())));
    if is_tv {
        "tv".to_owned()
    } else if hay.contains("pad")
        || hay.contains("tab")
        || hay.contains("clover")
        || hay.contains("mp4")
    {
        "tablet".to_owned()
    } else {
        "phone".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_factors_phone_tablet_tv() {
        let ff = |n: &str, m: &str, p: &str| detect_form_factor(n, Some(m), Some(p), None);
        assert_eq!(ff("x", "Google TV Streamer", "kirkwood"), "tv");
        assert_eq!(ff("x", "Chromecast", "sabrina"), "tv");
        assert_eq!(ff("x", "SHIELD Android TV", "mdarcy"), "tv");
        assert_eq!(ff("x", "MI_PAD_4", "clover"), "tablet");
        assert_eq!(ff("x", "Pixel 4a", "sunfish"), "phone");
        assert_eq!(ff("livingroom-tv", "", ""), "tv");
        // "tv" inside a longer word is no TV.
        assert_eq!(ff("x", "Motorola Moto", "activity"), "phone");
    }

    #[test]
    fn parses_devices_l_and_prefers_usb() {
        let raw = "\
192.168.1.50:5555      device product:clover model:MI_PAD_4 device:clover transport_id:2
ABC12345               device usb:1-2 product:clover model:MI_PAD_4 device:clover transport_id:1
127.0.0.1:15556        device product:clover model:MI_PAD_4 device:clover transport_id:3
";
        let devs = parse_devices_l(raw);
        assert_eq!(devs.len(), 3);
        let picked = select_device(&devs, "clover", true, &[15556]).unwrap();
        assert_eq!(picked.serial, "ABC12345");
        assert_eq!(picked.transport_kind(), "usb");
    }

    fn dev(serial: &str, model: &str, usb: bool) -> AdbDevice {
        AdbDevice {
            serial: serial.to_owned(),
            state: "device".to_owned(),
            usb: usb.then(|| "1-2".to_owned()),
            product: None,
            model: Some(model.to_owned()),
            device: Some(model.to_lowercase()),
            transport_id: None,
            server: None,
        }
    }

    #[tokio::test]
    async fn a_joined_phone_is_only_the_device_it_was_joined_as() {
        let dir = std::env::temp_dir().join(format!("adbhub-joined-reg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let joins = crate::join::JoinHub::load(&dir).await.unwrap();
        let mut serials = Vec::new();
        for device in [None, Some("px5".to_owned())] {
            let code = joins.create_code(device).unwrap().code;
            let id = joins.redeem(&code, "Guest", "Pixel 5").await.unwrap().id;
            serials.push((id.clone(), joins.serial(&id).unwrap()));
        }
        let cfg = DeviceConfig {
            match_str: "Pixel_5".into(),
            rbw_pin: None,
            pin_command: Some("true".into()),
            ..DeviceConfig::default()
        };
        let reg = DeviceRegistry::new(
            AdbClient::new("127.0.0.1:1"),
            BTreeMap::new(),
            BTreeMap::from([("px5".to_owned(), cfg)]),
            Vec::new(),
        );
        reg.set_joins(joins.clone());
        let (guest, guest_serial) = &serials[0];
        let (_, own_serial) = &serials[1];

        // The guest names the same model, and is the only one online.
        let views = reg
            .store(None, vec![dev(guest_serial, "Pixel_5", false)])
            .await;
        let px5 = views.iter().find(|v| v.id == "px5").unwrap();
        assert!(!px5.online && px5.can_unlock);
        assert!(reg.resolve("px5").await.is_err());
        let view = views.iter().find(|v| v.id != "px5").unwrap();
        assert_eq!(view.id, format!("joined-{guest}"));
        assert_eq!((view.label.as_str(), view.can_unlock), ("Guest", false));
        assert_eq!(&reg.resolve(&view.id).await.unwrap().serial, guest_serial);
        assert!(reg.resolve("Pixel").await.is_err());

        // The phone joined as px5 is px5, whatever model it names; both are listed.
        let both = vec![
            dev(guest_serial, "Pixel_5", false),
            dev(own_serial, "Other", false),
        ];
        let views = reg.store(None, both).await;
        assert_eq!(views.len(), 2);
        assert_eq!(&reg.resolve("px5").await.unwrap().serial, own_serial);

        // Removed, but adb still lists it: nobody's device.
        joins.remove(guest).unwrap();
        let views = reg
            .store(None, vec![dev(guest_serial, "Pixel_5", false)])
            .await;
        assert!(!views.iter().find(|v| v.id == "px5").unwrap().online);
        assert!(reg.resolve("px5").await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn registry_aggregates_local_and_remote_devices() {
        let mut configured = BTreeMap::new();
        configured.insert(
            "laptop-phone".to_owned(),
            DeviceConfig {
                match_str: "PIXEL".to_owned(),
                server: Some("gk4".to_owned()),
                ..DeviceConfig::default()
            },
        );
        let reg = DeviceRegistry::new(
            AdbClient::new("127.0.0.1:1"),
            BTreeMap::new(),
            configured,
            Vec::new(),
        );
        reg.store(None, vec![dev("LOCAL1", "MI_PAD", true)]).await;
        // Peers are only known when configured: store directly into the source map.
        reg.sources.write().await.insert(
            Some("gk4".to_owned()),
            vec![
                AdbDevice {
                    server: Some("gk4".to_owned()),
                    ..dev("R1", "PIXEL", true)
                },
                AdbDevice {
                    server: Some("gk4".to_owned()),
                    ..dev("R2", "OTHER", true)
                },
            ],
        );
        let views = reg.snapshot().await;
        let by_id = |id: &str| views.iter().find(|v| v.id == id).unwrap();
        assert_eq!(by_id("LOCAL1").server, None);
        let bound = by_id("laptop-phone");
        assert!(bound.online && bound.configured);
        assert_eq!(bound.server.as_deref(), Some("gk4"));
        assert_eq!(bound.serial.as_deref(), Some("R1"));
        // The unconfigured remote device is prefixed; the claimed one is not listed twice.
        assert!(views.iter().all(|v| v.id != "gk4-R1" && v.id != "R1"));
        assert_eq!(by_id("gk4-R2").server.as_deref(), Some("gk4"));
        assert_eq!(views.len(), 3);
    }

    #[tokio::test]
    async fn tvs_confirm_by_default_configured_or_not() {
        let mut configured = BTreeMap::new();
        configured.insert(
            "stream".to_owned(),
            DeviceConfig {
                match_str: "STREAMER".to_owned(),
                ..DeviceConfig::default()
            },
        );
        configured.insert(
            "quiet".to_owned(),
            DeviceConfig {
                match_str: "CHROMECAST".to_owned(),
                confirm: crate::config::ConfirmSetting {
                    connect: Some(false),
                    unlock: None,
                },
                ..DeviceConfig::default()
            },
        );
        let reg = DeviceRegistry::new(
            AdbClient::new("127.0.0.1:1"),
            BTreeMap::new(),
            configured,
            Vec::new(),
        );
        reg.store(
            None,
            vec![
                dev("S1", "STREAMER", false),
                dev("C1", "CHROMECAST", false),
                dev("U1", "SHIELD", false),
                dev("P1", "PIXEL", false),
            ],
        )
        .await;
        let views = reg.snapshot().await;
        let by_id = |id: &str| views.iter().find(|v| v.id == id).unwrap();
        for id in ["stream", "quiet", "U1"] {
            assert_eq!(by_id(id).form_factor, "tv", "{id}");
        }
        assert!(by_id("stream").confirm.connect && by_id("stream").confirm.unlock);
        // The explicit setting wins; the unset one still follows the form factor.
        assert!(!by_id("quiet").confirm.connect && by_id("quiet").confirm.unlock);
        // An ad-hoc TV confirms too, a phone does not.
        assert!(by_id("U1").confirm.connect);
        assert!(!by_id("P1").confirm.connect);
    }

    #[tokio::test]
    async fn a_local_device_is_not_claimed_by_a_peer_bound_config() {
        let mut configured = BTreeMap::new();
        configured.insert(
            "p".to_owned(),
            DeviceConfig {
                match_str: "PIXEL".to_owned(),
                server: Some("gk4".to_owned()),
                ..DeviceConfig::default()
            },
        );
        let reg = DeviceRegistry::new(
            AdbClient::new("127.0.0.1:1"),
            BTreeMap::new(),
            configured,
            Vec::new(),
        );
        reg.store(None, vec![dev("L", "PIXEL", true)]).await;
        let views = reg.snapshot().await;
        let p = views.iter().find(|v| v.id == "p").unwrap();
        assert!(!p.online);
        assert!(views.iter().any(|v| v.id == "L" && v.online));
        assert!(reg.resolve("p").await.is_err());
        assert_eq!(reg.resolve("L").await.unwrap().serial, "L");
    }

    #[tokio::test]
    async fn offline_peer_devices_show_offline() {
        let reg = DeviceRegistry::new(
            AdbClient::new("127.0.0.1:1"),
            BTreeMap::new(),
            BTreeMap::new(),
            Vec::new(),
        );
        reg.sources.write().await.insert(
            Some("gk4".to_owned()),
            vec![AdbDevice {
                server: Some("gk4".to_owned()),
                ..dev("R1", "PIXEL", true)
            }],
        );
        reg.mark_offline("gk4").await;
        let views = reg.snapshot().await;
        assert_eq!(views.len(), 1);
        assert!(!views[0].online);
        assert_eq!(views[0].state, "offline");
    }

    #[tokio::test]
    async fn unpinned_config_matches_devices_of_any_server() {
        let mut configured = BTreeMap::new();
        configured.insert(
            "zf10".to_owned(),
            DeviceConfig {
                match_str: "ASUS".to_owned(),
                ..DeviceConfig::default()
            },
        );
        let reg = DeviceRegistry::new(
            AdbClient::new("127.0.0.1:1"),
            BTreeMap::new(),
            configured,
            Vec::new(),
        );
        // Not attached anywhere: offline.
        assert!(!reg.snapshot().await[0].online);
        // USB on a node: the configured device shows up there.
        reg.sources.write().await.insert(
            Some("gk4".to_owned()),
            vec![AdbDevice {
                server: Some("gk4".to_owned()),
                ..dev("Z1", "ASUS_AI2302", true)
            }],
        );
        let views = reg.snapshot().await;
        assert_eq!(views.len(), 1);
        assert!(views[0].online);
        assert_eq!(views[0].id, "zf10");
        assert_eq!(views[0].server.as_deref(), Some("gk4"));
        assert_eq!(
            reg.resolve("zf10").await.unwrap().server.as_deref(),
            Some("gk4")
        );
        // The same model on USB locally wins over the node (local first).
        reg.store(None, vec![dev("Z1", "ASUS_AI2302", true)]).await;
        let views = reg.snapshot().await;
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].server, None);
        // A node USB device beats a local Wi-Fi one (usb before tcp).
        reg.store(None, vec![dev("10.0.0.5:5555", "ASUS_AI2302", false)])
            .await;
        let views = reg.snapshot().await;
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].server.as_deref(), Some("gk4"));
    }

    #[tokio::test]
    async fn node_connections_to_hub_proxy_ports_are_not_devices() {
        let reg = DeviceRegistry::new(
            AdbClient::new("127.0.0.1:1"),
            BTreeMap::new(),
            BTreeMap::new(),
            vec![15555],
        );
        reg.sources.write().await.insert(
            Some("gk4".to_owned()),
            vec![
                AdbDevice {
                    server: Some("gk4".to_owned()),
                    ..dev("hub.example:15555", "ASUS_AI2302", false)
                },
                AdbDevice {
                    server: Some("gk4".to_owned()),
                    ..dev("10.0.0.7:5555", "PIXEL", false)
                },
            ],
        );
        let views = reg.snapshot().await;
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].id, "gk4-10.0.0.7:5555");
        assert!(reg.resolve("gk4-hub.example:15555").await.is_err());
    }

    #[tokio::test]
    async fn views_carry_a_stable_relay_slot() {
        let mut configured = BTreeMap::new();
        for id in ["zf10", "mp4", "px5", "p11"] {
            configured.insert(id.to_owned(), DeviceConfig::default());
        }
        configured.get_mut("px5").unwrap().relay_port = Some(60000);
        let reg = DeviceRegistry::new(
            AdbClient::new("127.0.0.1:1"),
            BTreeMap::new(),
            configured,
            Vec::new(),
        );
        let views = reg.snapshot().await;
        let slot = |id: &str| {
            let v = views.iter().find(|v| v.id == id).unwrap();
            (v.relay_index, v.relay_port)
        };
        assert_eq!(slot("mp4"), (Some(0), None));
        assert_eq!(slot("p11"), (Some(1), None));
        assert_eq!(slot("px5"), (Some(2), Some(60000)));
        assert_eq!(slot("zf10"), (Some(3), None));
    }
}
