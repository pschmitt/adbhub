use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{RwLock, broadcast};
use tracing::{debug, warn};

use crate::config::DeviceConfig;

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
        });
    }
    devices
}

/// Find the best matching online device, excluding connections to our own proxy ports.
pub fn select_device<'a>(
    devices: &'a [AdbDevice],
    match_str: &str,
    prefer_usb: bool,
    own_proxy_ports: &[u16],
) -> Option<&'a AdbDevice> {
    select_device_with_pref(devices, match_str, prefer_usb, None, own_proxy_ports)
}

pub fn select_device_with_pref<'a>(
    devices: &'a [AdbDevice],
    match_str: &str,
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
        if !dev.matches(match_str) {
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
    pub commands: Vec<DeviceCommandView>,
    pub can_unlock: bool,
    /// USB cable attached but adb has no USB transport (see `usbheal`).
    pub usb_stuck: bool,
}

/// Shared live device tracker backed by `host:track-devices-l`.
pub struct DeviceRegistry {
    adb: AdbClient,
    configured: BTreeMap<String, DeviceConfig>,
    own_proxy_ports: Vec<u16>,
    live: RwLock<Vec<AdbDevice>>,
    preferred_transport: RwLock<HashMap<String, String>>,
    events: broadcast::Sender<Vec<DeviceView>>,
}

impl DeviceRegistry {
    pub fn new(
        adb: AdbClient,
        configured: BTreeMap<String, DeviceConfig>,
        own_proxy_ports: Vec<u16>,
    ) -> Arc<Self> {
        let (events, _) = broadcast::channel(32);
        Arc::new(Self {
            adb,
            configured,
            own_proxy_ports,
            live: RwLock::new(Vec::new()),
            preferred_transport: RwLock::new(HashMap::new()),
            events,
        })
    }

    pub fn adb(&self) -> &AdbClient {
        &self.adb
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Vec<DeviceView>> {
        self.events.subscribe()
    }

    pub async fn snapshot(&self) -> Vec<DeviceView> {
        let live = self.live.read().await;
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

    /// Resolve a device ID (configured name or raw ADB serial/match) to an online `AdbDevice`.
    pub async fn resolve(&self, id: &str) -> Result<AdbDevice> {
        let live = self.live.read().await;
        let prefs = self.preferred_transport.read().await;
        let pref = prefs.get(id).map(String::as_str);
        if let Some(cfg) = self.configured.get(id) {
            if let Some(dev) = select_device_with_pref(
                &live,
                &cfg.match_str,
                cfg.prefer_usb,
                pref,
                &self.own_proxy_ports,
            ) {
                return Ok(dev.clone());
            }
            return Err(AdbError::DeviceNotFound(id.to_owned()));
        }
        if let Some(dev) = select_device_with_pref(&live, id, true, pref, &self.own_proxy_ports) {
            return Ok(dev.clone());
        }
        Err(AdbError::DeviceNotFound(id.to_owned()))
    }

    /// Every online adb serial belonging to a device ID, with its transport kind
    /// (USB, Wi-Fi, tunnel). Unconfigured devices have just the resolved one.
    pub async fn transports_for(&self, id: &str) -> Vec<(String, &'static str)> {
        let live = self.live.read().await;
        let Some(cfg) = self.configured.get(id) else {
            return live
                .iter()
                .filter(|d| d.is_online() && d.serial == id)
                .map(|d| (d.serial.clone(), d.transport_kind()))
                .collect();
        };
        live.iter()
            .filter(|dev| {
                if let Some((_, port_str)) = dev.serial.rsplit_once(':')
                    && let Ok(port) = port_str.parse::<u16>()
                    && self.own_proxy_ports.contains(&port)
                {
                    return false;
                }
                dev.is_online()
                    && (dev.matches(&cfg.match_str) || cfg.connect.iter().any(|t| t == &dev.serial))
            })
            .map(|d| (d.serial.clone(), d.transport_kind()))
            .collect()
    }

    pub async fn refresh_once(&self) -> Result<Vec<DeviceView>> {
        let devices = self.adb.list_devices().await?;
        *self.live.write().await = devices.clone();
        let prefs = self.preferred_transport.read().await;
        let views = self.build_views(&devices, &prefs);
        let _ = self.events.send(views.clone());
        Ok(views)
    }

    /// Spawn the `host:track-devices-l` background loop.
    pub fn spawn_tracker(self: &Arc<Self>) {
        let reg = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                match reg.track_loop().await {
                    Ok(()) => debug!("adb track-devices stream ended; reconnecting"),
                    Err(err) => warn!("adb track-devices error: {err}; retrying in 2s"),
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });
    }

    async fn track_loop(&self) -> Result<()> {
        let mut stream = self.adb.server_request("host:track-devices-l").await?;
        loop {
            let payload = read_length_prefixed(&mut stream).await?;
            let devices = parse_devices_l(&payload);
            *self.live.write().await = devices.clone();
            let prefs = self.preferred_transport.read().await;
            let views = self.build_views(&devices, &prefs);
            let _ = self.events.send(views);
        }
    }

    fn build_views(&self, live: &[AdbDevice], prefs: &HashMap<String, String>) -> Vec<DeviceView> {
        let mut views = Vec::new();
        let mut claimed_serials = Vec::new();

        for (name, cfg) in &self.configured {
            // Claim every live transport belonging to this configured device (USB, Wi-Fi, tunnel)
            let mut transports = Vec::new();
            for dev in live {
                if let Some((_, port_str)) = dev.serial.rsplit_once(':')
                    && let Ok(port) = port_str.parse::<u16>()
                    && self.own_proxy_ports.contains(&port)
                {
                    continue;
                }
                let matches_target = cfg.connect.iter().any(|t| t == &dev.serial);
                if dev.matches(&cfg.match_str) || matches_target {
                    claimed_serials.push(dev.serial.clone());
                    if dev.is_online() {
                        let kind = dev.transport_kind().to_owned();
                        if !transports.contains(&kind) {
                            transports.push(kind);
                        }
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
                })
                .collect();

            let pref = prefs.get(name).map(String::as_str);
            let matched = select_device_with_pref(
                live,
                &cfg.match_str,
                cfg.prefer_usb,
                pref,
                &self.own_proxy_ports,
            );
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
                    form_factor,
                    image_url: cfg.image_url.clone(),
                    model: dev.model.clone(),
                    product: dev.product.clone(),
                    device: dev.device.clone(),
                    proxy_port: cfg.proxy.as_ref().filter(|p| p.enable).map(|p| p.port),
                    connect_targets: cfg.connect.clone(),
                    commands,
                    can_unlock: cfg.rbw_pin.is_some() || cfg.pin_command.is_some(),
                    usb_stuck: crate::usbheal::is_usb_stuck(name),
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
                    form_factor,
                    image_url: cfg.image_url.clone(),
                    model: None,
                    product: None,
                    device: None,
                    proxy_port: cfg.proxy.as_ref().filter(|p| p.enable).map(|p| p.port),
                    connect_targets: cfg.connect.clone(),
                    commands,
                    can_unlock: cfg.rbw_pin.is_some() || cfg.pin_command.is_some(),
                    usb_stuck: crate::usbheal::is_usb_stuck(name),
                });
            }
        }

        // Deduplicate extra unconfigured ADB devices (USB preferred over TCP for the same model/device)
        let mut seen_extra_models: Vec<(String, String)> = Vec::new();
        let mut extras: Vec<&AdbDevice> = live
            .iter()
            .filter(|dev| {
                if claimed_serials.contains(&dev.serial) {
                    return false;
                }
                if let Some((_, port_str)) = dev.serial.rsplit_once(':')
                    && let Ok(port) = port_str.parse::<u16>()
                    && self.own_proxy_ports.contains(&port)
                {
                    return false;
                }
                true
            })
            .collect();
        // Sort USB transports first so USB wins deduplication
        extras.sort_by_key(|d| !d.is_usb());

        for dev in extras {
            if let (Some(m), Some(d)) = (&dev.model, &dev.device) {
                let key = (m.clone(), d.clone());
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
            views.push(DeviceView {
                id: dev.serial.clone(),
                label: dev.model.clone().unwrap_or_else(|| dev.serial.clone()),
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
                form_factor,
                image_url: None,
                model: dev.model.clone(),
                product: dev.product.clone(),
                device: dev.device.clone(),
                proxy_port: None,
                connect_targets: Vec::new(),
                commands: Vec::new(),
                can_unlock: false,
                usb_stuck: false,
            });
        }

        views
    }
}

fn detect_form_factor(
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
    if hay.contains("pad") || hay.contains("tab") || hay.contains("clover") || hay.contains("mp4") {
        "tablet".to_owned()
    } else {
        "phone".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
