//! Telling devices apart beyond the banner: the MAC address from the scanning
//! host's neighbour table, who made it (an OUI database), and the name the
//! address reverse-resolves to.
//!
//! The neighbour table only has hosts on the scanning host's own L2 segment: a
//! routed device has no MAC here and the fields stay empty. The OUI database is
//! never fetched: the Nix wrapper points `ADBHUB_OUI_FILE` at nmap's
//! `nmap-mac-prefixes` (lines of `XXXXXX Vendor`); without it only randomized
//! MACs are recognised.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::process::Command;

use super::model::Found;

/// What the vendor field says for a locally administered MAC.
pub const RANDOMIZED: &str = "randomized MAC";
/// The environment variable naming the OUI file.
pub const OUI_ENV: &str = "ADBHUB_OUI_FILE";

/// A MAC address.
pub type Mac = [u8; 6];

/// `aa:bb:cc:dd:ee:ff`.
pub fn format_mac(mac: Mac) -> String {
    mac.map(|b| format!("{b:02x}")).join(":")
}

/// Read a MAC in `aa:bb:cc:dd:ee:ff` form; `None` for the all-zero (incomplete) one.
pub fn parse_mac(text: &str) -> Option<Mac> {
    let mut mac = [0u8; 6];
    let mut parts = text.trim().split(':');
    for byte in &mut mac {
        let p = parts.next()?;
        if p.len() != 2 {
            return None;
        }
        *byte = u8::from_str_radix(p, 16).ok()?;
    }
    (parts.next().is_none() && mac != [0; 6]).then_some(mac)
}

/// Whether the MAC is locally administered (bit 0x02 of the first octet): what
/// phones use for per-network private addresses.
pub fn is_randomized(mac: Mac) -> bool {
    mac[0] & 0x02 != 0
}

/// The completed entries of `/proc/net/arp`.
pub fn parse_arp(text: &str) -> HashMap<Ipv4Addr, Mac> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let cols: Vec<&str> = line.split_whitespace().collect();
            // IP address, HW type, Flags, HW address, Mask, Device.
            let (ip, flags, mac) = (cols.first()?, cols.get(2)?, cols.get(3)?);
            // 0x2: complete.
            let flags = u32::from_str_radix(flags.trim_start_matches("0x"), 16).ok()?;
            (flags & 0x2 != 0).then_some(())?;
            Some((ip.parse().ok()?, parse_mac(mac)?))
        })
        .collect()
}

/// This host's neighbour table (empty when it cannot be read).
pub fn read_neighbours() -> HashMap<Ipv4Addr, Mac> {
    std::fs::read_to_string("/proc/net/arp")
        .map(|t| parse_arp(&t))
        .unwrap_or_default()
}

/// OUI prefix -> vendor.
#[derive(Debug, Default)]
pub struct Oui(HashMap<[u8; 3], String>);

impl Oui {
    /// Parse `XXXXXX Vendor` lines (`#` comments and blank lines are skipped).
    pub fn parse(text: &str) -> Self {
        let map = text
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|line| {
                let (prefix, vendor) = line.split_once(char::is_whitespace)?;
                let vendor = vendor.trim();
                if prefix.len() != 6 || vendor.is_empty() {
                    return None;
                }
                let n = u32::from_str_radix(prefix, 16).ok()?;
                Some((
                    [(n >> 16) as u8, (n >> 8) as u8, n as u8],
                    vendor.to_owned(),
                ))
            })
            .collect();
        Self(map)
    }

    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .map(|t| Self::parse(&t))
            .unwrap_or_default()
    }

    pub fn vendor(&self, mac: Mac) -> Option<&str> {
        self.0.get(&[mac[0], mac[1], mac[2]]).map(String::as_str)
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The database `ADBHUB_OUI_FILE` names, loaded once (empty when unset).
fn oui() -> &'static Oui {
    static DB: OnceLock<Oui> = OnceLock::new();
    DB.get_or_init(|| {
        std::env::var_os(OUI_ENV)
            .map(|p| Oui::load(Path::new(&p)))
            .unwrap_or_default()
    })
}

/// Set the MAC fields of `found` from `mac`: the vendor, or "randomized MAC".
pub fn apply_mac(found: &mut Found, mac: Mac, db: &Oui) {
    found.mac = Some(format_mac(mac));
    found.mac_random = is_randomized(mac);
    found.vendor = if found.mac_random {
        Some(RANDOMIZED.to_owned())
    } else {
        db.vendor(mac).map(str::to_owned)
    };
}

/// The first name of a `getent hosts` answer (`192.0.2.5  name.lan alias`).
pub fn parse_getent(text: &str) -> Option<String> {
    let name = text.split_whitespace().nth(1)?.trim_end_matches('.');
    (!name.is_empty() && name.parse::<Ipv4Addr>().is_err()).then(|| name.to_owned())
}

const PTR_TTL: Duration = Duration::from_secs(3600);
const PTR_TIMEOUT: Duration = Duration::from_millis(1500);

type PtrCache = Mutex<HashMap<Ipv4Addr, (Instant, Option<String>)>>;

fn ptr_cache() -> &'static PtrCache {
    static CACHE: OnceLock<PtrCache> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

/// Reverse-resolve `ip` (the system resolver through `getent`, with a timeout;
/// answers, and failures, are cached for an hour).
pub async fn reverse_dns(ip: Ipv4Addr) -> Option<String> {
    if let Some((at, name)) = ptr_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&ip)
        && at.elapsed() < PTR_TTL
    {
        return name.clone();
    }
    let lookup = Command::new("getent")
        .args(["hosts", &ip.to_string()])
        .kill_on_drop(true)
        .output();
    let name = match tokio::time::timeout(PTR_TIMEOUT, lookup).await {
        Ok(Ok(out)) if out.status.success() => parse_getent(&String::from_utf8_lossy(&out.stdout)),
        _ => None,
    };
    ptr_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(ip, (Instant::now(), name.clone()));
    name
}

/// Fill in MAC, vendor and reverse-DNS name of every result.
pub async fn enrich(found: &mut [Found]) {
    let neighbours = read_neighbours();
    let names = futures_util::future::join_all(found.iter().map(|f| async {
        match f.ip.parse::<Ipv4Addr>() {
            Ok(ip) => reverse_dns(ip).await,
            Err(_) => None,
        }
    }))
    .await;
    for (f, name) in found.iter_mut().zip(names) {
        if let Some(mac) =
            f.ip.parse::<Ipv4Addr>()
                .ok()
                .and_then(|ip| neighbours.get(&ip))
        {
            apply_mac(f, *mac, oui());
        }
        if f.hostname.is_none() {
            f.hostname = name;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::model::{ScanState, Source};

    const ARP: &str = "\
IP address       HW type     Flags       HW address            Mask     Device
192.0.2.7        0x1         0x2         00:00:5e:00:53:01     *        eth0
192.0.2.8        0x1         0x0         00:00:00:00:00:00     *        eth0
192.0.2.9        0x1         0x2         02:00:5e:00:53:02     *        eth0
";

    #[test]
    fn arp_keeps_complete_entries() {
        let t = parse_arp(ARP);
        assert_eq!(t.len(), 2);
        assert_eq!(
            t[&"192.0.2.7".parse::<Ipv4Addr>().unwrap()],
            [0x00, 0x00, 0x5e, 0x00, 0x53, 0x01]
        );
        assert!(!t.contains_key(&"192.0.2.8".parse::<Ipv4Addr>().unwrap()));
    }

    #[test]
    fn oui_files_parse_and_look_up() {
        let db = Oui::parse("# comment\n00005E Example Corp\n\nBAD x\n020000\n");
        assert_eq!(db.vendor([0x00, 0x00, 0x5e, 1, 2, 3]), Some("Example Corp"));
        assert_eq!(db.vendor([9, 9, 9, 1, 2, 3]), None);
        assert!(!db.is_empty());
        assert!(Oui::default().is_empty());
    }

    #[test]
    fn macs_are_formatted_and_randomization_detected() {
        assert_eq!(
            parse_mac("00:00:5E:00:53:01"),
            Some([0, 0, 0x5e, 0, 0x53, 1])
        );
        assert_eq!(parse_mac("00:00:00:00:00:00"), None);
        assert_eq!(parse_mac("00:00:5e"), None);
        assert_eq!(format_mac([0, 0, 0x5e, 0, 0x53, 1]), "00:00:5e:00:53:01");
        assert!(is_randomized([0x02, 0, 0x5e, 0, 0, 1]));
        assert!(is_randomized([0xda, 0, 0, 0, 0, 1]));
        assert!(!is_randomized([0x00, 0, 0x5e, 0, 0, 1]));
    }

    #[test]
    fn apply_mac_sets_vendor_or_the_randomized_label() {
        let db = Oui::parse("00005E Example Corp\n");
        let new = || {
            Found::new(
                "192.0.2.7".parse().unwrap(),
                5555,
                Source::Probe,
                ScanState::Connectable,
            )
        };
        let mut f = new();
        apply_mac(&mut f, [0, 0, 0x5e, 0, 0x53, 1], &db);
        assert_eq!(f.mac.as_deref(), Some("00:00:5e:00:53:01"));
        assert_eq!(f.vendor.as_deref(), Some("Example Corp"));
        assert!(!f.mac_random);
        let mut f = new();
        apply_mac(&mut f, [0x02, 0, 0x5e, 0, 0x53, 2], &db);
        assert_eq!(f.vendor.as_deref(), Some(RANDOMIZED));
        assert!(f.mac_random);
        // No database, no vendor, but the MAC stays.
        let mut f = new();
        apply_mac(&mut f, [0, 0, 0x5e, 0, 0x53, 1], &Oui::default());
        assert_eq!(f.vendor, None);
        assert!(f.mac.is_some());
    }

    #[test]
    fn getent_answers_give_the_first_name() {
        assert_eq!(
            parse_getent("192.0.2.5       tv.lan tv\n").as_deref(),
            Some("tv.lan")
        );
        assert_eq!(parse_getent("192.0.2.5  192.0.2.5\n"), None);
        assert_eq!(parse_getent(""), None);
    }
}
