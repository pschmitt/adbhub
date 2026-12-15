//! Cluster peering: several hosts each run adbhub with their own adb server;
//! a hub shows and drives the devices of all of them. Nodes dial the hub, so
//! only the hub listens.
//!
//! * [`hub`]: the listener; every connected node appears as a loopback "adb server".
//! * [`node`]: the node side; keeps a control connection to the hub and opens
//!   data connections to its local adb server on request.
//! * [`handshake`]: the pre-shared-key mutual authentication both use.
//!
//! See `docs/cluster.md`.

pub mod autoconnect;
pub mod handshake;
pub mod hub;
pub mod local_api;
pub mod node;

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tokio::net::TcpStream;
use tokio::sync::watch;

use crate::adb::AdbClient;

/// Connection state of one cluster node (hub view) or of the hub (node view).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PeerStatus {
    /// The control connection is established.
    pub up: bool,
    /// Route (hub address) the node reaches the hub over; the last one that worked.
    pub route: Option<String>,
    /// Position of `route` in the node's list (0 = most preferred); node side only.
    pub route_index: Option<usize>,
    /// The node's configured routes, in order of preference; node side only.
    pub routes: Vec<String>,
    /// Unix time the current connection was established.
    pub since: Option<u64>,
    /// Source address of the node's control connection; hub side only.
    pub remote: Option<String>,
    pub last_error: Option<String>,
}

pub(crate) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A remote node as seen by the device registry: a loopback adb server and its state.
#[derive(Clone)]
pub struct PeerLink {
    pub client: AdbClient,
    status: watch::Receiver<PeerStatus>,
    /// Loopback ports the node relays hub devices on (`LOCALPROXY`): tcp devices of
    /// the node's adb server on those ports are connections of ours, not devices.
    proxy_ports: Arc<Mutex<HashSet<u16>>>,
}

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// What the hub offers nodes besides the adb relay. Set once the device
/// registry exists (the listener starts earlier).
pub trait HubServices: Send + Sync {
    /// The device list (JSON) as `node` may see it.
    fn devices_json(&self, node: &str) -> BoxFuture<String>;
    /// Whether `node` may reach the configured device `device`.
    fn may_reach(&self, node: &str, device: &str) -> bool;
    /// Serve an authenticated `PROXY` connection of `node` to `device`.
    fn proxy(&self, node: &str, device: &str, stream: TcpStream) -> BoxFuture<()>;
}

impl PeerLink {
    /// Whether `port` is one the node relays hub devices on.
    pub fn is_proxy_port(&self, port: u16) -> bool {
        self.proxy_ports
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&port)
    }

    pub fn status(&self) -> PeerStatus {
        self.status.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<PeerStatus> {
        self.status.clone()
    }
}

/// Keepalive: a `PING` line each way this often, and a silent link is dropped after three.
pub(crate) const PING_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);
pub(crate) const IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);

use std::net::IpAddr;

use anyhow::{Context, Result};

/// An IP network (`addr/prefix`) used to restrict which peers may connect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    addr: IpAddr,
    prefix: u8,
}

impl Cidr {
    pub fn parse(s: &str) -> Result<Self> {
        let (addr, prefix) = match s.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (s, None),
        };
        let addr: IpAddr = addr
            .trim()
            .parse()
            .with_context(|| format!("invalid CIDR address in {s:?}"))?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(p) => p
                .trim()
                .parse::<u8>()
                .with_context(|| format!("invalid CIDR prefix in {s:?}"))?,
            None => max,
        };
        anyhow::ensure!(prefix <= max, "CIDR prefix too long in {s:?}");
        Ok(Self { addr, prefix })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        // An IPv4 peer on a dual-stack socket shows up as ::ffff:a.b.c.d.
        let ip = ip.to_canonical();
        match (self.addr, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                prefix_eq(&net.octets(), &ip.octets(), self.prefix)
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                prefix_eq(&net.octets(), &ip.octets(), self.prefix)
            }
            _ => false,
        }
    }
}

fn prefix_eq(a: &[u8], b: &[u8], prefix: u8) -> bool {
    let full = usize::from(prefix / 8);
    let rest = prefix % 8;
    if a[..full] != b[..full] {
        return false;
    }
    if rest == 0 {
        return true;
    }
    let mask = 0xffu8 << (8 - rest);
    a[full] & mask == b[full] & mask
}

pub fn parse_cidrs(list: &[String]) -> Result<Vec<Cidr>> {
    list.iter().map(|s| Cidr::parse(s)).collect()
}

/// Whether `ip` is inside any of `cidrs`.
pub fn allowed(cidrs: &[Cidr], ip: IpAddr) -> bool {
    cidrs.iter().any(|c| c.contains(ip))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn cgnat_range_covers_netbird_and_tailscale() {
        let c = Cidr::parse("100.64.0.0/10").unwrap();
        assert!(c.contains(ip("100.64.0.1")));
        assert!(c.contains(ip("100.100.12.34")));
        assert!(c.contains(ip("100.127.255.255")));
        assert!(!c.contains(ip("100.128.0.1")));
        assert!(!c.contains(ip("100.63.255.255")));
        assert!(!c.contains(ip("192.168.1.1")));
        assert!(!c.contains(ip("fd7a:115c:a1e0::1")));
    }

    #[test]
    fn ipv6_prefix_and_mapped_v4() {
        let c = Cidr::parse("fd7a:115c:a1e0::/48").unwrap();
        assert!(c.contains(ip("fd7a:115c:a1e0:ab12::1")));
        assert!(!c.contains(ip("fd7a:115c:a1e1::1")));
        let v4 = Cidr::parse("100.64.0.0/10").unwrap();
        assert!(v4.contains(ip("::ffff:100.64.1.1")));
    }

    #[test]
    fn single_host_and_errors() {
        let c = Cidr::parse("10.0.0.5").unwrap();
        assert!(c.contains(ip("10.0.0.5")));
        assert!(!c.contains(ip("10.0.0.6")));
        assert!(Cidr::parse("10.0.0.0/33").is_err());
        assert!(Cidr::parse("nonsense/8").is_err());
    }

    #[test]
    fn allowed_checks_every_cidr() {
        let list = parse_cidrs(&["10.0.0.0/8".into(), "100.64.0.0/10".into()]).unwrap();
        assert!(allowed(&list, ip("10.1.2.3")));
        assert!(allowed(&list, ip("100.64.0.9")));
        assert!(!allowed(&list, ip("8.8.8.8")));
        assert!(!allowed(&[], ip("10.1.2.3")));
    }
}
