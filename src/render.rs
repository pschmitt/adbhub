//! Plain-text rendering of device lists for the CLI (colors and icons per [`Style`]).

use crate::adb::DeviceView;
use crate::scan::model::ScanState;
use crate::scan::store::{Row, Status};
use crate::style::{Glyph, Paint, Style, pad, state_paint, visible_width};

/// The icon of an adb transport kind.
pub fn transport_glyph(transport: &str) -> Glyph {
    match transport {
        "usb" => Glyph::Usb,
        "tunnel" => Glyph::Tunnel,
        _ => Glyph::Wifi,
    }
}

/// Phone, tablet or TV icon of a device.
pub fn kind_glyph(device: &DeviceView) -> Glyph {
    match device.form_factor.as_str() {
        "tablet" => Glyph::Tablet,
        "tv" => Glyph::Tv,
        _ => Glyph::Phone,
    }
}

fn or_dash(st: &Style, text: Option<&str>) -> String {
    st.paint(Paint::Dim, text.unwrap_or("-"))
}

/// The `adbhub devices` table. `local` holds each device's serial on this host's adb
/// server (on a node), shown in an extra LOCAL column. Columns are padded on their
/// visible width, so escape codes never skew them.
pub fn devices_table(
    devices: &[DeviceView],
    local: Option<&[Option<String>]>,
    st: &Style,
) -> String {
    let mut header = vec![
        "DEVICE",
        "STATE",
        "TRANSPORT",
        "MODEL",
        "VIA",
        "PROXY",
        "SERIAL",
    ];
    if local.is_some() {
        header.push("LOCAL");
    }
    let mut rows: Vec<Vec<String>> = vec![
        header
            .iter()
            .map(|h| st.paint(Paint::Bold, &st.paint(Paint::Dim, h)))
            .collect(),
    ];
    for (i, d) in devices.iter().enumerate() {
        let mut name = st.with_icon(kind_glyph(d), &d.id);
        if d.confirm.connect {
            let lock = st.icon(Glyph::Lock);
            if !lock.is_empty() {
                name = format!("{name} {}", st.paint(Paint::Yellow, lock));
            }
        }
        if d.rooted == Some(true) {
            let root = st.with_icon(Glyph::Root, "root");
            name = format!("{name} {}", st.paint(Paint::Yellow, &root));
        }
        let transport = match d.transport.as_deref() {
            _ if !d.online => st.paint(Paint::Dim, &st.with_icon(Glyph::Offline, "-")),
            Some(t) => st.paint(Paint::Cyan, &st.with_icon(transport_glyph(t), t)),
            None => st.paint(Paint::Dim, "-"),
        };
        let mut row = vec![
            st.paint(Paint::Bold, &name),
            st.paint(state_paint(&d.state), &st.with_icon(Glyph::Dot, &d.state)),
            transport,
            d.model.as_deref().unwrap_or("-").to_owned(),
            match &d.server {
                Some(node) => st.paint(Paint::Blue, &st.with_icon(Glyph::Node, node)),
                None => st.paint(Paint::Dim, "-"),
            },
            match d.proxy_port {
                Some(p) => st.paint(Paint::Dim, &st.with_icon(Glyph::Port, &format!(":{p}"))),
                None => st.paint(Paint::Dim, "-"),
            },
            or_dash(st, d.serial.as_deref()),
        ];
        if let Some(local) = local {
            row.push(match local.get(i).and_then(|s| s.as_deref()) {
                Some(s) => st.paint(Paint::Cyan, &st.with_icon(Glyph::Link, s)),
                None => st.paint(Paint::Dim, "-"),
            });
        }
        rows.push(row);
    }
    let cols = rows[0].len();
    let widths: Vec<usize> = (0..cols)
        .map(|c| rows.iter().map(|r| visible_width(&r[c])).max().unwrap_or(0))
        .collect();
    let mut out = String::new();
    for row in &rows {
        let cells: Vec<String> = row
            .iter()
            .enumerate()
            .map(|(c, cell)| {
                if c + 1 == cols {
                    cell.clone()
                } else {
                    pad(cell, widths[c])
                }
            })
            .collect();
        out.push_str(&cells.join("  "));
        out.push('\n');
    }
    out
}

/// `adbhub apps`: label bold, package dim, version, then the flags.
pub fn apps_rows_table(rows: &[crate::apps::list::AppRow], st: &Style) -> String {
    let width =
        |f: &dyn Fn(&crate::apps::list::AppRow) -> usize| rows.iter().map(f).max().unwrap_or(0);
    let (lw, pw, vw) = (
        width(&|r| visible_width(&r.label)),
        width(&|r| visible_width(&r.package)),
        width(&|r| visible_width(&r.version())),
    );
    rows.iter()
        .map(|r| {
            let mut flags = Vec::new();
            if r.system {
                flags.push(st.paint(Paint::Dim, "system"));
            }
            if !r.enabled {
                flags.push(st.paint(Paint::Yellow, "disabled"));
            }
            if !r.launchable {
                flags.push(st.paint(Paint::Dim, "no launcher"));
            }
            format!(
                "{}  {}  {}  {}\n",
                pad(&st.paint(Paint::Bold, &r.label), lw),
                pad(&st.paint(Paint::Dim, &r.package), pw),
                pad(&r.version(), vw),
                flags.join(" ")
            )
            .trim_end()
            .to_owned()
                + "\n"
        })
        .collect()
}

/// The JSON of `adbhub apps --json`.
pub fn apps_json(rows: &[crate::apps::list::AppRow]) -> serde_json::Value {
    rows.iter()
        .map(|r| {
            serde_json::json!({
                "label": r.label,
                "package": r.package,
                "version_name": r.version_name,
                "version_code": r.version_code,
                "system": r.system,
                "enabled": r.enabled,
                "launchable": r.launchable,
                "uninstallable": r.uninstallable,
            })
        })
        .collect()
}

/// What an APK or bundle is: the title, how it compares with the device,
/// and the facts of the manifest. Problems are red, warnings yellow.
pub fn package_report(p: &crate::apk::api::PackageInfo, st: &Style) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(out, "{}", st.paint(Paint::Bold, &p.title()));
    let mut row = |k: &str, v: &str| {
        let _ = writeln!(out, "  {}  {v}", st.paint(Paint::Dim, &format!("{k:<9}")));
    };
    row("version", &p.version_text());
    if let Some(r) = p.relation_text() {
        row("device", &r);
    }
    let sdk = match (p.min_sdk, p.target_sdk) {
        (Some(m), Some(t)) => format!("min {m}, target {t}"),
        (Some(m), None) => format!("min {m}"),
        (None, Some(t)) => format!("target {t}"),
        _ => "unknown".to_owned(),
    };
    row("API", &sdk);
    row("contains", &p.contents_text());
    if !p.abis.is_empty() {
        row("native", &p.abis.join(", "));
    }
    if !p.permissions.is_empty() {
        row("asks for", &format!("{} permissions", p.permissions.len()));
    }
    for part in p
        .parts
        .iter()
        .filter(|x| p.parts.len() > 1 && x.split.is_none())
    {
        row(
            "base",
            &format!("{} ({})", part.name, crate::render::size(part.size)),
        );
    }
    if let Some(d) = &p.device {
        for s in &d.plan.skipped {
            row("skipped", &format!("{}: {}", s.name, s.reason));
        }
    }
    for n in &p.notes {
        row("note", n);
    }
    if let Some(d) = &p.device {
        for m in &d.problems {
            let _ = writeln!(out, "  {}", st.paint(Paint::Red, m));
        }
        for m in &d.warnings {
            let _ = writeln!(out, "  {}", st.paint(Paint::Yellow, m));
        }
    }
    out
}

/// `12 KB`, `3.4 MB`.
pub fn size(n: u64) -> String {
    match n {
        0..=1023 => format!("{n} B"),
        1024..=1_048_575 => format!("{} KB", n / 1024),
        1_048_576..=1_073_741_823 => format!("{:.1} MB", n as f64 / 1_048_576.0),
        _ => format!("{:.1} GB", n as f64 / 1_073_741_824.0),
    }
}

/// What a joined phone is: its model, the device it was joined as, and its state.
pub fn joined_detail(p: &crate::join::JoinedView, now: u64) -> String {
    let state = match (p.connected, p.last_seen) {
        (true, _) => "connected".to_owned(),
        (false, Some(t)) => format!("last seen {}", ago(now, t)),
        (false, None) => "never connected".to_owned(),
    };
    let mut parts = Vec::new();
    if !p.model.is_empty() && p.model != p.name {
        parts.push(p.model.clone());
    }
    if let Some(device) = &p.device {
        parts.push(format!("is {device}"));
    }
    parts.push(state);
    parts.join(" · ")
}

/// "just now", "5m ago", "2h ago", "3d ago".
pub fn ago(now: u64, then: u64) -> String {
    let secs = now.saturating_sub(then);
    match secs {
        0..=44 => "just now".to_owned(),
        45..=3599 => format!("{}m ago", (secs / 60).max(1)),
        3600..=86_399 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

/// The color and icon of a scan result's state.
pub fn scan_state_look(state: ScanState) -> (Paint, Glyph) {
    match state {
        ScanState::Authorized => (Paint::Green, Glyph::Authorized),
        ScanState::Open => (Paint::Yellow, Glyph::Wifi),
        ScanState::Advertised | ScanState::WirelessDebugging => (Paint::Dim, Glyph::Wifi),
        ScanState::NeedsPairing => (Paint::Yellow, Glyph::Pair),
        ScanState::NeedsAuthorization => (Paint::Yellow, Glyph::Auth),
    }
}

/// The text of a result's status: `new`, `known: <id>` or `dismissed`.
pub fn scan_status_text(row: &Row) -> String {
    match (row.status, row.device.as_deref()) {
        (Status::New, _) => "new".to_owned(),
        (Status::Known, Some(id)) => format!("known: {id}"),
        (Status::Known, None) => "known".to_owned(),
        (Status::Dismissed, _) => "dismissed".to_owned(),
    }
}

/// The `adbhub scan` table: one result per line.
pub fn scan_table(rows: &[Row], st: &Style) -> String {
    let header: Vec<String> = [
        "TARGET", "DEVICE", "MAC", "VENDOR", "SOURCE", "STATE", "STATUS",
    ]
    .iter()
    .map(|h| st.paint(Paint::Bold, &st.paint(Paint::Dim, h)))
    .collect();
    let mut table = vec![header];
    for row in rows {
        let f = &row.entry.found;
        let (paint, glyph) = scan_state_look(f.state);
        let sources: Vec<&str> = {
            let mut v: Vec<&str> = f.sources.iter().map(|s| s.label()).collect();
            v.dedup();
            v
        };
        let status = scan_status_text(row);
        let status = match row.status {
            Status::New => st.paint(
                Paint::Bold,
                &st.paint(Paint::Green, &st.with_icon(Glyph::New, &status)),
            ),
            Status::Known => st.paint(Paint::Cyan, &st.with_icon(Glyph::Known, &status)),
            Status::Dismissed => st.paint(Paint::Dim, &st.with_icon(Glyph::Hidden, &status)),
        };
        table.push(vec![
            st.paint(Paint::Bold, &st.with_icon(Glyph::Phone, &f.target())),
            match row.device_kind.as_deref() {
                Some("tablet") => st.with_icon(Glyph::Tablet, &row.title()),
                Some("tv") => st.with_icon(Glyph::Tv, &row.title()),
                Some(_) => st.with_icon(Glyph::Phone, &row.title()),
                None => row.title(),
            },
            or_dash(st, f.mac.as_deref()),
            or_dash(st, f.vendor.as_deref()),
            st.paint(Paint::Dim, &sources.join("+")),
            st.paint(paint, &st.with_icon(glyph, f.state.label())),
            status,
        ]);
    }
    align(&table)
}

/// Rows of cells, each column padded to its widest cell (the last one is not padded).
fn align(rows: &[Vec<String>]) -> String {
    let cols = rows.first().map_or(0, Vec::len);
    let widths: Vec<usize> = (0..cols)
        .map(|c| rows.iter().map(|r| visible_width(&r[c])).max().unwrap_or(0))
        .collect();
    let mut out = String::new();
    for row in rows {
        let cells: Vec<String> = row
            .iter()
            .enumerate()
            .map(|(c, cell)| {
                if c + 1 == cols {
                    cell.clone()
                } else {
                    pad(cell, widths[c])
                }
            })
            .collect();
        out.push_str(&cells.join("  "));
        out.push('\n');
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn view(
        id: &str,
        state: &str,
        transport: Option<&str>,
        server: Option<&str>,
    ) -> DeviceView {
        serde_json::from_value(serde_json::json!({
            "id": id, "label": id, "configured": true, "online": state == "device",
            "serial": format!("{id}-serial"), "state": state, "transport": transport,
            "transports": [], "form_factor": if id == "mp4" { "tablet" } else { "phone" },
            "model": "PIXEL", "proxy_port": if id == "zf10" { Some(15555) } else { None },
            "connect_targets": [], "commands": [], "can_unlock": false, "usb_stuck": false,
            "server": server, "confirm": { "connect": id == "p11", "unlock": false },
        }))
        .unwrap()
    }

    fn sample() -> Vec<DeviceView> {
        vec![
            view("zf10", "device", Some("usb"), None),
            view("p11", "device", Some("tcp"), Some("gk4")),
            view("mp4", "offline", None, None),
        ]
    }

    #[test]
    fn plain_table_has_no_escape_codes_or_icons() {
        let out = devices_table(&sample(), None, &Style::plain());
        assert!(!out.contains('\x1b'));
        assert!(out.chars().all(|c| c as u32 <= 0xffff));
        assert!(out.starts_with("DEVICE"));
        assert!(out.contains("zf10"));
        assert!(out.contains(":15555"));
        assert!(out.contains("gk4"));
    }

    #[test]
    fn rooted_devices_are_marked() {
        let mut devices = sample();
        devices[0].rooted = Some(true);
        devices[1].rooted = Some(false);
        let out = devices_table(&devices, None, &Style::plain());
        assert!(out.contains("zf10 root"), "{out}");
        assert_eq!(out.matches("root").count(), 1, "{out}");
    }

    #[test]
    fn colored_table_stays_aligned() {
        let plain = devices_table(
            &sample(),
            Some(&[None, Some("127.0.0.1:55556".into()), None]),
            &Style {
                color: false,
                icons: true,
            },
        );
        let colored = devices_table(
            &sample(),
            Some(&[None, Some("127.0.0.1:55556".into()), None]),
            &Style {
                color: true,
                icons: true,
            },
        );
        assert!(colored.contains("\x1b[32m"));
        assert!(colored.contains("\x1b[31m"));
        // Same visible text, same widths, line by line.
        for (p, c) in plain.lines().zip(colored.lines()) {
            assert_eq!(visible_width(p), visible_width(c), "{p:?} vs {c:?}");
        }
        let strip = |s: &str| {
            let mut out = String::new();
            let mut it = s.chars();
            while let Some(ch) = it.next() {
                if ch == '\x1b' {
                    for e in it.by_ref() {
                        if e == 'm' {
                            break;
                        }
                    }
                } else {
                    out.push(ch);
                }
            }
            out
        };
        assert_eq!(strip(&colored), plain);
    }

    #[test]
    fn icons_show_kind_transport_via_lock_and_local_serial() {
        let st = Style {
            color: false,
            icons: true,
        };
        let out = devices_table(
            &sample(),
            Some(&[None, Some("127.0.0.1:55556".into()), None]),
            &st,
        );
        for glyph in [
            Glyph::Usb,
            Glyph::Wifi,
            Glyph::Tablet,
            Glyph::Phone,
            Glyph::Node,
            Glyph::Lock,
            Glyph::Link,
            Glyph::Offline,
            Glyph::Port,
        ] {
            assert!(out.contains(glyph.icon()), "missing {glyph:?}\n{out}");
        }
        assert!(out.contains("LOCAL"));
        assert!(out.contains("127.0.0.1:55556"));
    }

    #[test]
    fn apps_are_aligned_on_the_label() {
        use crate::apps::list::AppRow;
        let row = |label: &str, package: &str, system: bool, enabled: bool| AppRow {
            label: label.into(),
            package: package.into(),
            version_name: Some("1.0".into()),
            system,
            enabled,
            launchable: true,
            ..Default::default()
        };
        let rows = vec![
            row("A", "pkg.a", false, true),
            row("Long", "pkg.b", true, false),
        ];
        let out = apps_rows_table(&rows, &Style::plain());
        let cols: Vec<usize> = out.lines().map(|l| l.find("pkg").unwrap()).collect();
        assert_eq!(cols[0], cols[1], "{out}");
        assert!(out.contains("system") && out.contains("disabled"), "{out}");
        let json = apps_json(&rows);
        assert_eq!(json[1]["package"], "pkg.b");
        assert_eq!(json[1]["enabled"], false);
    }

    pub(crate) fn scan_row(
        ip: &str,
        state: ScanState,
        status: Status,
        device: Option<&str>,
    ) -> Row {
        use crate::scan::model::{Found, Source};
        use crate::scan::store::Entry;
        let mut found = Found::new(ip.parse().unwrap(), 5555, Source::Probe, state);
        found.model = Some("Pixel 4a".into());
        Row {
            entry: Entry {
                found,
                first_seen: 10,
                last_seen: 20,
            },
            status,
            device: device.map(str::to_owned),
            device_label: device.map(|_| "Pixel 4a".to_owned()),
            device_kind: device.map(|_| "phone".to_owned()),
            connected: false,
        }
    }

    #[test]
    fn package_reports_and_sizes() {
        assert_eq!(size(512), "512 B");
        assert_eq!(size(5 * 1024 * 1024), "5.0 MB");
    }

    #[test]
    fn scan_table_shows_mac_vendor_and_the_known_label() {
        let mut row = scan_row(
            "192.0.2.9",
            ScanState::Authorized,
            Status::Known,
            Some("tv"),
        );
        row.entry.found.mac = Some("02:00:5e:00:53:01".into());
        row.entry.found.vendor = Some("randomized MAC".into());
        row.device_label = Some("Living room".into());
        row.device_kind = Some("tv".into());
        let out = scan_table(&[row], &Style::plain());
        assert!(out.contains("MAC") && out.contains("VENDOR"), "{out}");
        assert!(out.contains("02:00:5e:00:53:01") && out.contains("randomized MAC"));
        assert!(out.contains("Living room") && out.contains("authorized"));
    }

    #[test]
    fn scan_table_shows_target_state_and_status() {
        let rows = vec![
            scan_row("192.168.1.9", ScanState::Open, Status::New, None),
            scan_row(
                "192.168.1.10",
                ScanState::NeedsAuthorization,
                Status::Known,
                Some("zf10"),
            ),
            scan_row(
                "192.168.1.11",
                ScanState::NeedsPairing,
                Status::Dismissed,
                None,
            ),
        ];
        let out = scan_table(&rows, &Style::plain());
        let lines: Vec<&str> = out.lines().collect();
        assert!(lines[0].starts_with("TARGET"), "{out}");
        assert!(
            lines[1].contains("192.168.1.9:5555")
                && lines[1].contains("open, no auth")
                && lines[1].contains("new")
        );
        assert!(lines[2].contains("needs authorization") && lines[2].contains("known: zf10"));
        assert!(lines[3].contains("needs pairing") && lines[3].contains("dismissed"));
        assert!(lines[1].contains("Pixel 4a") && lines[1].contains("probe"));
        let icons = scan_table(
            &rows,
            &Style {
                color: true,
                icons: true,
            },
        );
        for g in [
            Glyph::New,
            Glyph::Known,
            Glyph::Hidden,
            Glyph::Auth,
            Glyph::Pair,
            Glyph::Wifi,
        ] {
            assert!(icons.contains(g.icon()), "missing {g:?}");
        }
    }

    #[test]
    fn ages_are_rounded_down_to_a_unit() {
        assert_eq!(ago(100, 90), "just now");
        assert_eq!(ago(1000, 400), "10m ago");
        assert_eq!(ago(10_000, 0), "2h ago");
        assert_eq!(ago(300_000, 0), "3d ago");
        assert_eq!(ago(5, 10), "just now");
    }
}
