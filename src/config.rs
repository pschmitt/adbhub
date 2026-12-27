use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// HTTP/WebSocket listen address for the web UI and API.
    pub listen: String,
    /// Address of the host's adb-server (e.g. `127.0.0.1:5037`).
    pub adb_addr: String,
    /// Optional path to `adb_keys` (adbkey.pub lines) for proxy authentication.
    pub authorized_keys_file: Option<PathBuf>,
    /// Seconds between background reconnect attempts for devices with `connect` targets.
    pub connect_interval: u64,
    /// Path to `scrcpy-server` jar (auto-detected from common paths if unset).
    pub scrcpy_server_jar: Option<PathBuf>,
    /// Version string passed to `com.genymobile.scrcpy.Server` (e.g. `"3.1"`).
    pub scrcpy_server_version: String,
    /// Path to the `declaroid` executable.
    pub declaroid_bin: String,
    /// Default declaroid config path (can be overridden per device).
    pub declaroid_config: Option<PathBuf>,
    /// Cache directory for app lists and icons.
    pub cache_dir: PathBuf,
    /// Optional directory serving the web UI from disk instead of embedded assets.
    pub web_dir: Option<PathBuf>,
    /// Optional mTLS rbw Remote Field API configuration for least-privilege PIN reads.
    pub rbw_api: Option<RbwApiConfig>,
    /// Web UI/API authentication (open when `auth.oidc` is unset).
    pub auth: AuthConfig,
    /// Cluster peering: serve this host's adb server to peers and/or use peers' devices.
    pub cluster: ClusterConfig,
    /// Web UI/API switches.
    pub web: WebConfig,
    /// Network scan for ADB devices (`adbhub scan`).
    pub scan: ScanConfig,
    /// Keeping the apps lists current (see `docs/remote-apps.md`).
    pub apps: AppsConfig,
    /// The notification manager's views (see `docs/notifications.md`).
    pub notifications: NotificationsConfig,
    /// Default bind address of the per-device ADB TCP proxies (a device's own
    /// `proxy.listen` wins). Unset: `0.0.0.0`. `127.0.0.1` is recommended when
    /// cluster nodes reach devices through the cluster channel.
    pub proxy_listen: Option<String>,
    /// Named devices managed by this hub.
    pub devices: BTreeMap<String, DeviceConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WebConfig {
    /// Serve the web UI and API. Off: node-only mode (just serve adb to the cluster).
    pub enable: bool,
    /// Largest APK accepted for installing from the web UI or CLI, in MiB.
    pub max_install_mb: u64,
    /// The address phones reach the hub at (`https://...`), for the links that join
    /// one. Unset: the address of the request that asks for the link.
    pub public_url: Option<String>,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            enable: true,
            max_install_mb: crate::apps::install::DEFAULT_MAX_MB,
            public_url: None,
        }
    }
}

/// The notification manager (see `docs/notifications.md`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationsConfig {
    /// The packages "Hide system notifications" hides. Unset: the built-in
    /// list of OS status and housekeeping packages
    /// (`notifications::DEFAULT_SYSTEM_PACKAGES`).
    pub system_packages: Option<Vec<String>>,
    /// Packages added to the list above (or to the built-in one).
    pub extra_system_packages: Vec<String>,
}

/// The network scan (see `docs/scan.md`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ScanConfig {
    /// Allow scanning from this host.
    pub enable: bool,
    /// Subnets (`192.168.7.0/24`, at most a /22 each) scanned in addition to the ones
    /// of this host's network interfaces.
    pub subnets: Vec<String>,
    /// TCP ports probed for the ADB handshake.
    pub ports: Vec<u16>,
    /// How often to scan in the background (`30m`, `1h`, `1d12h`; `off` or `0`
    /// disables it). Unset: every hour on the hub, never on a cluster node (a node
    /// still scans on demand, and scans in the background when this is set).
    pub interval: Option<String>,
}

impl Default for ScanConfig {
    fn default() -> Self {
        Self {
            enable: true,
            subnets: Vec::new(),
            ports: vec![5555],
            interval: None,
        }
    }
}

/// How the app lists of the devices are kept current.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppsConfig {
    /// How often to check whether a device's packages changed in ways the
    /// package watcher on the device did not report, and read its app list
    /// again if so (`15m`, `1h`; `off` or `0` disables it). Unset: every 15
    /// minutes.
    pub refresh_interval: Option<String>,
}

/// Port the cluster peer listener uses when an address has none.
pub const DEFAULT_CLUSTER_PORT: u16 = 5038;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ClusterConfig {
    /// Hub side: `ip:port` addresses the cluster listener binds (e.g. the NetBird and
    /// Tailscale IPs). Empty: no listener. Nodes dial in; nothing else listens.
    pub listen: Vec<String>,
    /// Hub side: only nodes whose source IP is inside one of these CIDRs are served.
    pub allowed_cidrs: Vec<String>,
    /// Hub side: names of the nodes allowed to connect (a node's device binding is
    /// `devices.<id>.server = "<name>"`). Required with `listen`.
    pub nodes: Vec<String>,
    /// Node side: the hub to dial. Needs no listener and no open port.
    pub hub: Option<HubConfig>,
    /// File holding the pre-shared key (at least 32 bytes); needed on hub and node.
    pub psk_file: Option<PathBuf>,
    /// Hub side: which configured devices each node may reach through the cluster
    /// channel (`PROXY`) and see in its device list, by node name. A node that is
    /// not listed may reach all configured devices. Devices attached to the node's
    /// own adb server are never restricted.
    pub node_devices: BTreeMap<String, Vec<String>>,
}

impl ClusterConfig {
    /// Whether `node` may reach the configured device `device`.
    pub fn node_may_reach(&self, node: &str, device: &str) -> bool {
        self.node_devices
            .get(node)
            .is_none_or(|list| list.iter().any(|d| d == device))
    }
}

impl Default for ClusterConfig {
    fn default() -> Self {
        Self {
            listen: Vec::new(),
            allowed_cidrs: vec!["100.64.0.0/10".to_owned(), "fd7a:115c:a1e0::/48".to_owned()],
            nodes: Vec::new(),
            hub: None,
            psk_file: None,
            node_devices: BTreeMap::new(),
        }
    }
}

/// First of the stable loopback relay ports nodes use for hub devices.
pub const DEFAULT_RELAY_PORT_BASE: u16 = 55555;

/// Node side: how to reach the hub.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HubConfig {
    /// This node's name, as the hub lists it in `cluster.nodes`.
    pub name: String,
    /// `host:port` routes to the hub's listener, in order of preference. Each new
    /// connection tries the route that worked last first; earlier routes are probed
    /// again now and then and used again as soon as they work.
    pub routes: Vec<String>,
    /// Unix socket of the local API the `adbhub` CLI uses on this node
    /// (`devices`, `connect`, `scrcpy`, `shell`). Unset: no local API.
    pub socket: Option<PathBuf>,
    /// Group that may use the socket (mode 0660); the daemon must be a member.
    /// Unset: the daemon's primary group.
    pub socket_group: Option<String>,
    /// Keep every hub device this node may reach (and that is not attached to this
    /// node's own adb server) `adb connect`-ed on the local adb server, so plain `adb`
    /// sees it, as `127.0.0.1:<port>` (see `relay_port_base`).
    pub auto_connect: bool,
    /// Loopback port of the relay of a hub device: this plus the device's position in
    /// the sorted list of all of the hub's configured device IDs (the hub's
    /// `devices.<id>.relay_port` pins one).
    pub relay_port_base: u16,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            routes: Vec::new(),
            socket: None,
            socket_group: None,
            auto_connect: true,
            relay_port_base: DEFAULT_RELAY_PORT_BASE,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthConfig {
    /// OIDC sign-in; when set, the web UI and API need a session or the API token.
    pub oidc: Option<OidcConfig>,
    /// File the daemon writes a fresh API token to at start (mode 0600), for
    /// the local CLI/TUI (`Authorization: Bearer`).
    pub api_token_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OidcConfig {
    /// Issuer URL (discovery at `<issuer>/.well-known/openid-configuration`).
    pub issuer_url: String,
    pub client_id: String,
    /// File holding the client secret.
    pub client_secret_file: PathBuf,
    /// Groups (short name or SPN) of which one is required; empty: any user the IdP lets through.
    #[serde(default)]
    pub allowed_groups: Vec<String>,
    /// Hostnames the UI is served on; the redirect URI is only built for these.
    /// Empty: any `Host` (development only).
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    /// Session signing key file (created if missing). Default: `<cache_dir>/session.key`.
    #[serde(default)]
    pub session_key_file: Option<PathBuf>,
    /// Session lifetime in hours.
    #[serde(default = "default_session_ttl_hours")]
    pub session_ttl_hours: u64,
}

fn default_session_ttl_hours() -> u64 {
    24 * 30
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RbwApiConfig {
    pub url: String,
    pub ca_cert: PathBuf,
    pub client_cert: PathBuf,
    pub client_key: PathBuf,
    pub account: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RbwPinRef {
    pub item_id: String,
    #[serde(default = "default_pin_field")]
    pub field: String,
    pub account: Option<String>,
}

fn default_pin_field() -> String {
    "password".to_owned()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: "127.0.0.1:8080".to_owned(),
            adb_addr: "127.0.0.1:5037".to_owned(),
            authorized_keys_file: None,
            connect_interval: 30,
            scrcpy_server_jar: None,
            scrcpy_server_version: "3.1".to_owned(),
            declaroid_bin: "declaroid".to_owned(),
            declaroid_config: None,
            cache_dir: PathBuf::from("/var/cache/adbhub"),
            web_dir: None,
            rbw_api: None,
            auth: AuthConfig::default(),
            cluster: ClusterConfig::default(),
            web: WebConfig::default(),
            scan: ScanConfig::default(),
            apps: AppsConfig::default(),
            notifications: NotificationsConfig::default(),
            proxy_listen: None,
            devices: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceConfig {
    /// Case-insensitive substring of serial, model, product, or device codename.
    pub match_str: String,
    /// Optional display label for UI and PWA icon badges.
    pub label: Option<String>,
    /// Optional device photo URL (shown in the device list like Google Play Store).
    pub image_url: Option<String>,
    /// Prefer USB transport over TCP when both exist.
    pub prefer_usb: bool,
    /// Self-heal a stuck USB transport: when the device is online over the network, reports
    /// a USB host connection, but adb lists no USB transport, restart adbd (root only; without
    /// root it is just reported as `usb_stuck`).
    pub usb_selfheal: bool,
    /// Ordered `adb connect` fallback targets (Wi-Fi ADB, reverse SSH tunnels).
    pub connect: Vec<String>,
    /// Direct ADB TCP proxy settings.
    pub proxy: Option<ProxyConfig>,
    /// Optional per-device declaroid config override.
    pub declaroid_config: Option<PathBuf>,
    /// Cluster peer whose adb server this device is bound to (`None`: the local server).
    pub server: Option<String>,
    /// Optional host command that prints the device unlock PIN/password to stdout (e.g. `rbw get ...`).
    pub pin_command: Option<String>,
    /// Optional rbw Remote Field API item/field reference for least-privilege PIN unlock.
    pub rbw_pin: Option<RbwPinRef>,
    /// Custom host commands exposed as buttons (and optional auto-run when selecting an offline device).
    pub commands: BTreeMap<String, CommandConfig>,
    /// Confirmations before connecting and/or auto-unlocking this device. Unset
    /// values default to on for TVs and off for everything else.
    pub confirm: ConfirmSetting,
    /// Pin the loopback port cluster nodes relay this device on (default: the node's
    /// `relay_port_base` plus this device's position among all configured device IDs).
    pub relay_port: Option<u16>,
    /// Start the stream as soon as the web UI's Screen tab opens, instead of showing the
    /// still picture with a Start button first (starting wakes the device and keeps it
    /// awake). A browser can override it per device.
    pub auto_stream: bool,
    /// Unmute the device's media stream while a stream with audio runs and put
    /// the mute back afterwards (a muted device forwards silence).
    pub unmute_for_audio: bool,
}

/// Per-device confirmations the user wants before something happens on their own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConfirmConfig {
    /// Ask before connecting to the device (screen stream, remote apps, CLI sessions).
    pub connect: bool,
    /// Never unlock the device automatically: the user has to ask for it.
    pub unlock: bool,
}

/// What `devices.<id>.confirm` says; unset values follow the device's form factor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConfirmSetting {
    pub connect: Option<bool>,
    pub unlock: Option<bool>,
}

impl ConfirmSetting {
    /// The confirmations in force for a device of `form_factor`: what the config
    /// says, else on for a TV (turning one on is far more invasive than waking a
    /// phone) and off for the rest.
    pub fn resolve(self, form_factor: &str) -> ConfirmConfig {
        let tv = form_factor == "tv";
        ConfirmConfig {
            connect: self.connect.unwrap_or(tv),
            unlock: self.unlock.unwrap_or(tv),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandConfig {
    /// Display label on the UI button.
    pub label: String,
    /// Shell command executed on the hub host (`sh -lc <exec>`).
    pub exec: String,
    /// Automatically execute when the user selects this device while it is offline.
    pub auto_on_offline_select: bool,
    /// What the command is for; `"connect"` marks the device's connect command (the
    /// UI offers "Disconnect" in its place while the device is online). A command with
    /// `auto_on_offline_select` counts as a connect command too.
    pub role: Option<String>,
}

impl CommandConfig {
    /// Whether this is the device's connect command.
    pub fn is_connect(&self) -> bool {
        self.auto_on_offline_select || self.role.as_deref() == Some("connect")
    }
}

impl Default for DeviceConfig {
    fn default() -> Self {
        Self {
            match_str: String::new(),
            label: None,
            image_url: None,
            prefer_usb: true,
            usb_selfheal: true,
            connect: Vec::new(),
            proxy: None,
            declaroid_config: None,
            server: None,
            pin_command: None,
            rbw_pin: None,
            commands: BTreeMap::new(),
            confirm: ConfirmSetting::default(),
            relay_port: None,
            auto_stream: false,
            unmute_for_audio: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxyConfig {
    pub enable: bool,
    pub port: u16,
    /// Bind address (e.g. `0.0.0.0`, `127.0.0.1`). If unset and `interfaces` is empty,
    /// the global `proxy_listen`, else `0.0.0.0`. `listen` is the preferred spelling.
    #[serde(alias = "listen")]
    pub address: Option<String>,
    /// Optional interface names for `SO_BINDTODEVICE`.
    pub interfaces: Vec<String>,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            enable: true,
            port: 15555,
            address: None,
            interfaces: Vec::new(),
        }
    }
}

impl ProxyConfig {
    /// Bind specs; `default` is the global `proxy_listen`.
    pub fn listen_specs(&self, default: Option<&str>) -> Vec<String> {
        let mut specs = Vec::new();
        if let Some(addr) = self
            .address
            .as_deref()
            .or(default.filter(|_| self.interfaces.is_empty()))
        {
            specs.push(format!("{addr}:{}", self.port));
        } else if self.interfaces.is_empty() {
            specs.push(format!("0.0.0.0:{}", self.port));
        }
        for iface in &self.interfaces {
            specs.push(format!("%{iface}:{}", self.port));
        }
        specs
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("reading config file {}", path.display()))?;
        let mut cfg: Self = toml::from_str(&raw)
            .with_context(|| format!("parsing TOML config {}", path.display()))?;
        for (name, dev) in &mut cfg.devices {
            if dev.match_str.is_empty() {
                dev.match_str = name.clone();
            }
        }
        Ok(cfg)
    }

    pub fn own_proxy_ports(&self) -> Vec<u16> {
        self.devices
            .values()
            .filter_map(|d| d.proxy.as_ref().filter(|p| p.enable).map(|p| p.port))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_stream_is_off_unless_set() {
        let cfg: Config = toml::from_str(
            "[devices.a]\nmatch_str = \"a\"\n[devices.b]\nmatch_str = \"b\"\nauto_stream = true\n",
        )
        .unwrap();
        assert!(!cfg.devices["a"].auto_stream);
        assert!(cfg.devices["b"].auto_stream);
    }

    #[test]
    fn a_connect_command_is_marked_by_role_or_auto_select() {
        let raw = r#"
            [devices.p11]
            match_str = "p11"
            [devices.p11.commands.a]
            label = "Connect p11"
            exec = "true"
            role = "connect"
            [devices.p11.commands.b]
            exec = "true"
            auto_on_offline_select = true
            [devices.p11.commands.c]
            exec = "true"
        "#;
        let cfg: Config = toml::from_str(raw).unwrap();
        let cmds = &cfg.devices["p11"].commands;
        assert!(cmds["a"].is_connect());
        assert!(cmds["b"].is_connect());
        assert!(!cmds["c"].is_connect());
    }

    #[test]
    fn parses_minimal_toml() {
        let raw = r#"
            listen = "127.0.0.1:9090"
            [devices.zf10]
            match_str = "ASUS_AI2302"
            [devices.zf10.proxy]
            port = 15555
        "#;
        let cfg: Config = toml::from_str(raw).unwrap();
        assert_eq!(cfg.listen, "127.0.0.1:9090");
        let dev = cfg.devices.get("zf10").unwrap();
        assert_eq!(dev.match_str, "ASUS_AI2302");
        assert_eq!(
            dev.proxy.as_ref().unwrap().listen_specs(None),
            vec!["0.0.0.0:15555"]
        );
    }

    #[test]
    fn unmute_for_audio_defaults_to_on() {
        let cfg: Config = toml::from_str(
            r#"
            [devices.a]
            match = "a"
            [devices.b]
            match = "b"
            unmute_for_audio = false
            "#,
        )
        .unwrap();
        assert!(cfg.devices["a"].unmute_for_audio);
        assert!(!cfg.devices["b"].unmute_for_audio);
    }

    #[test]
    fn confirm_defaults_to_off_and_parses() {
        let raw = r#"
            [devices.p11]
            [devices.p11.confirm]
            connect = true
            [devices.zf10]
            confirm = { unlock = true }
            [devices.px5]
        "#;
        let cfg: Config = toml::from_str(raw).unwrap();
        let resolved = |id: &str, kind: &str| cfg.devices[id].confirm.resolve(kind);
        assert_eq!(
            resolved("p11", "phone"),
            ConfirmConfig {
                connect: true,
                unlock: false
            }
        );
        assert_eq!(
            resolved("zf10", "phone"),
            ConfirmConfig {
                connect: false,
                unlock: true
            }
        );
        assert_eq!(resolved("px5", "phone"), ConfirmConfig::default());
    }

    #[test]
    fn tvs_confirm_by_default_unless_the_config_says_otherwise() {
        let raw = r#"
            [devices.tv]
            [devices.tv2.confirm]
            connect = false
            [devices.tv3]
            confirm = { unlock = false }
        "#;
        let cfg: Config = toml::from_str(raw).unwrap();
        let on = ConfirmConfig {
            connect: true,
            unlock: true,
        };
        assert_eq!(cfg.devices["tv"].confirm.resolve("tv"), on);
        assert_eq!(
            cfg.devices["tv2"].confirm.resolve("tv"),
            ConfirmConfig {
                connect: false,
                unlock: true
            }
        );
        assert_eq!(
            cfg.devices["tv3"].confirm.resolve("tv"),
            ConfirmConfig {
                connect: true,
                unlock: false
            }
        );
        assert_eq!(
            cfg.devices["tv"].confirm.resolve("tablet"),
            ConfirmConfig::default()
        );
    }

    #[test]
    fn hub_auto_connect_defaults() {
        let cfg: Config = toml::from_str("[cluster.hub]\nname = \"gk4\"\n").unwrap();
        let hub = cfg.cluster.hub.unwrap();
        assert!(hub.auto_connect);
        assert_eq!(hub.relay_port_base, 55555);
        let cfg: Config =
            toml::from_str("[cluster.hub]\nauto_connect = false\nrelay_port_base = 16000\n")
                .unwrap();
        let hub = cfg.cluster.hub.unwrap();
        assert!(!hub.auto_connect);
        assert_eq!(hub.relay_port_base, 16000);
    }

    #[test]
    fn proxy_listen_default_and_override() {
        let raw = r#"
            proxy_listen = "127.0.0.1"
            [devices.a.proxy]
            port = 15555
            [devices.b.proxy]
            port = 15556
            listen = "0.0.0.0"
        "#;
        let cfg: Config = toml::from_str(raw).unwrap();
        let default = cfg.proxy_listen.as_deref();
        let a = cfg.devices["a"].proxy.as_ref().unwrap();
        let b = cfg.devices["b"].proxy.as_ref().unwrap();
        assert_eq!(a.listen_specs(default), vec!["127.0.0.1:15555"]);
        assert_eq!(b.listen_specs(default), vec!["0.0.0.0:15556"]);
    }

    #[test]
    fn node_device_access_defaults_to_all() {
        let raw = r#"
            [cluster.node_devices]
            gk4 = ["zf10"]
        "#;
        let cfg: Config = toml::from_str(raw).unwrap();
        assert!(cfg.cluster.node_may_reach("gk4", "zf10"));
        assert!(!cfg.cluster.node_may_reach("gk4", "p11"));
        assert!(cfg.cluster.node_may_reach("ge2", "p11"));
    }
}
