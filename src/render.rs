//! Plain-text rendering of device lists for the CLI (colors and icons per [`Style`]).

use crate::adb::DeviceView;
use crate::style::{Glyph, Paint, Style, pad, state_paint, visible_width};

/// The icon of an adb transport kind.
pub fn transport_glyph(transport: &str) -> Glyph {
    match transport {
        "usb" => Glyph::Usb,
        "tunnel" => Glyph::Tunnel,
        _ => Glyph::Wifi,
    }
}

/// Phone or tablet icon of a device.
pub fn kind_glyph(device: &DeviceView) -> Glyph {
    if device.form_factor == "tablet" {
        Glyph::Tablet
    } else {
        Glyph::Phone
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

/// `adbhub apps`: label bold, package dim.
pub fn apps_table(apps: &[(String, String)], st: &Style) -> String {
    let width = apps
        .iter()
        .map(|(l, _)| visible_width(l))
        .max()
        .unwrap_or(0);
    apps.iter()
        .map(|(label, package)| {
            format!(
                "{}  {}\n",
                pad(&st.paint(Paint::Bold, label), width),
                st.paint(Paint::Dim, package)
            )
        })
        .collect()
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
        let apps = vec![
            ("A".to_owned(), "pkg.a".to_owned()),
            ("Long".to_owned(), "pkg.b".to_owned()),
        ];
        let out = apps_table(
            &apps,
            &Style {
                color: true,
                icons: false,
            },
        );
        let widths: Vec<usize> = out
            .lines()
            .map(|l| {
                l.find("pkg")
                    .map_or(0, |_| visible_width(l.split("\x1b[2m").next().unwrap()))
            })
            .collect();
        assert_eq!(widths[0], widths[1]);
    }
}
