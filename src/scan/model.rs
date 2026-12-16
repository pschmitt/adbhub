//! What a scan finds, how results of several sources merge, and how a result is
//! matched against the devices adbhub already knows.

use std::cmp::Ordering;
use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

use crate::adb::DeviceView;

/// Where a result came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// `_adb-tls-connect._tcp`: wireless debugging, ready to `adb connect`.
    MdnsConnect,
    /// `_adb-tls-pairing._tcp`: the pairing dialog is open on the device.
    MdnsPairing,
    /// `_adb._tcp`: classic adb over TCP.
    MdnsAdb,
    /// A port answered the ADB handshake.
    Probe,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Self::MdnsConnect | Self::MdnsAdb => "mdns",
            Self::MdnsPairing => "mdns-pairing",
            Self::Probe => "probe",
        }
    }
}

/// What a result means. Each state says one thing, see `docs/scan.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanState {
    /// The handshake was signed with the key of the user running adbhub and
    /// accepted (its CNXN banner is in the result): `adb connect` works without a prompt.
    Authorized,
    /// adbd answered the handshake without asking for a key: it accepts anyone.
    Open,
    /// Seen via mDNS only (`_adb._tcp`), not verified with a handshake.
    Advertised,
    /// A TLS wireless-debugging endpoint (`_adb-tls-connect._tcp`): `adb connect`
    /// works only when this host was paired with the device before.
    WirelessDebugging,
    /// The pairing dialog is open: pair with the code first.
    NeedsPairing,
    /// The device asked for a key: authorize this host on the device.
    NeedsAuthorization,
}

impl ScanState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Authorized => "authorized",
            Self::Open => "open, no auth",
            Self::Advertised => "advertised",
            Self::WirelessDebugging => "wireless debugging",
            Self::NeedsPairing => "needs pairing",
            Self::NeedsAuthorization => "needs authorization",
        }
    }

    /// One sentence for tooltips, help and docs.
    pub fn explain(self) -> &'static str {
        match self {
            Self::Authorized => "adbd accepted this host's key: connects without a prompt",
            Self::Open => "adbd answered without asking for a key: it accepts anyone (insecure)",
            Self::Advertised => "seen via mDNS only, not probed",
            Self::WirelessDebugging => {
                "TLS wireless debugging: connects only if this host was paired before"
            }
            Self::NeedsPairing => "the pairing dialog is open: pair with the code first",
            Self::NeedsAuthorization => {
                "adbd asked for a key and does not trust this host's: accept the prompt on the device"
            }
        }
    }

    /// Every state, for help texts and completions.
    pub const ALL: [Self; 6] = [
        Self::Authorized,
        Self::Open,
        Self::Advertised,
        Self::WirelessDebugging,
        Self::NeedsPairing,
        Self::NeedsAuthorization,
    ];

    /// The state of an older result that said `connectable` (it meant either "no auth
    /// asked" or "only seen via mDNS"): by what is known about it.
    fn from_legacy_connectable(tls: bool, sources: &[Source]) -> Self {
        if tls || sources.contains(&Source::MdnsConnect) {
            Self::WirelessDebugging
        } else if sources.contains(&Source::Probe) {
            Self::Open
        } else {
            Self::Advertised
        }
    }
}

/// The state as older versions serialized it (`connectable` has no counterpart).
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum WireState {
    Connectable,
    Authorized,
    Open,
    Advertised,
    WirelessDebugging,
    NeedsPairing,
    NeedsAuthorization,
}

/// `Found` as it is read: the state is resolved once the sources are known.
#[derive(Deserialize)]
struct FoundWire {
    ip: String,
    port: u16,
    sources: Vec<Source>,
    state: WireState,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    device: Option<String>,
    #[serde(default)]
    product: Option<String>,
    #[serde(default)]
    serial: Option<String>,
    #[serde(default)]
    tls: bool,
    #[serde(default)]
    mac: Option<String>,
    #[serde(default)]
    vendor: Option<String>,
    #[serde(default)]
    mac_random: bool,
    #[serde(default)]
    hostname: Option<String>,
}

impl From<FoundWire> for Found {
    fn from(w: FoundWire) -> Self {
        let state = match w.state {
            WireState::Connectable => ScanState::from_legacy_connectable(w.tls, &w.sources),
            WireState::Authorized => ScanState::Authorized,
            WireState::Open => ScanState::Open,
            WireState::Advertised => ScanState::Advertised,
            WireState::WirelessDebugging => ScanState::WirelessDebugging,
            WireState::NeedsPairing => ScanState::NeedsPairing,
            WireState::NeedsAuthorization => ScanState::NeedsAuthorization,
        };
        Self {
            ip: w.ip,
            port: w.port,
            sources: w.sources,
            state,
            name: w.name,
            model: w.model,
            device: w.device,
            product: w.product,
            serial: w.serial,
            tls: w.tls,
            mac: w.mac,
            vendor: w.vendor,
            mac_random: w.mac_random,
            hostname: w.hostname,
        }
    }
}

/// One `ip:port` that looks like an ADB device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "FoundWire")]
pub struct Found {
    pub ip: String,
    pub port: u16,
    pub sources: Vec<Source>,
    pub state: ScanState,
    /// mDNS instance name (`adb-<serial>-<suffix>`).
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub product: Option<String>,
    /// The serial the mDNS name carries.
    #[serde(default)]
    pub serial: Option<String>,
    /// The device speaks ADB over TLS.
    #[serde(default)]
    pub tls: bool,
    /// The MAC address from the scanning host's neighbour table (same L2 only).
    #[serde(default)]
    pub mac: Option<String>,
    /// Who made the MAC (from the OUI database), or `randomized MAC`.
    #[serde(default)]
    pub vendor: Option<String>,
    /// The MAC is locally administered, i.e. randomized: it says nothing about the maker.
    #[serde(default)]
    pub mac_random: bool,
    /// The name the address reverse-resolves to (PTR).
    #[serde(default)]
    pub hostname: Option<String>,
}

impl Found {
    pub fn new(ip: Ipv4Addr, port: u16, source: Source, state: ScanState) -> Self {
        Self {
            ip: ip.to_string(),
            port,
            sources: vec![source],
            state,
            name: None,
            model: None,
            device: None,
            product: None,
            serial: None,
            tls: false,
            mac: None,
            vendor: None,
            mac_random: false,
            hostname: None,
        }
    }

    /// `ip:port`, the target of `adb connect`.
    pub fn target(&self) -> String {
        format!("{}:{}", self.ip, self.port)
    }

    /// The best name to show: model, else product or device, else the mDNS name,
    /// else the reverse-DNS name, else "<vendor> device" (a randomized MAC says
    /// nothing), else "unknown device".
    pub fn title(&self) -> String {
        let named = self
            .model
            .as_deref()
            .or(self.product.as_deref())
            .or(self.device.as_deref())
            .or(self.name.as_deref())
            .or(self.hostname.as_deref());
        if let Some(n) = named {
            return n.to_owned();
        }
        match self.vendor.as_deref().filter(|_| !self.mac_random) {
            Some(v) => format!("{v} device"),
            None => "unknown device".to_owned(),
        }
    }

    /// Whether `adb connect` is the thing to do (not pairing).
    pub fn can_connect(&self) -> bool {
        self.state != ScanState::NeedsPairing
    }
}

/// The serial in an mDNS instance name `adb-<serial>-<suffix>`.
pub fn serial_of_mdns_name(name: &str) -> Option<String> {
    let rest = name.strip_prefix("adb-")?;
    let (serial, suffix) = rest.rsplit_once('-')?;
    (!serial.is_empty() && !suffix.is_empty()).then(|| serial.to_owned())
}

fn ip_key(ip: &str) -> (u8, u32, String) {
    match ip.parse::<Ipv4Addr>() {
        Ok(v4) => (0, u32::from(v4), String::new()),
        Err(_) => (1, 0, ip.to_owned()),
    }
}

fn order(a: &Found, b: &Found) -> Ordering {
    ip_key(&a.ip).cmp(&ip_key(&b.ip)).then(a.port.cmp(&b.port))
}

fn fill<T: Clone>(mine: &mut Option<T>, other: &Option<T>) {
    if mine.is_none() {
        mine.clone_from(other);
    }
}

/// Fold `other` (same `ip:port`) into `into`: sources unite, missing details are
/// filled in, and a pairing dialog wins over a probe (a port that pairs does not
/// answer the plain handshake).
fn absorb(into: &mut Found, other: Found) {
    let probed = other.sources.contains(&Source::Probe);
    into.sources.extend(other.sources);
    into.sources.sort();
    into.sources.dedup();
    fill(&mut into.name, &other.name);
    fill(&mut into.model, &other.model);
    fill(&mut into.device, &other.device);
    fill(&mut into.product, &other.product);
    fill(&mut into.serial, &other.serial);
    fill(&mut into.mac, &other.mac);
    fill(&mut into.vendor, &other.vendor);
    fill(&mut into.hostname, &other.hostname);
    into.mac_random |= other.mac_random;
    into.tls |= other.tls;
    if other.state == ScanState::NeedsPairing {
        into.state = ScanState::NeedsPairing;
    } else if into.state != ScanState::NeedsPairing && probed {
        // A handshake is first-hand: it beats what an mDNS record implies.
        into.state = other.state;
    }
}

/// Merge the results of all sources, one entry per `ip:port`, sorted by address.
pub fn merge(lists: impl IntoIterator<Item = Vec<Found>>) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    for found in lists.into_iter().flatten() {
        match out
            .iter_mut()
            .find(|f| f.ip == found.ip && f.port == found.port)
        {
            Some(existing) => absorb(existing, found),
            None => out.push(found),
        }
    }
    for f in &mut out {
        f.sources.sort();
        f.sources.dedup();
    }
    out.sort_by(order);
    out
}

fn host_of(serial: &str) -> &str {
    serial.rsplit_once(':').map_or(serial, |(h, _)| h)
}

/// The id of the device `found` is, when adbhub knows it: its address is one of the
/// device's known addresses (what its connect-target hostnames resolve to and what
/// the device reported, see `DeviceView::addresses`) or the host of a literal
/// connect target, a transport serial is `ip:port` of that address, or one carries
/// the serial from the mDNS name. The model alone never matches.
pub fn known_device(found: &Found, devices: &[DeviceView]) -> Option<String> {
    let target = found.target();
    let serial = found
        .serial
        .clone()
        .or_else(|| found.name.as_deref().and_then(serial_of_mdns_name));
    devices
        .iter()
        .find(|d| {
            let by_address = d.addresses.contains(&found.ip)
                || d.connect_targets
                    .iter()
                    .any(|t| *t == target || host_of(t) == found.ip);
            let by_serial = d.serial.as_deref().is_some_and(|s| {
                s == target
                    || host_of(s) == found.ip
                    || serial
                        .as_deref()
                        .is_some_and(|want| s == want || s.starts_with(&format!("adb-{want}-")))
            });
            by_address || by_serial
        })
        .map(|d| d.id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::tests::view;

    fn found(ip: &str, port: u16, source: Source, state: ScanState) -> Found {
        Found::new(ip.parse().unwrap(), port, source, state)
    }

    #[test]
    fn mdns_names_carry_the_serial() {
        assert_eq!(
            serial_of_mdns_name("adb-R5CT1234ABC-xYz9Qa").as_deref(),
            Some("R5CT1234ABC")
        );
        assert_eq!(
            serial_of_mdns_name("adb-a-b-c-suffix").as_deref(),
            Some("a-b-c")
        );
        assert_eq!(serial_of_mdns_name("printer"), None);
        assert_eq!(serial_of_mdns_name("adb-onlyone"), None);
    }

    #[test]
    fn merge_dedupes_by_ip_and_port_and_fills_details() {
        let mut mdns = found("192.168.1.9", 5555, Source::MdnsAdb, ScanState::Advertised);
        mdns.name = Some("adb-ABC-xyz".into());
        let mut probe = found(
            "192.168.1.9",
            5555,
            Source::Probe,
            ScanState::NeedsAuthorization,
        );
        probe.model = Some("Pixel".into());
        let other = found("192.168.1.10", 5555, Source::Probe, ScanState::Open);
        let tls = found(
            "192.168.1.9",
            40001,
            Source::MdnsConnect,
            ScanState::WirelessDebugging,
        );
        let merged = merge([vec![mdns, tls], vec![other, probe]]);
        let targets: Vec<String> = merged.iter().map(Found::target).collect();
        assert_eq!(
            targets,
            ["192.168.1.9:5555", "192.168.1.9:40001", "192.168.1.10:5555"]
        );
        let first = &merged[0];
        assert_eq!(first.sources, [Source::MdnsAdb, Source::Probe]);
        assert_eq!(first.model.as_deref(), Some("Pixel"));
        assert_eq!(first.name.as_deref(), Some("adb-ABC-xyz"));
        // The handshake beats what mDNS implies.
        assert_eq!(first.state, ScanState::NeedsAuthorization);
    }

    #[test]
    fn titles_fall_back_from_banner_to_names_to_vendor() {
        let mut f = found("192.0.2.9", 5555, Source::Probe, ScanState::Authorized);
        assert_eq!(f.title(), "unknown device");
        f.mac = Some("02:00:5e:00:00:01".into());
        f.vendor = Some("randomized MAC".into());
        f.mac_random = true;
        assert_eq!(f.title(), "unknown device");
        f.vendor = Some("Example Corp".into());
        f.mac_random = false;
        assert_eq!(f.title(), "Example Corp device");
        f.hostname = Some("tv.lan".into());
        assert_eq!(f.title(), "tv.lan");
        f.name = Some("adb-ABC-xyz".into());
        assert_eq!(f.title(), "adb-ABC-xyz");
        f.model = Some("Pixel".into());
        assert_eq!(f.title(), "Pixel");
        assert!(f.can_connect());
    }

    #[test]
    fn merge_keeps_mac_vendor_and_hostname_from_any_source() {
        let mut a = found("192.0.2.9", 5555, Source::MdnsAdb, ScanState::Advertised);
        a.hostname = Some("tv.lan".into());
        let mut b = found("192.0.2.9", 5555, Source::Probe, ScanState::Authorized);
        b.mac = Some("02:00:5e:00:00:01".into());
        b.vendor = Some("randomized MAC".into());
        b.mac_random = true;
        let m = &merge([vec![a], vec![b]])[0];
        assert_eq!(m.state, ScanState::Authorized);
        assert_eq!(m.mac.as_deref(), Some("02:00:5e:00:00:01"));
        assert!(m.mac_random);
        assert_eq!(m.hostname.as_deref(), Some("tv.lan"));
        // An older node's JSON has none of the new fields.
        let old: Found = serde_json::from_str(
            r#"{"ip":"192.0.2.9","port":5555,"sources":["probe"],"state":"connectable"}"#,
        )
        .unwrap();
        assert_eq!(old.mac, None);
    }

    #[test]
    fn a_pairing_dialog_stays_pairing() {
        let pair = found(
            "10.0.0.2",
            37000,
            Source::MdnsPairing,
            ScanState::NeedsPairing,
        );
        let probe = found("10.0.0.2", 37000, Source::Probe, ScanState::Open);
        for lists in [
            vec![vec![pair.clone()], vec![probe.clone()]],
            vec![vec![probe], vec![pair]],
        ] {
            assert_eq!(merge(lists)[0].state, ScanState::NeedsPairing);
        }
    }

    #[test]
    fn addresses_sort_numerically() {
        let merged = merge([vec![
            found("10.0.0.100", 5555, Source::Probe, ScanState::Open),
            found("10.0.0.20", 5555, Source::Probe, ScanState::Open),
        ]]);
        assert_eq!(merged[0].ip, "10.0.0.20");
    }

    #[test]
    fn known_by_connect_target_serial_and_mdns_name() {
        let mut zf10 = view("zf10", "device", Some("tcp"), None);
        zf10.connect_targets = vec!["192.168.1.50:5555".into(), "fnuc.lan:5555".into()];
        let mut p11 = view("p11", "device", Some("tcp"), None);
        p11.serial = Some("192.168.1.60:5555".into());
        let mut mp4 = view("mp4", "device", Some("tcp"), None);
        mp4.serial = Some("adb-R5CT1234-abcdef._adb-tls-connect._tcp".into());
        let mut px5 = view("px5", "device", Some("usb"), None);
        px5.serial = Some("SER555".into());
        let devices = [zf10, p11, mp4, px5];

        let probe = |ip: &str, port| found(ip, port, Source::Probe, ScanState::Open);
        assert_eq!(
            known_device(&probe("192.168.1.50", 5555), &devices).as_deref(),
            Some("zf10")
        );
        // Same address, other port (wireless debugging picks a new one each time).
        assert_eq!(
            known_device(&probe("192.168.1.50", 41234), &devices).as_deref(),
            Some("zf10")
        );
        assert_eq!(
            known_device(&probe("192.168.1.60", 5555), &devices).as_deref(),
            Some("p11")
        );
        let mut by_name = probe("192.168.1.70", 39000);
        by_name.name = Some("adb-R5CT1234-zzzz".into());
        assert_eq!(known_device(&by_name, &devices).as_deref(), Some("mp4"));
        let mut by_serial = probe("192.168.1.71", 5555);
        by_serial.serial = Some("SER555".into());
        assert_eq!(known_device(&by_serial, &devices).as_deref(), Some("px5"));
        assert_eq!(known_device(&probe("192.168.1.99", 5555), &devices), None);
    }

    #[test]
    fn known_by_resolved_hostname_and_device_reported_address() {
        // Connect targets are hostnames; the registry resolved them to `addresses`.
        let mut px5 = view("px5", "device", Some("tcp"), None);
        px5.connect_targets = vec!["phone.example:5555".into()];
        px5.addresses = vec!["192.0.2.20".into()];
        // No connect target at all: the device told us its own address.
        let mut usb = view("usb", "device", Some("usb"), None);
        usb.connect_targets = Vec::new();
        usb.addresses = vec!["192.0.2.30".into(), "2001:db8::30".into()];
        let devices = [px5, usb];

        let probe = |ip: &str| {
            let mut f = found(ip, 5555, Source::Probe, ScanState::NeedsAuthorization);
            // A banner with the same model as a known device is not enough.
            f.model = Some("PIXEL".into());
            known_device(&f, &devices)
        };
        assert_eq!(probe("192.0.2.20").as_deref(), Some("px5"));
        assert_eq!(probe("192.0.2.30").as_deref(), Some("usb"));
        assert_eq!(probe("192.0.2.99"), None);
    }

    #[test]
    fn a_probed_row_is_not_downgraded_by_mdns_in_either_order() {
        let probed = || found("192.0.2.9", 5555, Source::Probe, ScanState::Authorized);
        let mdns = || found("192.0.2.9", 5555, Source::MdnsAdb, ScanState::Advertised);
        for lists in [
            vec![vec![probed()], vec![mdns()]],
            vec![vec![mdns()], vec![probed()]],
        ] {
            let m = &merge(lists)[0];
            assert_eq!(m.state, ScanState::Authorized);
            assert_eq!(m.sources, [Source::MdnsAdb, Source::Probe]);
        }
        let open = found("192.0.2.9", 5555, Source::Probe, ScanState::Open);
        assert_eq!(merge([vec![mdns()], vec![open]])[0].state, ScanState::Open);
    }

    #[test]
    fn old_connectable_maps_by_what_is_known() {
        let read = |sources: &str, extra: &str| -> ScanState {
            let json = format!(
                r#"{{"ip":"192.0.2.9","port":5555,"sources":{sources},"state":"connectable"{extra}}}"#
            );
            serde_json::from_str::<Found>(&json).unwrap().state
        };
        assert_eq!(read(r#"["probe"]"#, ""), ScanState::Open);
        assert_eq!(read(r#"["mdns_adb"]"#, ""), ScanState::Advertised);
        assert_eq!(
            read(r#"["mdns_connect"]"#, ""),
            ScanState::WirelessDebugging
        );
        assert_eq!(
            read(r#"["probe"]"#, r#","tls":true"#),
            ScanState::WirelessDebugging
        );
        assert_eq!(read(r#"["mdns_adb","probe"]"#, ""), ScanState::Open);
    }

    #[test]
    fn states_round_trip_and_stay_distinct() {
        for state in ScanState::ALL {
            let f = found("192.0.2.9", 5555, Source::Probe, state);
            let back: Found = serde_json::from_str(&serde_json::to_string(&f).unwrap()).unwrap();
            assert_eq!(back.state, state);
            assert!(!state.explain().is_empty());
        }
        let labels: std::collections::HashSet<_> =
            ScanState::ALL.iter().map(|s| s.label()).collect();
        assert_eq!(labels.len(), ScanState::ALL.len());
    }
}
