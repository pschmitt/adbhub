//! The network addresses of devices: what their connect targets resolve to and
//! what the devices report themselves (`ip -o addr`). A network scan matches the
//! addresses it finds against them, so a device configured by hostname, or
//! attached over USB, is still recognised as ours. The same question to a device
//! tells whether it is rooted.
//!
//! Lookups run in the background ([`DeviceRegistry::spawn_address_refresher`] and
//! [`DeviceRegistry::refresh_addresses`]); [`DeviceRegistry::snapshot`] only reads
//! the caches and never waits for DNS or a device.

use std::collections::HashMap;
use std::future::Future;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use tokio::net::lookup_host;

use super::{DeviceRegistry, DeviceView};

/// How long one DNS lookup or one `ip addr` on a device may take.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(3);
/// Re-learn at most this often when something asks in a burst (scans, connects).
pub const FRESH: Duration = Duration::from_secs(300);
/// The periodic refresh of the background task.
const PERIODIC: Duration = Duration::from_secs(900);
/// Addresses a device reported are trusted this long after it was last asked
/// (a phone that left the network keeps its last address for a day).
const DEVICE_TTL: Duration = Duration::from_secs(24 * 3600);
/// Prints `uid=` of adb's shell and `su=1` for every `su` binary. Only looks: running
/// `su` would make the root manager ask on the device.
pub const ROOT_CHECK: &str = r#"echo "uid=$(id -u)"
for f in /system/bin/su /system/xbin/su /sbin/su /product/bin/su /vendor/bin/su /debug_ramdisk/su; do [ -e $f ] && echo "su=1"; done
"#;

/// What [`ROOT_CHECK`] printed: rooted or not, `None` without an answer.
pub fn parse_root_check(out: &str) -> Option<bool> {
    let has = |want: &str| out.lines().any(|l| l.trim() == want);
    if has("uid=0") || has("su=1") {
        return Some(true);
    }
    out.lines()
        .any(|l| l.trim().starts_with("uid="))
        .then_some(false)
}

/// Interfaces whose addresses say nothing about the LAN (mobile data, tunnels).
const SKIPPED_IFACES: &[&str] = &["lo", "rmnet", "ccmni", "v4-", "tun", "dummy", "clat"];

#[derive(Debug, Clone)]
struct Slot {
    at: Instant,
    addrs: Vec<String>,
}

#[derive(Debug, Default)]
struct Inner {
    /// Connect-target hostname -> addresses it resolved to.
    hosts: HashMap<String, Slot>,
    /// Device id -> addresses the device reported.
    devices: HashMap<String, Slot>,
    /// Device id -> rooted, as last seen (kept while the device is offline).
    rooted: HashMap<String, bool>,
}

/// Cache of resolved connect-target hostnames and device-reported addresses.
#[derive(Debug, Default)]
pub struct AddrCache {
    inner: Mutex<Inner>,
}

/// The host part of a `host:port` connect target (also a bare host).
fn target_host(target: &str) -> &str {
    match target.rsplit_once(':') {
        Some((h, p)) if p.parse::<u16>().is_ok() => h,
        _ => target,
    }
    .trim_matches(['[', ']'])
}

fn is_name(host: &str) -> bool {
    !host.is_empty() && host.parse::<IpAddr>().is_err()
}

impl AddrCache {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Every address known for a device: its reported ones and those its connect
    /// targets (hostnames) resolve to. Sorted, without duplicates.
    pub fn for_device(&self, id: &str, targets: &[String]) -> Vec<String> {
        let inner = self.lock();
        let mut out: Vec<String> = inner
            .devices
            .get(id)
            .filter(|s| s.at.elapsed() < DEVICE_TTL)
            .map(|s| s.addrs.clone())
            .unwrap_or_default();
        for host in targets.iter().map(|t| target_host(t)) {
            if let Some(slot) = inner.hosts.get(host) {
                out.extend(slot.addrs.iter().cloned());
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// Remember what `host` resolved to; `None` (the lookup failed) keeps the old
    /// answer but counts as an attempt, so a dead name is not retried in a burst.
    pub fn store_host(&self, host: &str, addrs: Option<Vec<String>>) {
        let mut inner = self.lock();
        let old = inner.hosts.remove(host).map(|s| s.addrs);
        inner.hosts.insert(
            host.to_owned(),
            Slot {
                at: Instant::now(),
                addrs: addrs.or(old).unwrap_or_default(),
            },
        );
    }

    /// Remember what device `id` reported; `None` keeps the old answer.
    pub fn store_device(&self, id: &str, addrs: Option<Vec<String>>) {
        let mut inner = self.lock();
        let old = inner.devices.remove(id).map(|s| s.addrs);
        inner.devices.insert(
            id.to_owned(),
            Slot {
                at: Instant::now(),
                addrs: addrs.or(old).unwrap_or_default(),
            },
        );
    }

    /// Whether device `id` is rooted; `None` until it was asked.
    pub fn rooted(&self, id: &str) -> Option<bool> {
        self.lock().rooted.get(id).copied()
    }

    /// Remember whether device `id` is rooted; true when that is news.
    pub fn store_rooted(&self, id: &str, rooted: bool) -> bool {
        self.lock().rooted.insert(id.to_owned(), rooted) != Some(rooted)
    }

    fn stale_hosts(&self, hosts: Vec<String>, max_age: Duration) -> Vec<String> {
        let inner = self.lock();
        hosts
            .into_iter()
            .filter(|h| inner.hosts.get(h).is_none_or(|s| s.at.elapsed() >= max_age))
            .collect()
    }

    fn device_is_stale(&self, id: &str, max_age: Duration) -> bool {
        self.lock()
            .devices
            .get(id)
            .is_none_or(|s| s.at.elapsed() >= max_age)
    }

    /// Resolve the hostnames among the connect targets of `views` whose answer is
    /// older than `max_age`, with `resolve` (injectable for tests), all at once.
    pub async fn refresh_hosts<F, Fut>(&self, views: &[DeviceView], max_age: Duration, resolve: F)
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Option<Vec<String>>>,
    {
        let mut hosts: Vec<String> = views
            .iter()
            .flat_map(|v| v.connect_targets.iter())
            .map(|t| target_host(t))
            .filter(|h| is_name(h))
            .map(str::to_owned)
            .collect();
        hosts.sort();
        hosts.dedup();
        let stale = self.stale_hosts(hosts, max_age);
        let answers = join_all(stale.into_iter().map(|h| {
            let fut = resolve(h.clone());
            async move { (h, fut.await) }
        }))
        .await;
        for (host, addrs) in answers {
            self.store_host(&host, addrs);
        }
    }
}

/// DNS: every address of `host`, `None` when the lookup fails or times out.
pub async fn lookup(host: String) -> Option<Vec<String>> {
    let found = tokio::time::timeout(LOOKUP_TIMEOUT, lookup_host((host.as_str(), 0)))
        .await
        .ok()?
        .ok()?;
    Some(found.map(|a| a.ip().to_string()).collect())
}

/// The addresses of a device's own interfaces from `ip -o addr`: global IPv4 and
/// IPv6 addresses, no loopback, link-local or mobile-data interfaces.
pub fn parse_device_addresses(out: &str) -> Vec<String> {
    let mut addrs = Vec::new();
    for line in out.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let [_, iface, family, addr, ..] = words[..] else {
            continue;
        };
        let iface = iface.trim_end_matches(':').split('@').next().unwrap_or("");
        if !matches!(family, "inet" | "inet6")
            || SKIPPED_IFACES.iter().any(|p| iface.starts_with(p))
        {
            continue;
        }
        let Some(ip) = addr
            .split('/')
            .next()
            .and_then(|a| a.parse::<IpAddr>().ok())
        else {
            continue;
        };
        let local = match ip {
            IpAddr::V4(v4) => v4.is_loopback() || v4.is_link_local() || v4.is_unspecified(),
            IpAddr::V6(v6) => {
                v6.is_loopback() || v6.is_unspecified() || (v6.segments()[0] & 0xffc0) == 0xfe80
            }
        };
        if !local {
            addrs.push(ip.to_string());
        }
    }
    addrs.sort();
    addrs.dedup();
    addrs
}

impl DeviceRegistry {
    /// Learn the addresses of the devices: resolve their connect-target hostnames
    /// and ask every online device for its own (locally or through its cluster
    /// node). Answers younger than `max_age` are kept, so calling this often is
    /// cheap.
    pub async fn refresh_addresses(&self, max_age: Duration) {
        let views = self.snapshot().await;
        self.addrs.refresh_hosts(&views, max_age, lookup).await;
        let asks = views
            .iter()
            .filter(|v| v.online && v.state == "device")
            .filter(|v| self.addrs.device_is_stale(&v.id, max_age))
            .map(|v| async move {
                let (addrs, rooted) = self.ask_device(&v.id).await.unzip();
                self.addrs.store_device(&v.id, addrs);
                rooted
                    .flatten()
                    .is_some_and(|r| self.addrs.store_rooted(&v.id, r))
            });
        if join_all(asks).await.contains(&true) {
            // The device list shows it.
            let views = self.snapshot().await;
            let _ = self.events.send(views);
        }
    }

    /// The addresses of device `id` and whether it is rooted; `None` when it cannot
    /// be asked.
    async fn ask_device(&self, id: &str) -> Option<(Vec<String>, Option<bool>)> {
        let dev = self.resolve(id).await.ok()?;
        let out = tokio::time::timeout(
            LOOKUP_TIMEOUT,
            self.adb_for(&dev)
                .shell(&dev.serial, &format!("{ROOT_CHECK}ip -o addr 2>/dev/null")),
        )
        .await
        .ok()?
        .ok()?;
        Some((parse_device_addresses(&out), parse_root_check(&out)))
    }

    /// Keep the address caches current in the background: after the device list
    /// changes (a device connected) and every few minutes otherwise.
    pub fn spawn_address_refresher(self: &Arc<Self>) {
        let reg = Arc::clone(self);
        let mut events = self.subscribe();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(PERIODIC);
            loop {
                tokio::select! {
                    _ = tick.tick() => {}
                    res = events.recv() => {
                        if matches!(res, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                            return;
                        }
                        // A burst of changes (a device coming up) is one refresh.
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        while events.try_recv().is_ok() {}
                    }
                }
                reg.refresh_addresses(FRESH).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_hosts_drop_the_port() {
        assert_eq!(target_host("phone.lan:5555"), "phone.lan");
        assert_eq!(target_host("phone.lan"), "phone.lan");
        assert_eq!(target_host("192.0.2.5:5555"), "192.0.2.5");
        assert!(is_name("phone.lan") && !is_name("192.0.2.5") && !is_name("2001:db8::1"));
    }

    #[test]
    fn device_addresses_skip_loopback_link_local_and_mobile_data() {
        let out = "\
1: lo    inet 127.0.0.1/8 scope host lo
2: wlan0    inet 192.0.2.50/24 brd 192.0.2.255 scope global wlan0
2: wlan0    inet6 2001:db8::50/64 scope global dynamic
2: wlan0    inet6 fe80::1/64 scope link
3: rmnet_data1    inet 10.77.0.2/30 scope global rmnet_data1
4: dummy0    inet6 fe80::2/64 scope link
";
        assert_eq!(parse_device_addresses(out), ["192.0.2.50", "2001:db8::50"]);
        assert!(parse_device_addresses("").is_empty());
    }

    #[test]
    fn root_is_adbd_as_root_or_an_su_binary() {
        assert_eq!(parse_root_check("uid=0\n"), Some(true));
        assert_eq!(parse_root_check("uid=2000\r\nsu=1\r\n"), Some(true));
        assert_eq!(
            parse_root_check("uid=2000\n2: wlan0    inet 192.0.2.50/24 scope global wlan0\n"),
            Some(false)
        );
        assert_eq!(parse_root_check("sh: id: not found\n"), None);
        assert!(parse_device_addresses("uid=2000\nsu=1\n").is_empty());
    }

    #[test]
    fn root_is_remembered_and_only_a_change_is_news() {
        let cache = AddrCache::default();
        assert_eq!(cache.rooted("px5"), None);
        assert!(cache.store_rooted("px5", true));
        assert!(!cache.store_rooted("px5", true));
        assert_eq!(cache.rooted("px5"), Some(true));
        assert!(cache.store_rooted("px5", false));
    }

    #[tokio::test]
    async fn hostnames_are_resolved_once_and_kept_when_a_lookup_fails() {
        let cache = AddrCache::default();
        let mut v = crate::render::tests::view("px5", "device", Some("tcp"), None);
        v.connect_targets = vec!["phone.example:5555".into(), "192.0.2.9:5555".into()];
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let ok = |h: String| {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async move { (h == "phone.example").then(|| vec!["192.0.2.7".to_owned()]) }
        };
        cache.refresh_hosts(&[v.clone()], FRESH, ok).await;
        cache.refresh_hosts(&[v.clone()], FRESH, ok).await;
        // Only the name is looked up, and only while the answer is stale.
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(cache.for_device("px5", &v.connect_targets), ["192.0.2.7"]);
        cache
            .refresh_hosts(&[v.clone()], Duration::ZERO, |_| async { None })
            .await;
        assert_eq!(cache.for_device("px5", &v.connect_targets), ["192.0.2.7"]);
    }

    #[test]
    fn device_reported_addresses_join_the_resolved_ones() {
        let cache = AddrCache::default();
        cache.store_device("usbphone", Some(vec!["192.0.2.60".into()]));
        cache.store_host("phone.example", Some(vec!["192.0.2.7".into()]));
        assert_eq!(cache.for_device("usbphone", &[]), ["192.0.2.60"]);
        assert_eq!(
            cache.for_device("usbphone", &["phone.example:5555".into()]),
            ["192.0.2.60", "192.0.2.7"]
        );
        assert!(cache.for_device("other", &[]).is_empty());
    }
}
