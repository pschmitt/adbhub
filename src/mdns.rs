//! mDNS lookups through `avahi-browse`: the pairing flow waits for a service by
//! name, the network scan lists every service of a type.

use std::time::Duration;

use tokio::process::Command;

/// How long one `avahi-browse` may take.
const BROWSE_TIMEOUT: Duration = Duration::from_secs(3);

pub const ADB_CONNECT: &str = "_adb-tls-connect._tcp";
pub const ADB_PAIRING: &str = "_adb-tls-pairing._tcp";
pub const ADB_TCP: &str = "_adb._tcp";

/// One resolved service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    pub iface: String,
    /// `IPv4` or `IPv6`.
    pub protocol: String,
    pub name: String,
    pub address: String,
    pub port: u16,
}

/// The resolved lines of `avahi-browse -r -p -t` output:
/// `=;iface;IPv4;name;type;domain;host;address;port;txt`.
pub fn parse_browse(text: &str) -> Vec<Service> {
    text.lines()
        .filter(|line| line.starts_with("=;"))
        .filter_map(|line| {
            let cols: Vec<&str> = line.split(';').collect();
            if cols.len() < 9 {
                return None;
            }
            Some(Service {
                iface: cols[1].to_owned(),
                protocol: cols[2].to_owned(),
                name: cols[3].to_owned(),
                address: cols[7].to_owned(),
                port: cols[8].parse().ok()?,
            })
        })
        .collect()
}

/// Every resolved service of `service_type`; nothing when avahi is missing, fails
/// or takes too long.
pub async fn browse(service_type: &str) -> Vec<Service> {
    let run = Command::new("avahi-browse")
        .args(["-r", "-p", "-t", service_type])
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(BROWSE_TIMEOUT, run).await {
        Ok(Ok(out)) if out.status.success() => parse_browse(&String::from_utf8_lossy(&out.stdout)),
        _ => Vec::new(),
    }
}

/// The first service whose name contains `match_name` and whose address is
/// `match_ip`, as `(address, port)`.
pub fn pick(
    services: &[Service],
    match_name: Option<&str>,
    match_ip: Option<&str>,
) -> Option<(String, u16)> {
    services
        .iter()
        .find(|s| {
            match_name.is_none_or(|n| s.name.contains(n))
                && match_ip.is_none_or(|ip| s.address == ip)
        })
        .map(|s| (s.address.clone(), s.port))
}

/// Browse `service_type` and pick one service (see [`pick`]).
pub async fn find(
    service_type: &str,
    match_name: Option<&str>,
    match_ip: Option<&str>,
) -> Option<(String, u16)> {
    pick(&browse(service_type).await, match_name, match_ip)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUT: &str = "\
+;wlan0;IPv4;adb-R5CT-abc;_adb-tls-connect._tcp;local
=;wlan0;IPv4;adb-R5CT-abc;_adb-tls-connect._tcp;local;Pixel.local;192.168.1.9;37123;\"v=1\"
=;wlan0;IPv6;adb-R5CT-abc;_adb-tls-connect._tcp;local;Pixel.local;fe80::1;37123;\"v=1\"
=;wlan0;IPv4;adbhub-1234;_adb-tls-pairing._tcp;local;Pixel.local;192.168.1.9;40111;
=;wlan0;IPv4;broken;_x._tcp;local;h;1.2.3.4;notaport;
=;short
";

    #[test]
    fn parses_resolved_lines_only() {
        let list = parse_browse(OUT);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].name, "adb-R5CT-abc");
        assert_eq!(list[0].address, "192.168.1.9");
        assert_eq!(list[0].port, 37123);
        assert_eq!(list[0].protocol, "IPv4");
        assert_eq!(list[1].protocol, "IPv6");
    }

    #[test]
    fn pick_filters_by_name_and_address() {
        let list = parse_browse(OUT);
        assert_eq!(
            pick(&list, Some("adbhub-"), None),
            Some(("192.168.1.9".into(), 40111))
        );
        assert_eq!(pick(&list, None, Some("fe80::1")).map(|p| p.1), Some(37123));
        assert_eq!(pick(&list, Some("nope"), None), None);
        assert_eq!(pick(&list, None, None).map(|p| p.1), Some(37123));
    }
}
