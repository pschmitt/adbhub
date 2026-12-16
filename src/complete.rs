//! Shell completion: `COMPLETE=<shell> adbhub` prints a registration script that
//! completes subcommands, flags and values live; device ids come from the hub (or
//! the node's local socket) with a short timeout, and no candidates on any error.

use std::ffi::OsStr;
use std::time::Duration;

use clap_complete::engine::CompletionCandidate;

use crate::adb::DeviceView;
use crate::cli::{HubClient, NodeName};
use crate::scan::api::Overview;

const TIMEOUT: Duration = Duration::from_millis(300);

/// Device ids starting with `prefix`, described by label, model and state.
pub fn device_candidates(devices: &[DeviceView], prefix: &str) -> Vec<CompletionCandidate> {
    devices
        .iter()
        .filter(|d| d.id.starts_with(prefix))
        .map(|d| {
            let mut parts: Vec<&str> = Vec::new();
            if d.label != d.id {
                parts.push(&d.label);
            }
            if let Some(m) = &d.model {
                parts.push(m);
            }
            parts.push(&d.state);
            let mut text = parts.join(" · ");
            if let Some(node) = &d.server {
                text.push_str(&format!(" · via {node}"));
            }
            CompletionCandidate::new(d.id.clone()).help(Some(text.into()))
        })
        .collect()
}

/// Ask the hub (or the node's socket) something with a short timeout; `None` on any error.
fn ask<T, Fut>(request: impl FnOnce(HubClient) -> Fut) -> Option<T>
where
    Fut: std::future::Future<Output = anyhow::Result<T>>,
{
    let url = std::env::var("ADBHUB_URL").unwrap_or_else(|_| crate::cli::default_url());
    let token =
        std::env::var("ADBHUB_TOKEN_FILE").unwrap_or_else(|_| "/run/adbhub/api-token".to_owned());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    rt.block_on(async {
        let client = HubClient::new(&url, std::path::Path::new(&token));
        tokio::time::timeout(TIMEOUT, request(client)).await
    })
    .ok()?
    .ok()
}

/// Completer of every `DEVICE` argument.
pub fn device(current: &OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_string_lossy().into_owned();
    match ask(|c| async move { c.devices().await }) {
        Some(devices) => device_candidates(&devices, &prefix),
        None => Vec::new(),
    }
}

/// Cluster node names starting with `prefix`, described by their state.
pub fn node_candidates(nodes: &[NodeName], prefix: &str) -> Vec<CompletionCandidate> {
    nodes
        .iter()
        .filter(|n| n.name.starts_with(prefix))
        .map(|n| {
            let state = if n.up { "connected" } else { "not connected" };
            CompletionCandidate::new(n.name.clone())
                .help(Some(format!("cluster node · {state}").into()))
        })
        .collect()
}

/// Completer of `--node`: the cluster's nodes, live.
pub fn node(current: &OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_string_lossy().into_owned();
    match ask(|c| async move { c.nodes().await }) {
        Some(nodes) => node_candidates(&nodes, &prefix),
        None => Vec::new(),
    }
}

/// `ip:port` of the cached scan results starting with `prefix`, described by
/// device, host, state and status. A target found on several hosts shows once.
pub fn scan_target_candidates(overview: &Overview, prefix: &str) -> Vec<CompletionCandidate> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for host in &overview.hosts {
        for row in &host.results {
            let target = row.entry.found.target();
            if !target.starts_with(prefix) || !seen.insert(target.clone()) {
                continue;
            }
            let help = format!(
                "{} · {} · {} · {}",
                row.entry.found.title(),
                host.host,
                row.entry.found.state.label(),
                crate::render::scan_status_text(row)
            );
            out.push(CompletionCandidate::new(target).help(Some(help.into())));
        }
    }
    out
}

/// Completer of the target of `scan dismiss` and `scan connect`: the cached results.
pub fn scan_target(current: &OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_string_lossy().into_owned();
    match ask(|c| async move { c.scan_overview().await }) {
        Some(overview) => scan_target_candidates(&overview, &prefix),
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::tests::view;

    #[test]
    fn candidates_come_from_the_device_list_with_descriptions() {
        let devices = vec![
            view("zf10", "device", Some("usb"), None),
            view("p11", "device", Some("tcp"), Some("gk4")),
            view("mp4", "offline", None, None),
        ];
        let all = device_candidates(&devices, "");
        let ids: Vec<_> = all
            .iter()
            .map(|c| c.get_value().to_string_lossy().into_owned())
            .collect();
        assert_eq!(ids, ["zf10", "p11", "mp4"]);
        let help = all[1].get_help().unwrap().to_string();
        assert!(help.contains("PIXEL") && help.contains("via gk4"), "{help}");
        let some = device_candidates(&devices, "p");
        assert_eq!(some.len(), 1);
        assert!(device_candidates(&devices, "x").is_empty());
    }

    #[test]
    fn unreachable_hub_gives_no_candidates() {
        // SAFETY: tests in this binary do not read this variable concurrently.
        unsafe { std::env::set_var("ADBHUB_URL", "http://127.0.0.1:9") };
        assert!(device(OsStr::new("")).is_empty());
    }

    #[test]
    fn nodes_complete_with_their_state() {
        let nodes = vec![
            NodeName {
                name: "gk4".into(),
                up: true,
            },
            NodeName {
                name: "ge2".into(),
                up: false,
            },
        ];
        assert_eq!(node_candidates(&nodes, "").len(), 2);
        let g = node_candidates(&nodes, "gk");
        assert_eq!(g.len(), 1);
        assert!(g[0].get_help().unwrap().to_string().contains("connected"));
        let ge2 = node_candidates(&nodes, "ge");
        assert!(
            ge2[0]
                .get_help()
                .unwrap()
                .to_string()
                .contains("not connected")
        );
        assert!(node_candidates(&nodes, "x").is_empty());
    }

    #[test]
    fn scan_targets_complete_from_the_cached_results() {
        use crate::render::tests::scan_row;
        use crate::scan::api::HostView;
        use crate::scan::model::ScanState;
        use crate::scan::store::Status;
        let host = |name: &str, rows| HostView {
            host: name.into(),
            local: false,
            online: true,
            scanned_at: Some(1),
            scanning: false,
            results: rows,
        };
        let overview = Overview {
            enabled: true,
            hosts: vec![
                host(
                    "fnuc",
                    vec![
                        scan_row("10.0.0.2", ScanState::Connectable, Status::New, None),
                        scan_row(
                            "10.0.0.3",
                            ScanState::NeedsPairing,
                            Status::Known,
                            Some("zf10"),
                        ),
                    ],
                ),
                host(
                    "gk4",
                    vec![scan_row(
                        "10.0.0.2",
                        ScanState::Connectable,
                        Status::New,
                        None,
                    )],
                ),
            ],
            new: 2,
        };
        let all = scan_target_candidates(&overview, "");
        let values: Vec<String> = all
            .iter()
            .map(|c| c.get_value().to_string_lossy().into_owned())
            .collect();
        assert_eq!(values, ["10.0.0.2:5555", "10.0.0.3:5555"]);
        let help = all[1].get_help().unwrap().to_string();
        assert!(
            help.contains("Pixel 4a") && help.contains("fnuc") && help.contains("known: zf10"),
            "{help}"
        );
        assert_eq!(scan_target_candidates(&overview, "10.0.0.3").len(), 1);
        assert!(scan_target_candidates(&overview, "9").is_empty());
    }

    #[test]
    fn scan_completers_give_nothing_without_a_hub() {
        // SAFETY: tests in this binary do not read this variable concurrently.
        unsafe { std::env::set_var("ADBHUB_URL", "http://127.0.0.1:9") };
        assert!(node(OsStr::new("")).is_empty());
        assert!(scan_target(OsStr::new("")).is_empty());
    }

    #[test]
    fn scan_commands_and_flags_complete() {
        use clap::CommandFactory;
        let mut cmd = crate::Cli::command();
        let mut complete = |args: &[&str]| -> Vec<String> {
            let args: Vec<std::ffi::OsString> = args.iter().map(Into::into).collect();
            let last = args.len() - 1;
            clap_complete::engine::complete(&mut cmd, args, last, None)
                .unwrap()
                .iter()
                .map(|c| c.get_value().to_string_lossy().into_owned())
                .collect()
        };
        assert!(complete(&["adbhub", ""]).iter().any(|s| s == "scan"));
        let subs = complete(&["adbhub", "scan", ""]);
        assert!(
            subs.iter().any(|s| s == "dismiss") && subs.iter().any(|s| s == "connect"),
            "{subs:?}"
        );
        let flags = complete(&["adbhub", "scan", "--"]);
        for want in ["--node", "--subnet", "--port", "--cached", "--json"] {
            assert!(flags.iter().any(|s| s == want), "{want} in {flags:?}");
        }
        let after = complete(&["adbhub", "scan", "dismiss", "--"]);
        assert!(after.iter().any(|s| s == "--node"), "{after:?}");
    }

    #[test]
    fn the_cli_completes_subcommands_flags_and_values() {
        use clap::CommandFactory;
        let mut cmd = crate::Cli::command();
        let mut complete = |args: &[&str]| -> Vec<String> {
            let args: Vec<std::ffi::OsString> = args.iter().map(Into::into).collect();
            let last = args.len() - 1;
            clap_complete::engine::complete(&mut cmd, args, last, None)
                .unwrap()
                .iter()
                .map(|c| c.get_value().to_string_lossy().into_owned())
                .collect()
        };
        let subs = complete(&["adbhub", ""]);
        for want in [
            "devices",
            "connect",
            "scrcpy",
            "shell",
            "tui",
            "completions",
            "screenshot",
        ] {
            assert!(subs.iter().any(|s| s == want), "{want} in {subs:?}");
        }
        let colors = complete(&["adbhub", "--color", ""]);
        assert_eq!(colors, ["auto", "always", "never"]);
        let icons = complete(&["adbhub", "--icons", "n"]);
        assert_eq!(icons, ["never"]);
        let flags = complete(&["adbhub", "shell", "--"]);
        assert!(flags.iter().any(|s| s == "--yes"), "{flags:?}");
    }

    #[test]
    fn screenshot_completes_its_flags() {
        use clap::CommandFactory;
        let mut cmd = crate::Cli::command();
        let args: Vec<std::ffi::OsString> = ["adbhub", "screenshot", "--"]
            .iter()
            .map(Into::into)
            .collect();
        let got: Vec<String> = clap_complete::engine::complete(&mut cmd, args, 2, None)
            .unwrap()
            .iter()
            .map(|c| c.get_value().to_string_lossy().into_owned())
            .collect();
        for want in [
            "--output",
            "--force-scrcpy",
            "--screencap",
            "--copy",
            "--open",
            "--yes",
        ] {
            assert!(got.iter().any(|s| s == want), "{want} in {got:?}");
        }
    }

    #[test]
    fn screenshot_arguments_parse() {
        use clap::{CommandFactory, Parser};
        crate::Cli::command().debug_assert();
        let cli = crate::Cli::try_parse_from([
            "adbhub",
            "screenshot",
            "p11",
            "-o",
            "-",
            "-s",
            "--copy",
            "--open",
        ])
        .unwrap();
        match cli.command {
            crate::Commands::Screenshot {
                device,
                output,
                force_scrcpy,
                screencap,
                copy,
                open,
                ..
            } => {
                assert_eq!(device.as_deref(), Some("p11"));
                assert_eq!(output, Some(std::path::PathBuf::from("-")));
                assert!(force_scrcpy && copy && open && !screencap);
            }
            _ => panic!("not the screenshot command"),
        }
        // The device is optional; the two methods exclude each other.
        assert!(crate::Cli::try_parse_from(["adbhub", "screenshot"]).is_ok());
        assert!(crate::Cli::try_parse_from(["adbhub", "screenshot", "-s", "--screencap"]).is_err());
    }
}
