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

/// Key names starting with `prefix`, described by what they press.
pub fn key_candidates(prefix: &str) -> Vec<CompletionCandidate> {
    crate::keycodes::KEYS
        .iter()
        .filter(|k| k.name.starts_with(prefix))
        .map(|k| CompletionCandidate::new(k.name).help(Some(k.help.into())))
        .collect()
}

/// Completer of the `KEY` arguments of `adbhub key`.
pub fn key(current: &OsStr) -> Vec<CompletionCandidate> {
    key_candidates(&current.to_string_lossy())
}

/// The values of `adbhub volume` starting with `prefix`.
pub fn volume_candidates(prefix: &str) -> Vec<CompletionCandidate> {
    crate::volume::VALUES
        .iter()
        .filter(|(v, _)| v.starts_with(prefix))
        .map(|(v, help)| CompletionCandidate::new(*v).help(Some((*help).into())))
        .collect()
}

/// Completer of the VALUE argument of `adbhub volume`.
pub fn volume(current: &OsStr) -> Vec<CompletionCandidate> {
    volume_candidates(&current.to_string_lossy())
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
                row.title(),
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

/// Package names and labels of `catalog` (`(label, package)`) starting with
/// `prefix`; each is described by the other.
pub fn app_candidates(catalog: &[(String, String)], prefix: &str) -> Vec<CompletionCandidate> {
    let low = prefix.to_lowercase();
    let mut out = Vec::new();
    for (label, package) in catalog {
        if package.to_lowercase().starts_with(&low) {
            out.push(CompletionCandidate::new(package.clone()).help(Some(label.clone().into())));
        }
        if label != package && label.to_lowercase().starts_with(&low) {
            out.push(CompletionCandidate::new(label.clone()).help(Some(package.clone().into())));
        }
    }
    out
}

/// Flags of `logcat` (and the global ones) that take a value, so it is not
/// mistaken for the DEVICE argument.
const VALUE_FLAGS: [&str; 22] = [
    "--app",
    "-a",
    "--level",
    "-l",
    "--tag",
    "-t",
    "--exclude-tag",
    "-x",
    "--grep",
    "-g",
    "--since",
    "--until",
    "--buffer",
    "-b",
    "--max",
    "-n",
    "--tail",
    "--url",
    "--adb",
    "--scrcpy",
    "--color",
    "--icons",
];

/// The DEVICE argument of `adbhub <sub> ...` in a command line being completed.
pub fn device_from_args(args: &[String], sub: &str) -> Option<String> {
    let mut it = args.iter().skip_while(|a| a.as_str() != sub).skip(1);
    while let Some(a) = it.next() {
        if a == "--" {
            return None;
        }
        if a.starts_with('-') {
            if VALUE_FLAGS.contains(&a.as_str()) {
                it.next();
            }
            continue;
        }
        if !a.is_empty() {
            return Some(a.clone());
        }
    }
    None
}

/// Completer of `--app`: the packages and labels of the DEVICE on the command line.
pub fn app(current: &OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_string_lossy().into_owned();
    let args: Vec<String> = std::env::args().collect();
    let device = device_from_args(&args, "logcat");
    let url = std::env::var("ADBHUB_URL").unwrap_or_else(|_| crate::cli::default_url());
    let token =
        std::env::var("ADBHUB_TOKEN_FILE").unwrap_or_else(|_| "/run/adbhub/api-token".to_owned());
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return Vec::new();
    };
    let catalog = rt.block_on(async {
        tokio::time::timeout(Duration::from_millis(2000), async {
            let client = HubClient::new(&url, std::path::Path::new(&token));
            let devices = client.devices().await.ok()?;
            let query = match device {
                Some(q) => q,
                None => crate::matching::default_query(
                    &devices,
                    std::env::var("ANDROID_SERIAL").ok().as_deref(),
                )
                .ok()?,
            };
            if client.is_node() {
                let session = crate::connect::Session::new(
                    client,
                    crate::connect::Tools {
                        adb: "adb".into(),
                        scrcpy: "scrcpy".into(),
                    },
                    false,
                )
                .await
                .ok()?;
                let serials = session.local_serials(&devices).await.ok()?;
                let picked = crate::matching::resolve(&devices, &serials, &query, false).ok()?;
                let serial = serials.get(picked.index)?.clone()?;
                let pkgs = crate::logcat::procs::fetch_packages(session.adb(), &serial)
                    .await
                    .ok()?;
                Some(
                    pkgs.into_iter()
                        .map(|p| (crate::apps::friendly_label_from_package(&p), p))
                        .collect::<Vec<_>>(),
                )
            } else {
                let picked = crate::matching::resolve(&devices, &[], &query, false).ok()?;
                let id = devices.get(picked.index)?.id.clone();
                let apps = client.apps(&id, false).await.ok()?;
                Some(apps.into_iter().map(|a| (a.label, a.package)).collect())
            }
        })
        .await
    });
    match catalog {
        Ok(Some(c)) => app_candidates(&c, &prefix),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::tests::view;

    #[test]
    fn volume_values_complete() {
        let names: Vec<String> = volume_candidates("m")
            .iter()
            .map(|c| c.get_value().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["mute"]);
    }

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
    fn app_candidates_offer_packages_and_labels() {
        let cat = vec![
            ("Firefox".to_owned(), "org.mozilla.firefox".to_owned()),
            ("Settings".to_owned(), "com.android.settings".to_owned()),
        ];
        let values = |p: &str| -> Vec<String> {
            app_candidates(&cat, p)
                .iter()
                .map(|c| c.get_value().to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(values("").len(), 4);
        assert_eq!(values("org."), ["org.mozilla.firefox"]);
        assert_eq!(values("fire"), ["Firefox"], "labels match in any case");
        let all = app_candidates(&cat, "se");
        assert_eq!(
            all[0].get_help().unwrap().to_string(),
            "com.android.settings"
        );
        assert!(values("zzz").is_empty());
    }

    #[test]
    fn the_device_is_found_among_the_flags() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            device_from_args(&a(&["adbhub", "logcat", "gk4", "--app", ""]), "logcat").as_deref(),
            Some("gk4")
        );
        assert_eq!(
            device_from_args(
                &a(&[
                    "adbhub", "--color", "never", "logcat", "-l", "W", "p11", "-a", "x"
                ]),
                "logcat"
            )
            .as_deref(),
            Some("p11")
        );
        assert_eq!(
            device_from_args(&a(&["adbhub", "logcat", "--app", ""]), "logcat"),
            None
        );
        assert_eq!(device_from_args(&a(&["adbhub", "devices"]), "logcat"), None);
    }

    #[test]
    fn logcat_flags_and_values_complete() {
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
        let flags = complete(&["adbhub", "logcat", "--"]);
        for want in [
            "--app",
            "--level",
            "--tag",
            "--exclude-tag",
            "--grep",
            "--since",
            "--until",
            "--buffer",
            "--dump",
            "--json",
            "--clear",
            "--crashes",
            "--foreground",
            "--max",
            "--tail",
        ] {
            assert!(flags.iter().any(|s| s == want), "{want} in {flags:?}");
        }
        assert_eq!(
            complete(&["adbhub", "logcat", "--level", ""]),
            ["verbose", "debug", "info", "warn", "error", "fatal"]
        );
        assert_eq!(complete(&["adbhub", "logcat", "--buffer", "cr"]), ["crash"]);
        let all = complete(&["adbhub", "logcat", "-b", ""]);
        assert_eq!(all.len(), 7, "{all:?}");
        assert!(complete(&["adbhub", ""]).iter().any(|s| s == "logcat"));
    }

    #[test]
    fn unreachable_hub_gives_no_candidates() {
        // SAFETY: tests in this binary do not read this variable concurrently.
        unsafe { std::env::set_var("ADBHUB_URL", "http://127.0.0.1:9") };
        assert!(device(OsStr::new("")).is_empty());
        assert!(app(OsStr::new("")).is_empty());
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
                        scan_row("10.0.0.2", ScanState::Open, Status::New, None),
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
                    vec![scan_row("10.0.0.2", ScanState::Open, Status::New, None)],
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
        for want in [
            "--node",
            "--subnet",
            "--port",
            "--cached",
            "--show-connected",
            "--json",
        ] {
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
            "disconnect",
            "scrcpy",
            "shell",
            "tui",
            "completions",
            "screenshot",
            "volume",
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
    fn key_names_complete_with_descriptions() {
        let all = key_candidates("");
        assert_eq!(all.len(), crate::keycodes::KEYS.len());
        let vol = key_candidates("vol");
        let names: Vec<_> = vol
            .iter()
            .map(|c| c.get_value().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["volume-up", "volume-down"]);
        let mute = key_candidates("mu");
        assert_eq!(mute.len(), 1);
        assert!(mute[0].get_help().is_some());
    }

    #[test]
    fn key_and_screen_complete_their_arguments() {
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
        for want in ["key", "screen"] {
            assert!(subs.iter().any(|s| s == want), "{want} in {subs:?}");
        }
        let keys = complete(&["adbhub", "key", "p11", "ho"]);
        assert_eq!(keys, ["home"]);
        let more = complete(&["adbhub", "key", "p11", "home", "mu"]);
        assert_eq!(more, ["mute"]);
        let states = complete(&["adbhub", "screen", "p11", ""]);
        assert_eq!(states[..2], ["on", "off"]);
        let flags = complete(&["adbhub", "key", "--"]);
        assert!(flags.iter().any(|s| s == "--yes"), "{flags:?}");
    }

    #[test]
    fn vibrations_completes_its_command_and_flags() {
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
        assert!(
            complete(&["adbhub", "vi"])
                .iter()
                .any(|s| s == "vibrations")
        );
        let flags = complete(&["adbhub", "vibrations", "--"]);
        for want in ["--json", "--yes"] {
            assert!(flags.iter().any(|s| s == want), "{want} in {flags:?}");
        }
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

    #[test]
    fn scrcpy_completes_its_audio_flag_and_defaults_to_off() {
        use clap::{CommandFactory, Parser};
        let mut cmd = crate::Cli::command();
        let args: Vec<std::ffi::OsString> =
            ["adbhub", "scrcpy", "--"].iter().map(Into::into).collect();
        let got: Vec<String> = clap_complete::engine::complete(&mut cmd, args, 2, None)
            .unwrap()
            .iter()
            .map(|c| c.get_value().to_string_lossy().into_owned())
            .collect();
        for want in ["--audio", "--notify", "--yes"] {
            assert!(got.iter().any(|s| s == want), "{want} in {got:?}");
        }
        let audio_of = |args: &[&str]| match crate::Cli::try_parse_from(args).unwrap().command {
            crate::Commands::Scrcpy { audio, args, .. } => (audio, args),
            _ => panic!("not the scrcpy command"),
        };
        assert!(!audio_of(&["adbhub", "scrcpy", "p11"]).0);
        let (audio, rest) = audio_of(&[
            "adbhub",
            "scrcpy",
            "p11",
            "--audio",
            "--",
            "--max-size",
            "800",
        ]);
        assert!(audio);
        assert_eq!(rest, ["--max-size", "800"]);
    }
}
