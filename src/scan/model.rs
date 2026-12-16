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

/// What can be done with a result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanState {
    /// `adb connect` should work.
    Connectable,
    /// The pairing dialog is open: pair with the code first.
    NeedsPairing,
    /// The device asked for a key: authorize this host on the device.
    NeedsAuthorization,
}

impl ScanState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Connectable => "connectable",
            Self::NeedsPairing => "needs pairing",
            Self::NeedsAuthorization => "needs authorization",
        }
    }
}

/// One `ip:port` that looks like an ADB device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
        }
    }

    /// `ip:port`, the target of `adb connect`.
    pub fn target(&self) -> String {
        format!("{}:{}", self.ip, self.port)
    }

    /// The best name to show: model, else product or device, else the mDNS name.
    pub fn title(&self) -> String {
        self.model
            .as_deref()
            .or(self.product.as_deref())
            .or(self.device.as_deref())
            .or(self.name.as_deref())
            .unwrap_or("unknown device")
            .to_owned()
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
        let mut mdns = found("192.168.1.9", 5555, Source::MdnsAdb, ScanState::Connectable);
        mdns.name = Some("adb-ABC-xyz".into());
        let mut probe = found(
            "192.168.1.9",
            5555,
            Source::Probe,
            ScanState::NeedsAuthorization,
        );
        probe.model = Some("Pixel".into());
        let other = found("192.168.1.10", 5555, Source::Probe, ScanState::Connectable);
        let tls = found(
            "192.168.1.9",
            40001,
            Source::MdnsConnect,
            ScanState::Connectable,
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
    fn a_pairing_dialog_stays_pairing() {
        let pair = found(
            "10.0.0.2",
            37000,
            Source::MdnsPairing,
            ScanState::NeedsPairing,
        );
        let probe = found("10.0.0.2", 37000, Source::Probe, ScanState::Connectable);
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
            found("10.0.0.100", 5555, Source::Probe, ScanState::Connectable),
            found("10.0.0.20", 5555, Source::Probe, ScanState::Connectable),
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

        let probe = |ip: &str, port| found(ip, port, Source::Probe, ScanState::Connectable);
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
}
