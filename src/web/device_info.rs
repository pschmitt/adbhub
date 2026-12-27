//! Read-only device information for the info dialog: one combined `adb shell`
//! script prints sectioned output that is parsed here into label/value rows.
//!
//! Every field is optional: whatever the device does not expose is left out,
//! and a failing script still yields the adbhub-side rows. Nothing here runs
//! `su` or changes device state.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::json;

use super::AppState;

const INFO_TIMEOUT: Duration = Duration::from_secs(20);

/// One shell round-trip. Sections start with an `@@name` line. `service call`
/// is a plain getter; on Android 10+ it fails for the shell user and the
/// parcel then carries no digits. `@@ROOT_CHECK` stands for the shared root check.
const INFO_SCRIPT: &str = r#"
echo '@@props'
for k in ro.product.manufacturer ro.product.model ro.product.name ro.product.device ro.serialno ro.boot.serialno ro.build.version.release ro.build.version.sdk ro.build.version.security_patch ro.build.id ro.build.fingerprint gsm.operator.alpha gsm.sim.operator.alpha ro.radio.noril gsm.version.baseband; do echo "$k=$(getprop $k)"; done
echo "kernel=$(uname -r)"
echo "uptime=$(cut -d' ' -f1 /proc/uptime)"
@@ROOT_CHECK
echo "memtotal=$(grep -m1 MemTotal /proc/meminfo)"
echo "wlan0_mac=$(cat /sys/class/net/wlan0/address 2>/dev/null)"
echo "bt_mac=$(settings get secure bluetooth_address 2>/dev/null)"
echo '@@battery'
dumpsys battery 2>/dev/null
echo '@@df'
df -k /data 2>/dev/null
for v in /storage/*; do case "$v" in */emulated|*/self) ;; *) [ -d "$v" ] && { echo '@@vol'; df -k "$v" 2>/dev/null; } ;; esac; done
echo '@@ip'
ip -o addr 2>/dev/null
echo '@@wifi'
dumpsys wifi 2>/dev/null | grep -E -m4 'mWifiInfo|[Ff]actory'
for a in "1 s16 com.android.shell" "1" "3 i32 0 s16 com.android.shell" "3 i32 1 s16 com.android.shell" "4 i32 0 s16 com.android.shell" "4 i32 1 s16 com.android.shell"; do echo '@@call'; service call iphonesubinfo $a 2>/dev/null; done
echo '@@call'
service call econtroller 4 i32 0 s16 com.android.shell 2>/dev/null
"#;

/// The IMEI getters again, as root: only run when the shell user got no
/// IMEI, the device has a mobile radio and an `su` binary.
const SU_IMEI_SCRIPT: &str = r#"
for a in "1 s16 com.android.shell" "1" "3 i32 0 s16 com.android.shell" "3 i32 1 s16 com.android.shell" "4 i32 0 s16 com.android.shell" "4 i32 1 s16 com.android.shell"; do echo '@@call'; su -c "service call iphonesubinfo $a" 2>/dev/null </dev/null; done
"#;

const SU_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, Serialize, PartialEq)]
pub struct InfoField {
    key: &'static str,
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct InfoSection {
    id: &'static str,
    title: &'static str,
    fields: Vec<InfoField>,
}

impl InfoSection {
    fn new(id: &'static str, title: &'static str) -> Self {
        Self {
            id,
            title,
            fields: Vec::new(),
        }
    }

    fn add(&mut self, key: &'static str, label: &str, value: Option<String>) {
        if let Some(v) = value.filter(|v| !v.is_empty()) {
            self.fields.push(InfoField {
                key,
                label: label.to_owned(),
                value: Some(v),
                note: None,
            });
        }
    }

    fn note(&mut self, key: &'static str, label: &str, note: &str) {
        self.fields.push(InfoField {
            key,
            label: label.to_owned(),
            value: None,
            note: Some(note.to_owned()),
        });
    }
}

pub async fn device_info(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let dev = match state.registry.resolve(&id).await {
        Ok(d) => d,
        Err(err) => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": err.to_string() })),
            )
                .into_response();
        }
    };
    let view = state
        .registry
        .snapshot()
        .await
        .into_iter()
        .find(|v| v.id == id);
    let label = view
        .as_ref()
        .map_or_else(|| id.clone(), |v| v.label.clone());

    let mut hub = InfoSection::new("adbhub", "Connection");
    hub.add("state", "State", Some(dev.state.clone()));
    if state.keep_awake.active(&id).await {
        hub.add("keep_awake", "Kept awake", Some("by adbhub".to_owned()));
    }
    let transports = state.registry.transports_for(&id).await;
    let kinds: Vec<&str> = transports.iter().map(|(_, k)| *k).collect();
    hub.add(
        "transport",
        "Active transport",
        Some(dev.transport_kind().to_owned()),
    );
    hub.add("transports", "Available transports", Some(kinds.join(", ")));
    hub.add("adb_serial", "ADB serial in use", Some(dev.serial.clone()));
    let others: Vec<&str> = transports
        .iter()
        .map(|(s, _)| s.as_str())
        .filter(|s| *s != dev.serial)
        .collect();
    hub.add("adb_serials", "Other ADB serials", Some(others.join(", ")));
    if let Some(v) = &view {
        hub.add(
            "connect_targets",
            "Connect targets",
            Some(v.connect_targets.join(", ")),
        );
        hub.add(
            "proxy_port",
            "Proxy port",
            v.proxy_port.map(|p| p.to_string()),
        );
    }

    let mut error = None;
    let mut sections = Vec::new();
    let run = tokio::time::timeout(
        INFO_TIMEOUT,
        state.registry.adb_for(&dev).shell(
            &dev.serial,
            &INFO_SCRIPT.replace("@@ROOT_CHECK\n", crate::adb::addrs::ROOT_CHECK),
        ),
    )
    .await;
    match run {
        Ok(Ok(mut out)) => {
            if wants_su_imei(&out) {
                let su = tokio::time::timeout(
                    SU_TIMEOUT,
                    state
                        .registry
                        .adb_for(&dev)
                        .shell(&dev.serial, SU_IMEI_SCRIPT),
                )
                .await;
                if let Ok(Ok(more)) = su {
                    out.push_str(&more);
                }
            }
            sections = parse_info(&out);
        }
        Ok(Err(err)) => error = Some(err.to_string()),
        Err(_) => error = Some("timed out reading device info".to_owned()),
    }
    // Device first, then the adbhub view, then network and identifiers.
    let at = sections.len().min(1);
    sections.insert(at, hub);
    Json(json!({ "id": id, "label": label, "sections": sections, "error": error })).into_response()
}

/// Splits the script output into `(section name, body)` pairs.
fn split_sections(out: &str) -> Vec<(&str, String)> {
    let mut sections: Vec<(&str, String)> = Vec::new();
    for line in out.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(name) = line.strip_prefix("@@") {
            sections.push((name.trim(), String::new()));
        } else if let Some((_, body)) = sections.last_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    sections
}

fn section<'a>(sections: &'a [(&str, String)], name: &str) -> &'a str {
    sections
        .iter()
        .find(|(n, _)| *n == name)
        .map_or("", |(_, b)| b.as_str())
}

/// `key=value` lines; later duplicates are kept but `get` returns the first
/// non-empty one. Values may contain `=`.
pub fn parse_key_values(body: &str) -> Vec<(String, String)> {
    body.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect()
}

fn kv_get(kv: &[(String, String)], key: &str) -> Option<String> {
    kv.iter()
        .find(|(k, v)| k == key && !v.is_empty())
        .map(|(_, v)| v.clone())
}

/// Distinct strings returned by the `service call iphonesubinfo` getters.
fn call_strings(secs: &[(&str, String)]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for (name, body) in secs {
        if *name == "call"
            && let Some(s) = parse_parcel_string(body)
            && !found.contains(&s)
        {
            found.push(s);
        }
    }
    found
}

/// An eUICC id: 32 digits, starting with 89 (ITU-T E.118).
fn is_eid(s: &str) -> bool {
    s.len() == 32 && s.starts_with("89") && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_imei(s: &str) -> bool {
    s.len() == 15 && s.bytes().all(|b| b.is_ascii_digit())
}

/// Wi-Fi-only devices have no baseband (or say `ro.radio.noril`): no IMEI.
fn has_radio(kv: &[(String, String)]) -> bool {
    let noril =
        kv_get(kv, "ro.radio.noril").is_some_and(|v| matches!(v.as_str(), "yes" | "true" | "1"));
    !noril && kv_get(kv, "gsm.version.baseband").is_some()
}

/// Whether to ask again as root: no IMEI as shell, a radio and an `su`.
fn wants_su_imei(out: &str) -> bool {
    let secs = split_sections(out);
    let kv = parse_key_values(section(&secs, "props"));
    kv_get(&kv, "uid").as_deref() != Some("0")
        && kv.iter().any(|(k, v)| k == "su" && v == "1")
        && has_radio(&kv)
        && !call_strings(&secs).iter().any(|s| is_imei(s))
}

fn parse_info(out: &str) -> Vec<InfoSection> {
    let secs = split_sections(out);
    let kv = parse_key_values(section(&secs, "props"));
    let get = |k: &str| kv_get(&kv, k);

    let battery = parse_battery(section(&secs, "battery"));
    let storage = parse_df(section(&secs, "df"));
    let ram = get("memtotal")
        .and_then(|v| v.split_whitespace().nth(1)?.parse::<u64>().ok())
        .map(|kb| format_bytes(kb * 1024));
    let root = if get("uid").as_deref() == Some("0") {
        "Yes (adbd runs as root)"
    } else if kv.iter().any(|(k, v)| k == "su" && v == "1") {
        "Yes (su binary present)"
    } else {
        "No"
    };

    let mut device = InfoSection::new("device", "Device");
    device.add(
        "manufacturer",
        "Manufacturer",
        get("ro.product.manufacturer"),
    );
    device.add("model", "Model", get("ro.product.model"));
    device.add("codename", "Product / codename", {
        match (get("ro.product.name"), get("ro.product.device")) {
            (Some(n), Some(d)) if n != d => Some(format!("{n} / {d}")),
            (n, d) => n.or(d),
        }
    });
    device.add(
        "serial",
        "Serial number",
        get("ro.serialno").or_else(|| get("ro.boot.serialno")),
    );
    device.add(
        "android",
        "Android version",
        get("ro.build.version.release"),
    );
    device.add("sdk", "SDK level", get("ro.build.version.sdk"));
    device.add(
        "patch",
        "Security patch",
        get("ro.build.version.security_patch"),
    );
    device.add("build_id", "Build ID", get("ro.build.id"));
    device.add(
        "fingerprint",
        "Build fingerprint",
        get("ro.build.fingerprint"),
    );
    device.add("kernel", "Kernel", get("kernel"));
    device.add(
        "uptime",
        "Uptime",
        get("uptime")
            .and_then(|v| v.parse::<f64>().ok())
            .map(|s| format_uptime(s as u64)),
    );
    device.add("root", "Root", Some(root.to_owned()));
    device.add("battery", "Battery", battery);
    device.add("storage", "Internal storage", storage);
    // Removable volumes (SD card, USB drive) under /storage/<fs id>; the
    // id itself is not shown.
    let vols: Vec<String> = secs
        .iter()
        .filter(|(n, _)| *n == "vol")
        .filter_map(|(_, b)| parse_df(b))
        .collect();
    for (i, v) in vols.iter().enumerate() {
        let label = if vols.len() == 1 {
            "SD card / USB storage".to_owned()
        } else {
            format!("Removable storage {}", i + 1)
        };
        device.fields.push(InfoField {
            key: "removable_storage",
            label,
            value: Some(v.clone()),
            note: None,
        });
    }
    device.add("ram", "RAM", ram);

    let wifi = section(&secs, "wifi");
    let mut net = InfoSection::new("connectivity", "Network");
    net.add("ssid", "Wi-Fi network", parse_wifi_ssid(wifi));
    for (iface, addr) in parse_ip_addr(section(&secs, "ip")) {
        net.fields.push(InfoField {
            key: "ip",
            label: format!("IP ({iface})"),
            value: Some(addr),
            note: None,
        });
    }
    // MACs are shown in upper case, whatever the source prints.
    let wlan = get("wlan0_mac").map(|m| m.to_uppercase());
    let factory = parse_wifi_factory_mac(wifi);
    net.add("wifi_mac", "Wi-Fi MAC", wlan.clone());
    let in_use = parse_wifi_mac_in_use(wifi);
    if in_use != wlan {
        net.add("wifi_mac_used", "Wi-Fi MAC (current network)", in_use);
    }
    // Only when the device demonstrably uses another MAC than its factory
    // one: Android's per-network randomization.
    for f in net
        .fields
        .iter_mut()
        .filter(|f| f.key == "wifi_mac" || f.key == "wifi_mac_used")
    {
        if factory.is_some() && f.value.is_some() && f.value != factory {
            f.note = Some("Randomized: not the factory MAC (Android per-network MAC)".to_owned());
        }
    }
    net.add("wifi_mac_factory", "Wi-Fi MAC (factory)", factory);
    net.add(
        "bt_mac",
        "Bluetooth MAC",
        get("bt_mac")
            .filter(|v| v != "null")
            .map(|m| m.to_uppercase()),
    );
    net.add(
        "carrier",
        "Carrier",
        get("gsm.operator.alpha").or_else(|| get("gsm.sim.operator.alpha")),
    );

    let mut ids = InfoSection::new("identifiers", "Identifiers");
    let found = call_strings(&secs);
    let imeis: Vec<&String> = found.iter().filter(|s| is_imei(s)).collect();
    for (i, imei) in imeis.iter().enumerate() {
        let label = if i == 0 {
            "IMEI".to_owned()
        } else {
            format!("IMEI {}", i + 1)
        };
        ids.fields.push(InfoField {
            key: "imei",
            label,
            value: Some((*imei).clone()),
            note: None,
        });
    }
    if imeis.is_empty() {
        let why = if !has_radio(&kv) {
            "None: no mobile radio (Wi-Fi only)"
        } else if root != "No" {
            "Not readable, not even as root"
        } else {
            "Not readable without root"
        };
        ids.note("imei", "IMEI / MEID", why);
    }
    for meid in found
        .iter()
        .filter(|s| s.len() == 14 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        ids.add("meid", "MEID", Some(meid.clone()));
    }
    // eSIM: IEuiccController.getEid(cardId 0) answers the shell user.
    for eid in found.iter().filter(|s| is_eid(s)) {
        ids.add("eid", "EID", Some(eid.clone()));
    }

    vec![device, net, ids]
}

/// Parses `dumpsys battery` into e.g. `85% (charging, 25.0 °C)`.
pub fn parse_battery(body: &str) -> Option<String> {
    let mut level = None;
    let mut status = None;
    let mut temp = None;
    let mut present = true;
    for line in body.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let v = v.trim();
        match k.trim() {
            "present" => present = v != "false",
            "level" => level = v.parse::<u32>().ok(),
            "status" => status = v.parse::<u32>().ok(),
            "temperature" => temp = v.parse::<i32>().ok(),
            _ => {}
        }
    }
    if !present {
        return None;
    }
    let level = level?;
    let mut extra = Vec::new();
    if let Some(s) = status {
        extra.push(
            match s {
                2 => "charging",
                3 => "discharging",
                4 => "not charging",
                5 => "full",
                _ => "unknown",
            }
            .to_owned(),
        );
    }
    if let Some(t) = temp {
        extra.push(format!("{:.1} °C", f64::from(t) / 10.0));
    }
    Some(if extra.is_empty() {
        format!("{level}%")
    } else {
        format!("{level}% ({})", extra.join(", "))
    })
}

/// Parses the last line of `df -k /data` into `used / free (of total)`.
pub fn parse_df(body: &str) -> Option<String> {
    let line = body.lines().rev().find(|l| !l.trim().is_empty())?;
    let f: Vec<&str> = line.split_whitespace().collect();
    if f.len() < 6 {
        return None;
    }
    let n = f.len();
    let total = f[n - 5].parse::<u64>().ok()? * 1024;
    let used = f[n - 4].parse::<u64>().ok()? * 1024;
    let free = f[n - 3].parse::<u64>().ok()? * 1024;
    let pct = (used * 100).checked_div(total).unwrap_or(0);
    Some(format!(
        "{} used / {} free (of {}, {pct}% full)",
        format_bytes(used),
        format_bytes(free),
        format_bytes(total)
    ))
}

pub fn format_bytes(b: u64) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let v = b as f64;
    if v >= GB {
        format!("{:.1} GB", v / GB)
    } else {
        format!("{:.0} MB", v / (1024.0 * 1024.0))
    }
}

pub fn format_uptime(secs: u64) -> String {
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    if d > 0 {
        format!("{d}d {h}h {m}m")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    }
}

/// Global-scope addresses from `ip -o addr` as `(interface, address/prefix)`;
/// loopback and link-local addresses are skipped.
pub fn parse_ip_addr(body: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in body.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 4 || !matches!(f[2], "inet" | "inet6") {
            continue;
        }
        let iface = f[1].trim_end_matches(':');
        let scope = f
            .iter()
            .position(|t| *t == "scope")
            .and_then(|i| f.get(i + 1));
        if iface == "lo" || scope != Some(&"global") {
            continue;
        }
        out.push((iface.to_owned(), f[3].to_owned()));
    }
    out
}

/// First `aa:bb:cc:dd:ee:ff` token in `s`.
fn find_mac(s: &str) -> Option<String> {
    s.split(|c: char| !(c.is_ascii_hexdigit() || c == ':'))
        .find(|t| {
            let p: Vec<&str> = t.split(':').collect();
            p.len() == 6 && p.iter().all(|x| x.len() == 2)
        })
        .map(str::to_uppercase)
}

/// `SSID: "name"` of the `mWifiInfo` line (not `BSSID`); hidden SSIDs are dropped.
pub fn parse_wifi_ssid(body: &str) -> Option<String> {
    body.lines()
        .filter(|l| l.contains("mWifiInfo"))
        .find_map(|line| {
            let (idx, _) = line
                .match_indices("SSID: ")
                .find(|(i, _)| !line[..*i].ends_with('B'))?;
            let val = line[idx + 6..].split(", ").next()?.trim().trim_matches('"');
            (!val.is_empty() && val != "<unknown ssid>" && val != "0x").then(|| val.to_owned())
        })
}

/// The `MAC:` the `mWifiInfo` line reports (the one in use for the network).
pub fn parse_wifi_mac_in_use(body: &str) -> Option<String> {
    let line = body.lines().find(|l| l.contains("mWifiInfo"))?;
    let (idx, _) = line
        .match_indices("MAC: ")
        .find(|(i, _)| !line[..*i].ends_with("B"))?;
    find_mac(&line[idx + 5..]).filter(|m| m != "02:00:00:00:00:00")
}

/// A MAC on a line that mentions "factory".
pub fn parse_wifi_factory_mac(body: &str) -> Option<String> {
    let mut lines = body
        .lines()
        .filter(|l| l.to_lowercase().contains("factory"));
    let first = lines
        .clone()
        .find(|l| l.starts_with("wifi_sta_factory_mac"));
    first
        .and_then(find_mac)
        .or_else(|| lines.find_map(find_mac))
}

/// Decodes the UTF-16 string of a `service call` reply, e.g.
/// `Parcel(00000000 0000000f 00320031 ... '....1.2.')`. `None` for errors,
/// exceptions (non-zero status) and null strings.
pub fn parse_parcel_string(body: &str) -> Option<String> {
    let mut words = Vec::new();
    for line in body.lines() {
        let line = line.split('\'').next().unwrap_or("");
        let line = line.rsplit_once("Parcel(").map_or(line, |(_, r)| r);
        words.extend(
            line.split_whitespace()
                .filter(|t| t.len() == 8 && t.bytes().all(|b| b.is_ascii_hexdigit()))
                .filter_map(|t| u32::from_str_radix(t, 16).ok()),
        );
    }
    if words.len() < 3 || words[0] != 0 {
        return None;
    }
    let len = words[1] as usize;
    if len == 0 || len > 64 {
        return None;
    }
    let units: Vec<u16> = words[2..]
        .iter()
        .flat_map(|w| [(*w & 0xffff) as u16, (*w >> 16) as u16])
        .take(len)
        .collect();
    let s = String::from_utf16(&units).ok()?;
    (s.chars().count() == len && !s.trim().is_empty()).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_values_keep_equals_in_values() {
        let kv = parse_key_values("a=1\nb=x=y\nnoeq\nc=\n");
        assert_eq!(kv_get(&kv, "a").as_deref(), Some("1"));
        assert_eq!(kv_get(&kv, "b").as_deref(), Some("x=y"));
        assert_eq!(kv_get(&kv, "c"), None);
        assert_eq!(kv_get(&kv, "noeq"), None);
    }

    #[test]
    fn parcel_string_single_line() {
        let raw = "Result: Parcel(00000000 0000000f 00320031 00340033 00360035 00380037 00300039 00320031 00340033 00000035   '........1.2.3.4.5.6.7.8.9.0.1.2.3.4.5.')";
        assert_eq!(parse_parcel_string(raw).as_deref(), Some("123456789012345"));
    }

    #[test]
    fn parcel_string_multi_line_with_offsets() {
        let raw = "Result: Parcel(\n  0x00000000: 00000000 0000000f 00320031 00340033 '........1.2.3.4.'\n  0x00000010: 00360035 00380037 00300039 00320031 '5.6.7.8.9.0.1.2.'\n  0x00000020: 00340033 00000035                   '3.4.5...        ')\n";
        assert_eq!(parse_parcel_string(raw).as_deref(), Some("123456789012345"));
    }

    #[test]
    fn parcel_string_rejects_errors() {
        // Non-zero status: a SecurityException reply.
        let exc = "Result: Parcel(fffffffd 00000026 00650053 00750063 '....S.e.c.u.')";
        assert_eq!(parse_parcel_string(exc), None);
        assert_eq!(parse_parcel_string("Result: Parcel(Error: 0x1)"), None);
        // Null string.
        assert_eq!(
            parse_parcel_string("Result: Parcel(00000000 ffffffff   '........')"),
            None
        );
        assert_eq!(parse_parcel_string(""), None);
    }

    #[test]
    fn ip_addr_keeps_global_addresses() {
        let raw = "\
1: lo    inet 127.0.0.1/8 scope host lo\\       valid_lft forever preferred_lft forever
17: wlan0    inet 192.0.2.7/24 brd 192.0.2.255 scope global wlan0\\       valid_lft forever
17: wlan0    inet6 2001:db8::7/64 scope global \\       valid_lft 3600sec
17: wlan0    inet6 fe80::1/64 scope link \\       valid_lft forever
";
        assert_eq!(
            parse_ip_addr(raw),
            vec![
                ("wlan0".to_owned(), "192.0.2.7/24".to_owned()),
                ("wlan0".to_owned(), "2001:db8::7/64".to_owned()),
            ]
        );
    }

    #[test]
    fn wifi_info_line() {
        let raw = "mWifiInfo SSID: \"Test Net\", BSSID: 00:11:22:33:44:55, MAC: 02:aa:bb:cc:dd:ee, Security type: 2\nFactory MAC: 00:de:ad:be:ef:00\n";
        assert_eq!(parse_wifi_ssid(raw).as_deref(), Some("Test Net"));
        assert_eq!(
            parse_wifi_mac_in_use(raw).as_deref(),
            Some("02:AA:BB:CC:DD:EE")
        );
        assert_eq!(
            parse_wifi_factory_mac(raw).as_deref(),
            Some("00:DE:AD:BE:EF:00")
        );
        assert_eq!(
            parse_wifi_ssid("mWifiInfo SSID: <unknown ssid>, BSSID: 02:00:00:00:00:00"),
            None
        );
        let two = "mWifiInfo SSID: <unknown ssid>, BSSID: <none>\nmWifiInfo SSID: \"Second\", BSSID: 00:11:22:33:44:55\nsecondary_wifi_sta_factory_mac_address=00:aa:aa:aa:aa:aa\nwifi_sta_factory_mac_address=00:bb:bb:bb:bb:bb\n";
        assert_eq!(parse_wifi_ssid(two).as_deref(), Some("Second"));
        assert_eq!(
            parse_wifi_factory_mac(two).as_deref(),
            Some("00:BB:BB:BB:BB:BB")
        );
    }

    #[test]
    fn battery_and_df() {
        let bat = "Current Battery Service state:\n  AC powered: false\n  status: 3\n  level: 85\n  temperature: 251\n";
        assert_eq!(
            parse_battery(bat).as_deref(),
            Some("85% (discharging, 25.1 °C)")
        );
        let tv = "Current Battery Service state:\n  AC powered: true\n  status: 2\n  present: false\n  level: 100\n  scale: 100\n  temperature: 25\n  technology:\n";
        assert_eq!(parse_battery(tv), None);
        let df = "Filesystem 1K-blocks Used Available Use% Mounted on\n/dev/block/dm-9 100663296 41943040 58720256 42% /data\n";
        assert_eq!(
            parse_df(df).as_deref(),
            Some("40.0 GB used / 56.0 GB free (of 96.0 GB, 41% full)")
        );
    }

    #[test]
    fn full_output_without_imei_gets_a_note() {
        let out = "@@props\nro.product.model=Pixel Test\nuid=2000\nsu=1\nmemtotal=MemTotal:        8000000 kB\n@@battery\n@@call\nResult: Parcel(fffffffd 00000026 '....')\n";
        let secs = parse_info(out);
        let ids = secs.iter().find(|s| s.id == "identifiers").unwrap();
        assert_eq!(ids.fields.len(), 1);
        assert_eq!(ids.fields[0].value, None);
        let dev = secs.iter().find(|s| s.id == "device").unwrap();
        let root = dev.fields.iter().find(|f| f.key == "root").unwrap();
        assert_eq!(root.value.as_deref(), Some("Yes (su binary present)"));
    }

    const NO_IMEI: &str = "@@call\nResult: Parcel(fffffffd 00000026 '....')\n";
    const AN_IMEI: &str = "@@call\nResult: Parcel(00000000 0000000f 00320031 00340033 00360035 00380037 00300039 00320031 00340033 00000035   '........1.2.3.4.5.6.7.8.9.0.1.2.3.4.5.')\n";

    fn note_of(out: &str) -> Option<String> {
        let secs = parse_info(out);
        let ids = secs.iter().find(|s| s.id == "identifiers").unwrap();
        ids.fields[0].note.clone()
    }

    #[test]
    fn asks_root_only_with_su_radio_and_no_imei() {
        let rooted = "@@props\nuid=2000\nsu=1\ngsm.version.baseband=MPSS.TEST\n";
        assert!(wants_su_imei(&format!("{rooted}{NO_IMEI}")));
        assert!(!wants_su_imei(&format!("{rooted}{AN_IMEI}")));
        let unrooted = "@@props\nuid=2000\ngsm.version.baseband=MPSS.TEST\n";
        assert!(!wants_su_imei(&format!("{unrooted}{NO_IMEI}")));
        let wifi_only = "@@props\nuid=2000\nsu=1\nro.radio.noril=yes\ngsm.version.baseband=\n";
        assert!(!wants_su_imei(&format!("{wifi_only}{NO_IMEI}")));
    }

    #[test]
    fn imei_notes_explain_why() {
        let wifi_only = "@@props\nuid=2000\nsu=1\nro.radio.noril=yes\n";
        assert_eq!(
            note_of(&format!("{wifi_only}{NO_IMEI}")).as_deref(),
            Some("None: no mobile radio (Wi-Fi only)")
        );
        let rooted = "@@props\nuid=2000\nsu=1\ngsm.version.baseband=MPSS.TEST\n";
        assert_eq!(
            note_of(&format!("{rooted}{NO_IMEI}")).as_deref(),
            Some("Not readable, not even as root")
        );
        let unrooted = "@@props\nuid=2000\ngsm.version.baseband=MPSS.TEST\n";
        assert_eq!(
            note_of(&format!("{unrooted}{NO_IMEI}")).as_deref(),
            Some("Not readable without root")
        );
        // Root output appended after the shell's: the IMEI is found.
        assert_eq!(note_of(&format!("{rooted}{NO_IMEI}{AN_IMEI}")), None);
    }

    #[test]
    fn eid_shape() {
        assert!(is_eid("89049032000000000000000000000001"));
        assert!(!is_eid("12049032000000000000000000000001"));
        assert!(!is_eid("490154203237518"));
    }
}
