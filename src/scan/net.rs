//! Which addresses a scan visits: the subnets of this host's IPv4 interfaces
//! (minus mesh and virtual ones) plus configured ones, each capped at a /22.

use std::net::Ipv4Addr;

use anyhow::{Context, Result, bail};

/// No subnet larger than this many address bits is walked (a /22 is 1022 hosts).
pub const MIN_PREFIX: u8 = 22;

/// Interface name prefixes that are never scanned: mesh VPNs, containers, bridges
/// and the loopback.
const SKIPPED_PREFIXES: [&str; 9] = [
    "nb-",
    "wt",
    "tailscale",
    "docker",
    "br-",
    "virbr",
    "veth",
    "podman",
    "lo",
];

pub fn skip_iface(name: &str) -> bool {
    SKIPPED_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// An IPv4 address of this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Iface {
    pub name: String,
    pub addr: Ipv4Addr,
    pub prefix: u8,
}

/// The interfaces in the output of `ip -4 -o addr show`
/// (`2: eth0    inet 192.168.1.5/24 brd ... scope global eth0`).
pub fn parse_ip_addr(out: &str) -> Vec<Iface> {
    out.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let _index = words.next()?;
            let name = words.next()?.trim_end_matches(':');
            let name = name.split('@').next()?;
            if words.next()? != "inet" {
                return None;
            }
            let (addr, prefix) = words.next()?.split_once('/')?;
            Some(Iface {
                name: name.to_owned(),
                addr: addr.parse().ok()?,
                prefix: prefix.parse().ok()?,
            })
        })
        .collect()
}

/// An IPv4 network, `network` having its host bits cleared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Subnet {
    pub network: Ipv4Addr,
    pub prefix: u8,
}

fn mask(prefix: u8) -> u32 {
    match prefix {
        0 => 0,
        p => u32::MAX << (32 - u32::from(p.min(32))),
    }
}

impl Subnet {
    pub fn new(addr: Ipv4Addr, prefix: u8) -> Self {
        Self {
            network: Ipv4Addr::from(u32::from(addr) & mask(prefix)),
            prefix,
        }
    }

    /// `192.168.1.0/24` (a bare address is a /32).
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        let (addr, prefix) = text.split_once('/').unwrap_or((text, "32"));
        let addr: Ipv4Addr = addr
            .parse()
            .with_context(|| format!("{text:?} is not an IPv4 subnet"))?;
        let prefix: u8 = prefix
            .parse()
            .with_context(|| format!("{text:?} has no valid prefix length"))?;
        if prefix > 32 {
            bail!("{text:?}: the prefix is longer than 32");
        }
        if prefix < MIN_PREFIX {
            bail!("{text:?} is larger than a /{MIN_PREFIX}: split it up");
        }
        Ok(Self::new(addr, prefix))
    }

    pub fn contains(&self, ip: Ipv4Addr) -> bool {
        u32::from(ip) & mask(self.prefix) == u32::from(self.network)
    }

    /// The addresses to visit: no network or broadcast address (below a /31).
    pub fn hosts(&self) -> Vec<Ipv4Addr> {
        let first = u32::from(self.network);
        let last = first | !mask(self.prefix);
        let (from, to) = if self.prefix >= 31 {
            (first, last)
        } else {
            (first + 1, last - 1)
        };
        (from..=to).map(Ipv4Addr::from).collect()
    }
}

impl std::fmt::Display for Subnet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.network, self.prefix)
    }
}

/// The subnets to scan: those of `ifaces` that are not skipped (a wider one is cut
/// down to the /22 around the host's own address) and the `configured` ones, without
/// duplicates and without subnets inside another. Unusable configured entries come
/// back as messages.
pub fn plan_subnets(ifaces: &[Iface], configured: &[String]) -> (Vec<Subnet>, Vec<String>) {
    let mut all = Vec::new();
    for iface in ifaces {
        let a = iface.addr.octets();
        if skip_iface(&iface.name) || iface.addr.is_loopback() || (a[0] == 169 && a[1] == 254) {
            continue;
        }
        if iface.prefix >= 32 {
            continue;
        }
        all.push(Subnet::new(iface.addr, iface.prefix.max(MIN_PREFIX)));
    }
    let mut problems = Vec::new();
    for text in configured {
        match Subnet::parse(text) {
            Ok(s) => all.push(s),
            Err(err) => problems.push(format!("{err:#}")),
        }
    }
    all.sort_by_key(|s| (s.prefix, s.network));
    let mut kept: Vec<Subnet> = Vec::new();
    for s in all {
        if !kept
            .iter()
            .any(|k| k.prefix <= s.prefix && k.contains(s.network))
        {
            kept.push(s);
        }
    }
    kept.sort();
    (kept, problems)
}

/// Every address to probe: the hosts of `subnets` except this host's own.
pub fn targets(subnets: &[Subnet], own: &[Ipv4Addr]) -> Vec<Ipv4Addr> {
    let mut out: Vec<Ipv4Addr> = subnets
        .iter()
        .flat_map(Subnet::hosts)
        .filter(|ip| !own.contains(ip))
        .collect();
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iface(name: &str, addr: &str, prefix: u8) -> Iface {
        Iface {
            name: name.into(),
            addr: addr.parse().unwrap(),
            prefix,
        }
    }

    #[test]
    fn parses_ip_output() {
        let out = "1: lo    inet 127.0.0.1/8 scope host lo\\       valid_lft forever\n\
                   2: enp3s0    inet 192.168.1.5/24 brd 192.168.1.255 scope global enp3s0\n\
                   7: wlan0    inet 10.0.0.9/16 scope global dynamic wlan0\n\
                   9: veth1@if8    inet 172.17.0.1/16 scope global veth1\n\
                   junk\n";
        let list = parse_ip_addr(out);
        assert_eq!(list.len(), 4);
        assert_eq!(list[1], iface("enp3s0", "192.168.1.5", 24));
        assert_eq!(list[3].name, "veth1");
    }

    #[test]
    fn mesh_and_virtual_interfaces_are_skipped() {
        for name in [
            "nb-home",
            "wt0",
            "tailscale0",
            "docker0",
            "br-3f2a",
            "virbr0",
            "veth12",
            "podman1",
            "lo",
        ] {
            assert!(skip_iface(name), "{name}");
        }
        for name in ["eth0", "enp3s0", "wlan0", "wlp2s0", "bridge0"] {
            assert!(!skip_iface(name), "{name}");
        }
    }

    #[test]
    fn auto_subnets_skip_virtual_and_cap_at_a_22() {
        let ifaces = [
            iface("lo", "127.0.0.1", 8),
            iface("eth0", "192.168.1.5", 24),
            iface("wlan0", "10.20.30.40", 16),
            iface("docker0", "172.17.0.1", 16),
            iface("nb-x", "100.64.1.1", 10),
            iface("eth1", "169.254.3.3", 16),
            iface("ppp0", "10.9.9.9", 32),
        ];
        let (subnets, problems) = plan_subnets(&ifaces, &[]);
        assert!(problems.is_empty());
        let text: Vec<String> = subnets.iter().map(ToString::to_string).collect();
        assert_eq!(text, ["10.20.28.0/22", "192.168.1.0/24"]);
    }

    #[test]
    fn configured_subnets_merge_dedupe_and_report_problems() {
        let ifaces = [iface("eth0", "192.168.1.5", 24)];
        let configured = [
            "192.168.1.0/24".to_owned(),
            "192.168.1.128/25".to_owned(),
            "10.1.0.0/23".to_owned(),
            "10.0.0.0/8".to_owned(),
            "nonsense".to_owned(),
            "172.16.5.7".to_owned(),
        ];
        let (subnets, problems) = plan_subnets(&ifaces, &configured);
        let text: Vec<String> = subnets.iter().map(ToString::to_string).collect();
        assert_eq!(text, ["10.1.0.0/23", "172.16.5.7/32", "192.168.1.0/24"]);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].contains("larger than a /22"));
    }

    #[test]
    fn hosts_skip_network_and_broadcast() {
        let s = Subnet::parse("192.168.1.77/24").unwrap();
        assert_eq!(s.to_string(), "192.168.1.0/24");
        let hosts = s.hosts();
        assert_eq!(hosts.len(), 254);
        assert_eq!(hosts[0].to_string(), "192.168.1.1");
        assert_eq!(hosts[253].to_string(), "192.168.1.254");
        assert_eq!(Subnet::parse("10.0.0.0/22").unwrap().hosts().len(), 1022);
        assert_eq!(Subnet::parse("10.0.0.4/31").unwrap().hosts().len(), 2);
        assert_eq!(Subnet::parse("10.0.0.4").unwrap().hosts().len(), 1);
        assert!(s.contains("192.168.1.200".parse().unwrap()));
        assert!(!s.contains("192.168.2.1".parse().unwrap()));
    }

    #[test]
    fn targets_exclude_own_addresses() {
        let s = [Subnet::parse("192.168.1.0/30").unwrap()];
        let own: Ipv4Addr = "192.168.1.1".parse().unwrap();
        let t = targets(&s, &[own]);
        assert_eq!(t, ["192.168.1.2".parse::<Ipv4Addr>().unwrap()]);
    }
}
