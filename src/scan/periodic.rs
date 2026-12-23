//! Background scans: how often, and the tasks that run them.
//!
//! The hub scans its own networks every `scan.interval` (default one hour); a
//! cluster node only does when `scan.interval` is set on it, and reports what it
//! found to the hub. Every wait is jittered by 10 % so hosts do not scan in step.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use rand::RngExt;

use super::hub::{Host, ScanHub};
use super::scanner::ScanOpts;
use super::service::ScanService;
use crate::cluster::node::Shared;
use crate::config::ScanConfig;

/// What the hub scans every, unless configured.
pub const DEFAULT_HUB_INTERVAL: Duration = Duration::from_secs(3600);

/// Parse `1h`, `30m`, `90s`, `2d`, `1h30m`; `off`, `0` and the empty string mean never.
pub fn parse_interval(text: &str) -> Result<Option<Duration>> {
    parse_interval_named("scan.interval", text)
}

/// [`parse_interval`], naming the setting `what` in its errors.
pub fn parse_interval_named(what: &str, text: &str) -> Result<Option<Duration>> {
    let text = text.trim().to_lowercase();
    if matches!(
        text.as_str(),
        "" | "0" | "off" | "never" | "false" | "disabled"
    ) {
        return Ok(None);
    }
    let mut total = 0u64;
    let mut digits = String::new();
    for c in text.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        let unit = match c {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86_400,
            _ => bail!("{what} {text:?}: unknown unit {c:?} (use s, m, h or d)"),
        };
        if digits.is_empty() {
            bail!("{what} {text:?}: a unit needs a number before it");
        }
        total += digits.parse::<u64>()? * unit;
        digits.clear();
    }
    if !digits.is_empty() {
        bail!("{what} {text:?}: the number {digits} needs a unit (s, m, h or d)");
    }
    if total < 60 {
        bail!("{what} {text:?}: at least one minute, or `off`");
    }
    Ok(Some(Duration::from_secs(total)))
}

/// The interval in effect: the configured one, else the hub's default and none for a node.
pub fn effective_interval(cfg: &ScanConfig, hub: bool) -> Result<Option<Duration>> {
    match cfg.interval.as_deref() {
        Some(text) => parse_interval(text),
        None if hub => Ok(Some(DEFAULT_HUB_INTERVAL)),
        None => Ok(None),
    }
}

/// `base` scaled by 0.9 ..= 1.1; `r` in `[0, 1)`.
pub fn jittered(base: Duration, r: f64) -> Duration {
    base.mul_f64(0.9 + 0.2 * r.clamp(0.0, 1.0))
}

fn next_wait(base: Duration) -> Duration {
    jittered(base, rand::rng().random::<f64>())
}

/// The hub scans its own networks now and then.
pub fn spawn_hub(hub: Arc<ScanHub>, interval: Duration) {
    tokio::spawn(async move {
        tracing::info!(every = ?interval, "background network scans on");
        loop {
            tokio::time::sleep(next_wait(interval)).await;
            if hub.service().busy() {
                continue;
            }
            match hub
                .run(&Host::Local, &ScanOpts::default(), false, &|_| {})
                .await
            {
                Ok(reply) => tracing::debug!(found = reply.found.len(), "background scan done"),
                Err(err) => tracing::warn!("background scan failed: {err:#}"),
            }
        }
    });
}

/// A node scans its own networks now and then and tells the hub.
pub fn spawn_node(svc: Arc<ScanService>, shared: Arc<Shared>, interval: Duration) {
    tokio::spawn(async move {
        tracing::info!(every = ?interval, "background network scans on (node)");
        loop {
            tokio::time::sleep(next_wait(interval)).await;
            if svc.busy() {
                continue;
            }
            match svc.run_local(&ScanOpts::default(), false, &|_| {}).await {
                Ok(reply) => shared.report_scan(&reply).await,
                Err(err) => tracing::warn!("background scan failed: {err:#}"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intervals_are_read() {
        let secs = |t: &str| parse_interval(t).unwrap().map(|d| d.as_secs());
        assert_eq!(secs("1h"), Some(3600));
        assert_eq!(secs("30m"), Some(1800));
        assert_eq!(secs("1h30m"), Some(5400));
        assert_eq!(secs("2D"), Some(172_800));
        assert_eq!(secs("90s"), Some(90));
        for off in ["", "0", "off", " Off "] {
            assert_eq!(secs(off), None, "{off:?}");
        }
    }

    #[test]
    fn bad_intervals_are_refused() {
        for bad in ["5", "h", "1x", "10s", "1h-"] {
            assert!(parse_interval(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_hub_scans_by_default_and_a_node_does_not() {
        let mut cfg = ScanConfig::default();
        assert_eq!(
            effective_interval(&cfg, true).unwrap(),
            Some(DEFAULT_HUB_INTERVAL)
        );
        assert_eq!(effective_interval(&cfg, false).unwrap(), None);
        // A node can opt in; the hub can opt out.
        cfg.interval = Some("2h".into());
        assert_eq!(
            effective_interval(&cfg, false).unwrap(),
            Some(Duration::from_secs(7200))
        );
        cfg.interval = Some("off".into());
        assert_eq!(effective_interval(&cfg, true).unwrap(), None);
        cfg.interval = Some("nonsense".into());
        assert!(effective_interval(&cfg, true).is_err());
    }

    #[test]
    fn waits_are_jittered_by_ten_percent() {
        let base = Duration::from_secs(1000);
        assert_eq!(jittered(base, 0.0), Duration::from_secs(900));
        assert_eq!(jittered(base, 1.0), Duration::from_secs(1100));
        assert_eq!(jittered(base, 0.5), base);
        for _ in 0..50 {
            let w = next_wait(base);
            assert!((900..=1100).contains(&w.as_secs()));
        }
    }
}
