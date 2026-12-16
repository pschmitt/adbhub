//! One scan of this host's networks: mDNS plus a handshake probe of the ports.

use std::net::Ipv4Addr;

use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use super::adbauth;
use super::identify;
use super::model::{Found, ScanState, Source, merge, serial_of_mdns_name};
use super::net::{self, Iface};
use super::probe;
use crate::config::ScanConfig;
use crate::mdns::{self, Service};

/// Probes in flight at once for a scan somebody waits for, and for a background one.
pub const MANUAL_CONCURRENCY: usize = 128;
pub const BACKGROUND_CONCURRENCY: usize = 32;

/// What one scan was asked to do; empty lists mean the configured defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanOpts {
    /// Scan exactly these subnets instead of the interfaces' and `scan.subnets`.
    #[serde(default)]
    pub subnets: Vec<String>,
    /// Probe these ports instead of `scan.ports`.
    #[serde(default)]
    pub ports: Vec<u16>,
}

/// A scan's outcome, as the cluster channel and the API carry it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanReply {
    #[serde(default)]
    pub found: Vec<Found>,
    /// Configured subnets that could not be used.
    #[serde(default)]
    pub problems: Vec<String>,
    /// Set when the scan could not run.
    #[serde(default)]
    pub error: Option<String>,
}

impl ScanReply {
    pub fn failed(error: impl std::fmt::Display) -> Self {
        Self {
            error: Some(error.to_string()),
            ..Self::default()
        }
    }
}

/// How far a scan is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    /// `mdns`, `probe` or `done`.
    pub phase: String,
    pub done: usize,
    pub total: usize,
    pub found: usize,
}

/// Everything mDNS knows about ADB devices, as results (IPv4 only).
pub fn found_from_mdns(source: Source, services: &[Service]) -> Vec<Found> {
    let state = match source {
        Source::MdnsPairing => ScanState::NeedsPairing,
        Source::MdnsAdb | Source::Probe => ScanState::Advertised,
        Source::MdnsConnect => ScanState::WirelessDebugging,
    };
    services
        .iter()
        .filter(|s| s.protocol == "IPv4")
        .filter_map(|s| {
            let ip: Ipv4Addr = s.address.parse().ok()?;
            let mut f = Found::new(ip, s.port, source, state);
            f.serial = serial_of_mdns_name(&s.name);
            f.name = Some(s.name.clone());
            f.tls = source != Source::MdnsAdb;
            Some(f)
        })
        .collect()
}

/// The classic adb-over-TCP port, probed on every host mDNS found.
pub const CLASSIC_PORT: u16 = 5555;

/// What to probe in addition to the sweep, learned from mDNS: the address and port of
/// every plain `_adb._tcp` service, and the classic port on every host mDNS found at
/// all. Targets the sweep already covers (`swept` hosts with `ports`) and this host's
/// own addresses are left out. The pairing and TLS ports are not probed: a plain
/// handshake cannot verify them.
pub fn extra_targets(
    mdns: &[Found],
    swept: &std::collections::HashSet<Ipv4Addr>,
    ports: &[u16],
    own: &[Ipv4Addr],
) -> Vec<(Ipv4Addr, u16)> {
    let mut out = std::collections::BTreeSet::new();
    for f in mdns {
        let Ok(ip) = f.ip.parse::<Ipv4Addr>() else {
            continue;
        };
        if own.contains(&ip) {
            continue;
        }
        let mut wanted = vec![CLASSIC_PORT];
        if f.sources.contains(&Source::MdnsAdb) {
            wanted.push(f.port);
        }
        for port in wanted {
            if !(swept.contains(&ip) && ports.contains(&port)) {
                out.insert((ip, port));
            }
        }
    }
    out.into_iter().collect()
}

/// The IPv4 addresses of this host (`ip -4 -o addr show`).
pub async fn local_ifaces() -> Result<Vec<Iface>> {
    let out = Command::new("ip")
        .args(["-4", "-o", "addr", "show"])
        .output()
        .await
        .context("running `ip` to list the network interfaces")?;
    if !out.status.success() {
        bail!(
            "`ip addr` failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(net::parse_ip_addr(&String::from_utf8_lossy(&out.stdout)))
}

/// Runs scans; only one at a time.
pub struct Scanner {
    cfg: ScanConfig,
    running: tokio::sync::Mutex<()>,
}

impl Scanner {
    pub fn new(cfg: ScanConfig) -> Self {
        Self {
            cfg,
            running: tokio::sync::Mutex::new(()),
        }
    }

    /// Whether a scan is running.
    pub fn busy(&self) -> bool {
        self.running.try_lock().is_err()
    }

    /// The subnets and ports `opts` resolves to, and the unusable entries.
    pub fn plan(
        &self,
        ifaces: &[Iface],
        opts: &ScanOpts,
    ) -> (Vec<net::Subnet>, Vec<u16>, Vec<String>) {
        let (subnets, problems) = if opts.subnets.is_empty() {
            net::plan_subnets(ifaces, &self.cfg.subnets)
        } else {
            net::plan_subnets(&[], &opts.subnets)
        };
        let ports = if opts.ports.is_empty() {
            self.cfg.ports.clone()
        } else {
            opts.ports.clone()
        };
        (subnets, ports, problems)
    }

    /// Scan with `concurrency` probes at a time, reporting progress as it goes.
    /// Fails at once when a scan is already running.
    pub async fn run(
        &self,
        opts: &ScanOpts,
        concurrency: usize,
        progress: &(dyn Fn(Progress) + Send + Sync),
    ) -> Result<ScanReply> {
        let Ok(_guard) = self.running.try_lock() else {
            bail!("a scan is already running on this host");
        };
        let explicit = !opts.subnets.is_empty();
        let ifaces = match local_ifaces().await {
            Ok(list) => list,
            Err(err) if explicit => {
                tracing::debug!("{err:#}");
                Vec::new()
            }
            Err(err) => return Err(err),
        };
        let (subnets, ports, problems) = self.plan(&ifaces, opts);
        let own: Vec<Ipv4Addr> = ifaces.iter().map(|i| i.addr).collect();
        let hosts = net::targets(&subnets, &own);
        let total = hosts.len() * ports.len();
        let found_count = std::sync::atomic::AtomicUsize::new(0);
        let report = |phase: &str, done: usize| {
            progress(Progress {
                phase: phase.to_owned(),
                done,
                total,
                found: found_count.load(std::sync::atomic::Ordering::Relaxed),
            });
        };
        report("mdns", 0);

        let browse = async {
            let (connect, pairing, plain) = tokio::join!(
                mdns::browse(mdns::ADB_CONNECT),
                mdns::browse(mdns::ADB_PAIRING),
                mdns::browse(mdns::ADB_TCP)
            );
            let mut all = found_from_mdns(Source::MdnsConnect, &connect);
            all.extend(found_from_mdns(Source::MdnsPairing, &pairing));
            all.extend(found_from_mdns(Source::MdnsAdb, &plain));
            found_count.fetch_add(all.len(), std::sync::atomic::Ordering::Relaxed);
            all
        };
        // The adb key of the user running adbhub answers AUTH tokens (signature only).
        let keys = std::sync::Arc::new(adbauth::load_keys());
        let sweep = async {
            let pairs: Vec<(Ipv4Addr, u16)> = hosts
                .iter()
                .flat_map(|ip| ports.iter().map(move |p| (*ip, *p)))
                .collect();
            let mut results = futures_util::stream::iter(pairs)
                .map(|(ip, port)| {
                    let keys = keys.clone();
                    async move { probe::probe(ip, port, &keys).await }
                })
                .buffer_unordered(concurrency.max(1));
            let mut found = Vec::new();
            let mut done = 0;
            while let Some(hit) = results.next().await {
                done += 1;
                if let Some(f) = hit {
                    found_count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    found.push(f);
                }
                if done % 64 == 0 {
                    report("probe", done);
                }
            }
            found
        };
        let (mdns_found, probed) = tokio::join!(browse, sweep);
        // Devices mDNS found outside the swept subnets still get a real handshake.
        let swept: std::collections::HashSet<Ipv4Addr> = hosts.iter().copied().collect();
        let extra = extra_targets(&mdns_found, &swept, &ports, &own);
        let targeted: Vec<Found> = futures_util::stream::iter(extra)
            .map(|(ip, port)| {
                let keys = keys.clone();
                async move { probe::probe(ip, port, &keys).await }
            })
            .buffer_unordered(concurrency.max(1))
            .filter_map(|hit| async move { hit })
            .collect()
            .await;
        let mut found = merge([mdns_found, probed, targeted]);
        // MAC, vendor and reverse-DNS name, from this host's own view of the network.
        identify::enrich(&mut found).await;
        found_count.store(found.len(), std::sync::atomic::Ordering::Relaxed);
        report("done", total);
        Ok(ScanReply {
            found,
            problems,
            error: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mdns::parse_browse;

    fn scanner(subnets: &[&str], ports: &[u16]) -> Scanner {
        Scanner::new(ScanConfig {
            enable: true,
            subnets: subnets.iter().map(|s| (*s).to_owned()).collect(),
            ports: ports.to_vec(),
            interval: None,
        })
    }

    #[test]
    fn mdns_results_carry_state_serial_and_tls() {
        let services = parse_browse(
            "=;wlan0;IPv4;adb-R5CT-abc;_adb-tls-connect._tcp;local;P.local;192.168.1.9;37123;\n\
             =;wlan0;IPv6;adb-R5CT-abc;_adb-tls-connect._tcp;local;P.local;fe80::1;37123;\n",
        );
        let found = found_from_mdns(Source::MdnsConnect, &services);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].target(), "192.168.1.9:37123");
        assert_eq!(found[0].serial.as_deref(), Some("R5CT"));
        assert!(found[0].tls);
        assert_eq!(found[0].state, ScanState::WirelessDebugging);
        let pairing = found_from_mdns(Source::MdnsPairing, &services);
        assert_eq!(pairing[0].state, ScanState::NeedsPairing);
        let plain = found_from_mdns(Source::MdnsAdb, &services);
        assert!(!plain[0].tls);
        assert_eq!(plain[0].state, ScanState::Advertised);
    }

    #[test]
    fn mdns_finds_are_probed_even_outside_the_swept_subnets() {
        let mk =
            |ip: &str, port, source, state| Found::new(ip.parse().unwrap(), port, source, state);
        let mdns = vec![
            // plain adb on a random port, host outside the sweep
            mk("198.51.100.7", 6000, Source::MdnsAdb, ScanState::Advertised),
            // TLS endpoint on the same host: only the classic port is tried
            mk(
                "198.51.100.7",
                40001,
                Source::MdnsConnect,
                ScanState::WirelessDebugging,
            ),
            // pairing port: never probed, host gets the classic port
            mk(
                "198.51.100.8",
                41000,
                Source::MdnsPairing,
                ScanState::NeedsPairing,
            ),
            // inside the sweep with the classic port: already covered
            mk("192.0.2.5", 5555, Source::MdnsAdb, ScanState::Advertised),
            // this host
            mk("192.0.2.1", 5555, Source::MdnsAdb, ScanState::Advertised),
        ];
        let swept: std::collections::HashSet<Ipv4Addr> =
            ["192.0.2.5".parse().unwrap()].into_iter().collect();
        let own: Vec<Ipv4Addr> = vec!["192.0.2.1".parse().unwrap()];
        let got = extra_targets(&mdns, &swept, &[5555], &own);
        let text: Vec<String> = got.iter().map(|(ip, p)| format!("{ip}:{p}")).collect();
        assert_eq!(
            text,
            [
                "198.51.100.7:5555",
                "198.51.100.7:6000",
                "198.51.100.8:5555"
            ]
        );
        // A swept host whose mDNS port is not among the swept ports is probed too.
        let odd = vec![mk(
            "192.0.2.5",
            6001,
            Source::MdnsAdb,
            ScanState::Advertised,
        )];
        let got = extra_targets(&odd, &swept, &[5555], &own);
        assert_eq!(got, [("192.0.2.5".parse().unwrap(), 6001)]);
    }

    #[test]
    fn plan_prefers_explicit_options_over_defaults() {
        let s = scanner(&["10.9.0.0/24"], &[5555]);
        let ifaces = [Iface {
            name: "eth0".into(),
            addr: "192.168.1.5".parse().unwrap(),
            prefix: 24,
        }];
        let (subnets, ports, problems) = s.plan(&ifaces, &ScanOpts::default());
        let text: Vec<String> = subnets.iter().map(ToString::to_string).collect();
        assert_eq!(text, ["10.9.0.0/24", "192.168.1.0/24"]);
        assert_eq!(ports, [5555]);
        assert!(problems.is_empty());
        let opts = ScanOpts {
            subnets: vec!["172.16.0.0/24".into(), "bogus".into()],
            ports: vec![5556, 5557],
        };
        let (subnets, ports, problems) = s.plan(&ifaces, &opts);
        assert_eq!(subnets.len(), 1);
        assert_eq!(ports, [5556, 5557]);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn opts_and_reply_round_trip_as_json() {
        let opts: ScanOpts = serde_json::from_str("{}").unwrap();
        assert_eq!(opts, ScanOpts::default());
        let reply = ScanReply::failed("nope");
        let back: ScanReply =
            serde_json::from_str(&serde_json::to_string(&reply).unwrap()).unwrap();
        assert_eq!(back.error.as_deref(), Some("nope"));
        assert!(!serde_json::to_string(&reply).unwrap().contains('\n'));
    }

    #[tokio::test]
    async fn only_one_scan_runs_at_a_time() {
        let s = scanner(&[], &[5555]);
        let guard = s.running.lock().await;
        assert!(s.busy());
        let err = s.run(&ScanOpts::default(), 4, &|_| {}).await.unwrap_err();
        assert!(err.to_string().contains("already running"));
        drop(guard);
        assert!(!s.busy());
    }

    #[tokio::test]
    async fn scans_an_explicit_loopback_subnet_without_the_network() {
        // A fake ADB device on loopback: only 127.0.0.0/30 is visited.
        let listener = tokio::net::TcpListener::bind("127.0.0.2:0").await;
        let Ok(listener) = listener else {
            return; // no 127.0.0.2 on this platform
        };
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut buf = [0u8; 64];
                    let _ = s.read(&mut buf).await;
                    let payload = b"device::ro.product.model=Fake;";
                    let mut out = Vec::new();
                    for w in [
                        crate::scan::banner::A_CNXN,
                        1,
                        2,
                        payload.len() as u32,
                        0,
                        crate::scan::banner::A_CNXN ^ 0xffff_ffff,
                    ] {
                        out.extend_from_slice(&w.to_le_bytes());
                    }
                    out.extend_from_slice(payload);
                    let _ = s.write_all(&out).await;
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                });
            }
        });
        let s = scanner(&[], &[5555]);
        let opts = ScanOpts {
            subnets: vec!["127.0.0.0/30".into()],
            ports: vec![port],
        };
        let reply = s.run(&opts, 8, &|_| {}).await.unwrap();
        assert!(reply.error.is_none());
        let hit = reply.found.iter().find(|f| f.ip == "127.0.0.2");
        assert_eq!(hit.and_then(|f| f.model.as_deref()), Some("Fake"));
    }
}
