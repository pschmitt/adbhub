//! USB transport self-healing.
//!
//! A device can be online over Wi-Fi ADB while the host's adb server lost (or
//! never created) its USB transport even though the cable is plugged in. When
//! that persists we restart `adbd` on rooted devices, which makes it
//! re-enumerate; without root we only report it.

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use tokio::time::timeout;
use tracing::{debug, info, warn};

use crate::adb::{AdbClient, AdbDevice};
use crate::config::DeviceConfig;

/// Seconds between checks.
const CHECK_INTERVAL: Duration = Duration::from_secs(60);
/// Consecutive stuck checks required before acting (avoids acting while plugging in).
const REQUIRED_CONSECUTIVE: u32 = 2;
/// Minimum time between two recovery actions for one device.
const ACTION_COOLDOWN: Duration = Duration::from_secs(10 * 60);
/// How long a negative root probe is trusted.
const ROOT_RECHECK: Duration = Duration::from_secs(30 * 60);
const SHELL_TIMEOUT: Duration = Duration::from_secs(15);

/// Configured device ids currently diagnosed as "USB attached, no USB transport".
static STUCK: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

/// Whether the device `id` is currently flagged as having a stuck USB transport.
pub fn is_usb_stuck(id: &str) -> bool {
    STUCK.lock().map(|s| s.contains(id)).unwrap_or(false)
}

fn set_stuck(id: &str, stuck: bool) {
    if let Ok(mut set) = STUCK.lock() {
        if stuck {
            set.insert(id.to_owned());
        } else {
            set.remove(id);
        }
    }
}

/// What the device says about its USB port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbReading {
    /// Connected to a USB host.
    Host,
    /// Not connected to a USB host.
    NoHost,
    /// Could not tell.
    Unknown,
}

/// What to do about a stuck USB transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealAction {
    Nothing,
    /// Restart adbd (root required).
    RestartAdbd,
    /// Cannot fix it ourselves: warn.
    Warn,
}

/// Shell snippet whose output [`parse_usb_reading`] understands.
pub const PROBE_CMD: &str = "echo online=$(cat /sys/class/power_supply/usb/online 2>/dev/null); \
dumpsys usb 2>/dev/null | grep -iE '(^|[ ,{])m?connected=(true|false)' | head -n 8";

/// Parse the output of [`PROBE_CMD`].
///
/// `dumpsys usb` (data connection to a host) wins over the power supply's
/// `online` flag, which is also set by plain wall chargers. Anything
/// unrecognised yields [`UsbReading::Unknown`].
pub fn parse_usb_reading(out: &str) -> UsbReading {
    let mut dumpsys: Option<bool> = None;
    let mut online: Option<bool> = None;
    for line in out.lines().map(str::trim) {
        if let Some(v) = line.strip_prefix("online=") {
            match v.trim() {
                "1" => online = Some(true),
                "0" => online = Some(false),
                _ => {}
            }
            continue;
        }
        let lower = line.to_ascii_lowercase();
        for part in lower.split([',', ' ', '{', '}']) {
            if let Some(v) = part
                .strip_prefix("mconnected=")
                .or_else(|| part.strip_prefix("connected="))
            {
                match v {
                    "true" => dumpsys = Some(true),
                    "false" => dumpsys = dumpsys.or(Some(false)),
                    _ => {}
                }
            }
        }
    }
    match dumpsys.or(online) {
        Some(true) => UsbReading::Host,
        Some(false) => UsbReading::NoHost,
        None => UsbReading::Unknown,
    }
}

/// Does a root probe (`su -c id`) output show uid 0?
pub fn parse_root(out: &str) -> bool {
    out.contains("uid=0")
}

/// The stuck condition for a single check.
pub fn is_stuck(has_network: bool, has_usb: bool, reading: UsbReading) -> bool {
    has_network && !has_usb && reading == UsbReading::Host
}

/// Decide what to do. `consecutive` counts consecutive stuck checks
/// (including this one); `since_last_action` is the time since the last
/// recovery attempt, if any.
pub fn decide(
    stuck: bool,
    consecutive: u32,
    since_last_action: Option<Duration>,
    root: bool,
) -> HealAction {
    if !stuck || consecutive < REQUIRED_CONSECUTIVE {
        return HealAction::Nothing;
    }
    if !root {
        return HealAction::Warn;
    }
    match since_last_action {
        Some(d) if d < ACTION_COOLDOWN => HealAction::Nothing,
        _ => HealAction::RestartAdbd,
    }
}

/// Run the self-heal loop for one configured device.
pub fn spawn(name: String, cfg: DeviceConfig, adb: AdbClient, own_proxy_ports: Vec<u16>) {
    tokio::spawn(async move {
        let mut consecutive = 0u32;
        let mut last_action: Option<Instant> = None;
        let mut root: Option<(bool, Instant)> = None;
        let mut warned = false;
        loop {
            tokio::time::sleep(CHECK_INTERVAL).await;
            let live = match adb.list_devices().await {
                Ok(l) => l,
                Err(err) => {
                    debug!(device = %name, "usb self-heal: listing devices failed: {err}");
                    continue;
                }
            };
            let mine: Vec<&AdbDevice> = live
                .iter()
                .filter(|d| {
                    if let Some((_, p)) = d.serial.rsplit_once(':')
                        && let Ok(port) = p.parse::<u16>()
                        && own_proxy_ports.contains(&port)
                    {
                        return false;
                    }
                    d.matches(&cfg.match_str) || cfg.connect.iter().any(|t| t == &d.serial)
                })
                .collect();
            let has_usb = mine.iter().any(|d| d.is_usb());
            let net = mine.iter().find(|d| d.is_online() && !d.is_usb());

            let mut reading = UsbReading::Unknown;
            if let (Some(dev), false) = (net, has_usb) {
                match timeout(SHELL_TIMEOUT, adb.shell(&dev.serial, PROBE_CMD)).await {
                    Ok(Ok(out)) => reading = parse_usb_reading(&out),
                    Ok(Err(err)) => debug!(device = %name, "usb self-heal probe failed: {err}"),
                    Err(_) => debug!(device = %name, "usb self-heal probe timed out"),
                }
            }
            let stuck = is_stuck(net.is_some(), has_usb, reading);
            if !stuck {
                consecutive = 0;
                warned = false;
                set_stuck(&name, false);
                continue;
            }
            consecutive += 1;
            set_stuck(&name, consecutive >= REQUIRED_CONSECUTIVE);
            let Some(dev) = net else { continue };
            if consecutive < REQUIRED_CONSECUTIVE {
                continue;
            }

            // Probe root lazily, only once the condition persisted.
            let is_root = match root {
                Some((true, _)) => true,
                Some((false, at)) if at.elapsed() < ROOT_RECHECK => false,
                _ => {
                    let r = matches!(
                        timeout(SHELL_TIMEOUT, adb.shell(&dev.serial, "su -c id 2>&1")).await,
                        Ok(Ok(out)) if parse_root(&out)
                    );
                    root = Some((r, Instant::now()));
                    r
                }
            };

            match decide(
                stuck,
                consecutive,
                last_action.map(|t| t.elapsed()),
                is_root,
            ) {
                HealAction::Nothing => {}
                HealAction::Warn => {
                    if !warned {
                        warned = true;
                        warn!(
                            device = %name,
                            "USB attached but adb sees no USB transport; replug or toggle USB debugging"
                        );
                    }
                }
                HealAction::RestartAdbd => {
                    last_action = Some(Instant::now());
                    info!(
                        device = %name, serial = %dev.serial,
                        "USB attached but adb sees no USB transport; restarting adbd"
                    );
                    // adbd restart drops this very session: fire and forget.
                    let res = timeout(
                        SHELL_TIMEOUT,
                        adb.shell(&dev.serial, "su -c 'setprop ctl.restart adbd'"),
                    )
                    .await;
                    match res {
                        Ok(Ok(out)) => {
                            info!(device = %name, output = %out.trim(), "adbd restart issued")
                        }
                        Ok(Err(err)) => {
                            info!(device = %name, "adbd restart issued (session dropped: {err})")
                        }
                        Err(_) => info!(device = %name, "adbd restart issued (no reply)"),
                    }
                    consecutive = 0;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);

    #[test]
    fn parses_online_flag() {
        assert_eq!(parse_usb_reading("online=1\n"), UsbReading::Host);
        assert_eq!(parse_usb_reading("online=0\n"), UsbReading::NoHost);
        assert_eq!(parse_usb_reading("online=\n"), UsbReading::Unknown);
        assert_eq!(parse_usb_reading(""), UsbReading::Unknown);
    }

    #[test]
    fn dumpsys_wins_over_online() {
        // wall charger: power supply online, no data connection
        let out = "online=1\n  mHandler:\n    mConnected=false\n";
        assert_eq!(parse_usb_reading(out), UsbReading::NoHost);
        let out = "online=\n  UsbDeviceManager{connected=true, configured=true}\n";
        assert_eq!(parse_usb_reading(out), UsbReading::Host);
        let out = "online=0\nmConnected=true\n";
        assert_eq!(parse_usb_reading(out), UsbReading::Host);
    }

    #[test]
    fn parses_root() {
        assert!(parse_root("uid=0(root) gid=0(root) groups=0(root)"));
        assert!(!parse_root("uid=2000(shell) gid=2000(shell)"));
        assert!(!parse_root("/system/bin/sh: su: inaccessible or not found"));
    }

    #[test]
    fn stuck_condition() {
        assert!(is_stuck(true, false, UsbReading::Host));
        assert!(!is_stuck(false, false, UsbReading::Host));
        assert!(!is_stuck(true, true, UsbReading::Host));
        assert!(!is_stuck(true, false, UsbReading::NoHost));
        assert!(!is_stuck(true, false, UsbReading::Unknown));
    }

    #[test]
    fn needs_persistence() {
        assert_eq!(decide(true, 1, None, true), HealAction::Nothing);
        assert_eq!(decide(true, 2, None, true), HealAction::RestartAdbd);
        assert_eq!(decide(false, 5, None, true), HealAction::Nothing);
    }

    #[test]
    fn cooldown_applies() {
        assert_eq!(decide(true, 3, Some(5 * MIN), true), HealAction::Nothing);
        assert_eq!(
            decide(true, 3, Some(11 * MIN), true),
            HealAction::RestartAdbd
        );
    }

    #[test]
    fn no_root_only_warns() {
        assert_eq!(decide(true, 2, None, false), HealAction::Warn);
        assert_eq!(decide(true, 1, None, false), HealAction::Nothing);
    }
}
