//! Shell completion: `COMPLETE=<shell> adbhub` prints a registration script that
//! completes subcommands, flags and values live; device ids come from the hub (or
//! the node's local socket) with a short timeout, and no candidates on any error.

use std::ffi::OsStr;
use std::time::Duration;

use clap_complete::engine::CompletionCandidate;

use crate::adb::DeviceView;
use crate::cli::{HubClient, NodeName, NotifFilter, NotifRules};
use crate::notifications::{HiddenBy, Item, channel_name, channel_rule, split_channel_rule};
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

/// Completer of `join --device`: the devices of the hub's configuration.
pub fn configured_device(current: &OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_string_lossy().into_owned();
    match ask(|c| async move { c.devices().await }) {
        Some(devices) => configured_candidates(devices, &prefix),
        None => Vec::new(),
    }
}

pub fn configured_candidates(
    mut devices: Vec<DeviceView>,
    prefix: &str,
) -> Vec<CompletionCandidate> {
    devices.retain(|d| d.configured);
    device_candidates(&devices, prefix)
}

/// IDs of the joined phones starting with `prefix`, described by name and state.
pub fn joined_candidates(
    phones: &[crate::join::JoinedView],
    prefix: &str,
    now: u64,
) -> Vec<CompletionCandidate> {
    phones
        .iter()
        .filter(|p| p.id.starts_with(prefix))
        .map(|p| {
            let help = format!("{} · {}", p.name, crate::render::joined_detail(p, now));
            CompletionCandidate::new(p.id.clone()).help(Some(help.into()))
        })
        .collect()
}

/// Completer of `join remove`: the joined phones, live.
pub fn joined(current: &OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_string_lossy().into_owned();
    match ask(|c| async move { c.joins().await }) {
        Some(phones) => joined_candidates(&phones, &prefix, crate::scan::service::unix_now()),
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

/// Notification keys to hide (`unhide`: to show again) starting with `prefix`,
/// described by app and title.
pub fn notification_key_candidates(
    items: &[Item],
    rules: &NotifRules,
    prefix: &str,
    unhide: bool,
) -> Vec<CompletionCandidate> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for i in items {
        let wanted = if unhide {
            i.hidden_by == Some(HiddenBy::Notification)
        } else {
            !i.hidden
        };
        if wanted && i.key.starts_with(prefix) && seen.insert(i.key.clone()) {
            let help = format!(
                "{} · {}",
                crate::apps::friendly_label_from_package(&i.pkg),
                i.title
            );
            out.push(CompletionCandidate::new(i.key.clone()).help(Some(help.into())));
        }
    }
    if unhide {
        for k in &rules.notifications {
            if k.starts_with(prefix) && seen.insert(k.clone()) {
                out.push(CompletionCandidate::new(k.clone()).help(Some("hidden".into())));
            }
        }
    }
    out
}

/// Packages to hide as a whole (`unhide`: the hidden apps) starting with `prefix`.
pub fn notification_app_candidates(
    items: &[Item],
    rules: &NotifRules,
    prefix: &str,
    unhide: bool,
) -> Vec<CompletionCandidate> {
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    if unhide {
        for p in &rules.apps {
            counts.entry(p.clone()).or_default();
        }
    } else {
        for i in items.iter().filter(|i| i.hidden_by != Some(HiddenBy::App)) {
            *counts.entry(i.pkg.clone()).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .filter(|(p, _)| p.starts_with(prefix))
        .map(|(p, n)| {
            let label = crate::apps::friendly_label_from_package(&p);
            let help = if unhide {
                label
            } else {
                format!("{label} · {n} now")
            };
            CompletionCandidate::new(p).help(Some(help.into()))
        })
        .collect()
}

/// `package:channel` to hide (`unhide`: the hidden channels) starting with `prefix`.
pub fn notification_channel_candidates(
    items: &[Item],
    rules: &NotifRules,
    prefix: &str,
    unhide: bool,
) -> Vec<CompletionCandidate> {
    let mut found: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    if unhide {
        found.extend(rules.channels.iter().cloned());
    } else {
        for i in items.iter().filter(|i| i.hidden_by.is_none()) {
            if let Some(c) = &i.channel {
                found.insert(channel_rule(&i.pkg, c));
            }
        }
    }
    found
        .into_iter()
        .filter(|r| r.starts_with(prefix))
        .map(|r| {
            let help = split_channel_rule(&r)
                .map(|(p, c)| {
                    format!(
                        "{} · {}",
                        crate::apps::friendly_label_from_package(p),
                        channel_name(c).unwrap_or_else(|| c.to_owned())
                    )
                })
                .unwrap_or_default();
            CompletionCandidate::new(r).help(Some(help.into()))
        })
        .collect()
}

/// What a notification completer needs: the device's notifications (hidden
/// ones too) and its hide rules, for the DEVICE on the command line.
fn notification_data(sub: &str) -> Option<(Vec<Item>, NotifRules)> {
    let args: Vec<String> = std::env::args().collect();
    let device = device_from_args(&args, sub);
    ask(move |c| async move {
        let devices = c.devices().await?;
        let query = match device {
            Some(q) => q,
            None => crate::matching::default_query(
                &devices,
                std::env::var("ANDROID_SERIAL").ok().as_deref(),
            )?,
        };
        let picked = crate::matching::resolve(&devices, &[], &query, false)?;
        let id = devices[picked.index].id.clone();
        let items = c
            .notifications(
                &id,
                NotifFilter {
                    show_hidden: true,
                    ..NotifFilter::default()
                },
            )
            .await
            .unwrap_or_default();
        let rules = c.notification_rules(&id).await?;
        Ok((items, rules))
    })
}

/// The notification completers: `notification hide|unhide`'s KEY, `--app`, `--channel`.
macro_rules! notification_completer {
    ($name:ident, $cands:ident, $sub:literal, $unhide:literal) => {
        pub fn $name(current: &OsStr) -> Vec<CompletionCandidate> {
            let prefix = current.to_string_lossy().into_owned();
            match notification_data($sub) {
                Some((items, rules)) => $cands(&items, &rules, &prefix, $unhide),
                None => Vec::new(),
            }
        }
    };
}
notification_completer!(
    notification_key_hide,
    notification_key_candidates,
    "hide",
    false
);
notification_completer!(
    notification_key_unhide,
    notification_key_candidates,
    "unhide",
    true
);
notification_completer!(
    notification_app_hide,
    notification_app_candidates,
    "hide",
    false
);
notification_completer!(
    notification_app_unhide,
    notification_app_candidates,
    "unhide",
    true
);
notification_completer!(
    notification_channel_hide,
    notification_channel_candidates,
    "hide",
    false
);
notification_completer!(
    notification_channel_unhide,
    notification_channel_candidates,
    "unhide",
    true
);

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
const VALUE_FLAGS: [&str; 26] = [
    "--badge",
    "--fit",
    "--image",
    "--app",
    "--channel",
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
    catalog_candidates(current, "logcat")
}

/// Completer of the PACKAGE of `adbhub app DEVICE PACKAGE ACTION`: the
/// device's launchable apps and its disabled ones.
pub fn package(current: &OsStr) -> Vec<CompletionCandidate> {
    catalog_candidates(current, "app")
}

/// Completer of `--app` of `adbhub pwa-icon DEVICE`: the device's apps.
pub fn pwa_icon_app(current: &OsStr) -> Vec<CompletionCandidate> {
    catalog_candidates(current, "pwa-icon")
}

/// Completer of the PACKAGE of `adbhub declaroid show DEVICE PACKAGE`: the
/// device's apps (the ones declaroid manages are among them).
pub fn declaroid_package(current: &OsStr) -> Vec<CompletionCandidate> {
    catalog_candidates(current, "show")
}

/// The apps of the DEVICE named after `sub` on the command line, starting with `current`.
fn catalog_candidates(current: &OsStr, sub: &str) -> Vec<CompletionCandidate> {
    let prefix = current.to_string_lossy().into_owned();
    let args: Vec<String> = std::env::args().collect();
    let device = device_from_args(&args, sub);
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
                let mut list: Vec<(String, String)> =
                    apps.into_iter().map(|a| (a.label, a.package)).collect();
                // Disabled apps leave the launcher but are what `enable` needs.
                if sub == "app"
                    && let Ok(facts) = client.inventory(&id).await
                {
                    for f in facts.into_iter().filter(|f| !f.enabled) {
                        if !list.iter().any(|(_, p)| *p == f.package) {
                            list.push((
                                crate::apps::friendly_label_from_package(&f.package),
                                f.package,
                            ));
                        }
                    }
                }
                Some(list)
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
    fn the_device_of_declaroid_show_is_found_and_it_parses() {
        use clap::Parser;
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            device_from_args(&a(&["adbhub", "declaroid", "show", "px5", ""]), "show").as_deref(),
            Some("px5")
        );
        let cli =
            crate::Cli::try_parse_from(["adbhub", "declaroid", "show", "px5", "a.b.c", "--json"])
                .unwrap();
        assert!(matches!(
            cli.command,
            crate::Commands::Declaroid {
                action: crate::DeclaroidSubcommand::Show { json: true, .. }
            }
        ));
    }

    #[test]
    fn the_device_of_the_app_command_is_found() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            device_from_args(&a(&["adbhub", "app", "gk4", ""]), "app").as_deref(),
            Some("gk4")
        );
    }

    #[test]
    fn app_and_apk_arguments_parse_and_complete() {
        use clap::{CommandFactory, Parser};
        let cli =
            crate::Cli::try_parse_from(["adbhub", "app", "p11", "org.x.app", "remove-user", "-y"])
                .unwrap();
        let crate::Commands::App {
            device,
            package,
            yes,
            ..
        } = cli.command
        else {
            panic!("not app");
        };
        assert_eq!(
            (device.as_str(), package.as_str(), yes),
            ("p11", "org.x.app", true)
        );
        assert!(
            crate::Cli::try_parse_from(["adbhub", "app", "p11", "org.x.app", "explode"]).is_err()
        );
        let mut cmd = crate::Cli::command();
        let complete = |cmd: &mut clap::Command, words: &[&str]| -> Vec<String> {
            let args: Vec<std::ffi::OsString> = words.iter().map(Into::into).collect();
            let last = args.len() - 1;
            clap_complete::engine::complete(cmd, args, last, None)
                .unwrap()
                .iter()
                .map(|c| c.get_value().to_string_lossy().into_owned())
                .collect()
        };
        let verbs = complete(&mut cmd, &["adbhub", "app", "p11", "org.x.app", ""]);
        for want in [
            "launch",
            "stop",
            "uninstall",
            "remove-user",
            "disable",
            "enable",
            "clear",
            "clear-cache",
            "info",
        ] {
            assert!(verbs.iter().any(|v| v == want), "{want} in {verbs:?}");
        }
        let flags = complete(&mut cmd, &["adbhub", "apps", "p11", "--"]);
        for want in [
            "--all",
            "--user",
            "--system",
            "--filter",
            "--json",
            "--refresh",
        ] {
            assert!(flags.iter().any(|v| v == want), "{want} in {flags:?}");
        }
        let flags = complete(&mut cmd, &["adbhub", "install", "p11", "--"]);
        assert!(flags.iter().any(|v| v == "--dry-run"), "{flags:?}");
        let subs = complete(&mut cmd, &["adbhub", "apk", ""]);
        assert!(subs.iter().any(|v| v == "inspect"), "{subs:?}");
        let flags = complete(&mut cmd, &["adbhub", "apk", "inspect", "--"]);
        for want in ["--json", "--icon"] {
            assert!(flags.iter().any(|v| v == want), "{want} in {flags:?}");
        }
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
    fn joined_phones_complete_by_id_with_their_name() {
        let phone = |id: &str, name: &str| crate::join::JoinedView {
            id: id.into(),
            name: name.into(),
            model: "Pixel 5".into(),
            device: Some("px5".into()),
            joined: 1,
            last_seen: Some(1000),
            connected: false,
            serial: None,
        };
        let all = [phone("ab12", "My phone"), phone("cd34", "Other")];
        let got = joined_candidates(&all, "ab", 1000);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].get_value(), "ab12");
        let help = got[0].get_help().unwrap().to_string();
        assert_eq!(help, "My phone · Pixel 5 · is px5 · last seen just now");
        assert_eq!(joined_candidates(&all, "", 1000).len(), 2);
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
        assert!(pwa_icon_app(OsStr::new("")).is_empty());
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
        // Plain adb asks nothing: the flag still works there, but is not offered
        let flags = complete(&["adbhub", "shell", "--"]);
        assert!(!flags.iter().any(|s| s == "--yes"), "{flags:?}");
        for command in ["connect", "shell", "logcat", "vibrations"] {
            use clap::Parser;
            assert!(crate::Cli::try_parse_from(["adbhub", command, "p11", "--yes"]).is_ok());
        }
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
    fn declaroid_commands_and_flags_complete() {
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
        let subs = complete(&["adbhub", "declaroid", ""]);
        for want in ["diff", "apply", "show"] {
            assert!(subs.iter().any(|s| s == want), "{want} in {subs:?}");
        }
        let flags = complete(&["adbhub", "declaroid", "show", "gk4", "pkg", "--"]);
        assert!(flags.iter().any(|s| s == "--json"), "{flags:?}");
        let flags = complete(&["adbhub", "declaroid", "apply", "--"]);
        for want in ["--enforce", "--yes", "--only", "--packages"] {
            assert!(flags.iter().any(|s| s == want), "{want} in {flags:?}");
        }
        let parts = complete(&["adbhub", "declaroid", "apply", "--only", ""]);
        for want in ["install", "update", "remove", "enforce"] {
            assert!(parts.iter().any(|s| s == want), "{want} in {parts:?}");
        }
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
        assert!(flags.iter().any(|s| s == "--json"), "{flags:?}");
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
    fn install_arguments_parse_and_complete() {
        use clap::{CommandFactory, Parser};
        let cli = crate::Cli::try_parse_from([
            "adbhub",
            "install",
            "p11",
            "a.apk",
            "b.apk",
            "-d",
            "-g",
            "--no-replace",
        ])
        .unwrap();
        let crate::Commands::Install {
            device,
            files,
            no_replace,
            downgrade,
            grant,
            dry_run: _,
        } = cli.command
        else {
            panic!("not install");
        };
        assert_eq!(device, "p11");
        assert_eq!(files.len(), 2);
        assert!(no_replace && downgrade && grant);
        // Files are required.
        assert!(crate::Cli::try_parse_from(["adbhub", "install", "p11"]).is_err());
        let mut cmd = crate::Cli::command();
        let args: Vec<std::ffi::OsString> = ["adbhub", "install", "p11", "--"]
            .iter()
            .map(Into::into)
            .collect();
        let last = args.len() - 1;
        let flags: Vec<String> = clap_complete::engine::complete(&mut cmd, args, last, None)
            .unwrap()
            .iter()
            .map(|c| c.get_value().to_string_lossy().into_owned())
            .collect();
        for want in ["--downgrade", "--grant", "--no-replace"] {
            assert!(flags.iter().any(|s| s == want), "{want} in {flags:?}");
        }
        let subs: Vec<String> =
            clap_complete::engine::complete(&mut cmd, vec!["adbhub".into(), "ins".into()], 1, None)
                .unwrap()
                .iter()
                .map(|c| c.get_value().to_string_lossy().into_owned())
                .collect();
        assert!(subs.iter().any(|s| s == "install"), "{subs:?}");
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
    fn jobs_and_the_no_wait_flag_complete() {
        use clap::CommandFactory;
        let complete = |args: &[&str], at: usize| {
            let args: Vec<std::ffi::OsString> = args.iter().map(Into::into).collect();
            values(
                clap_complete::engine::complete(&mut crate::Cli::command(), args, at, None)
                    .unwrap(),
            )
        };
        assert_eq!(complete(&["adbhub", "jo"], 1), ["jobs", "join"]);
        assert!(complete(&["adbhub", "jobs", "--"], 2).contains(&"--json".to_owned()));
        let got = complete(&["adbhub", "app", "p11", "a.b", "uninstall", "--"], 5);
        assert!(got.contains(&"--no-wait".to_owned()), "{got:?}");
    }

    #[test]
    fn pwa_icon_completes_its_flags_and_values_and_parses() {
        use clap::{CommandFactory, Parser};
        let complete = |args: &[&str], at: usize| {
            let args: Vec<std::ffi::OsString> = args.iter().map(Into::into).collect();
            values(
                clap_complete::engine::complete(&mut crate::Cli::command(), args, at, None)
                    .unwrap(),
            )
        };
        assert_eq!(complete(&["adbhub", "pwa-"], 1), ["pwa-icon"]);
        let flags = complete(&["adbhub", "pwa-icon", "p11", "--"], 3);
        for want in ["--app", "--badge", "--fit", "--image", "--reset", "--json"] {
            assert!(flags.iter().any(|s| s == want), "{want} in {flags:?}");
        }
        assert_eq!(
            complete(&["adbhub", "pwa-icon", "p11", "--badge", ""], 4),
            ["on", "off"]
        );
        assert_eq!(
            complete(&["adbhub", "pwa-icon", "p11", "--fit", ""], 4),
            ["contain", "cover"]
        );
        // The device is found even when a value flag comes first.
        let args: Vec<String> = ["adbhub", "pwa-icon", "--badge", "off", "p11"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(device_from_args(&args, "pwa-icon").as_deref(), Some("p11"));
        match crate::Cli::try_parse_from([
            "adbhub", "pwa-icon", "p11", "--app", "a.b", "--badge", "off", "--fit", "cover",
        ])
        .unwrap()
        .command
        {
            crate::Commands::PwaIcon {
                device,
                app,
                badge,
                fit,
                image,
                reset,
                ..
            } => {
                assert_eq!(device.as_deref(), Some("p11"));
                assert_eq!(app.as_deref(), Some("a.b"));
                assert!(matches!(badge, Some(crate::OnOff::Off)));
                assert_eq!(fit, Some(crate::pwa_icon::Fit::Cover));
                assert!(image.is_none() && !reset);
            }
            _ => panic!("not the pwa-icon command"),
        }
        assert!(
            crate::Cli::try_parse_from([
                "adbhub", "pwa-icon", "p11", "--image", "a.png", "--reset"
            ])
            .is_err()
        );
    }

    #[test]
    fn lastshot_completes_its_flags_and_parses() {
        use clap::{CommandFactory, Parser};
        let mut cmd = crate::Cli::command();
        let args: Vec<std::ffi::OsString> = ["adbhub", "lastshot", "--"]
            .iter()
            .map(Into::into)
            .collect();
        let got = values(clap_complete::engine::complete(&mut cmd, args, 2, None).unwrap());
        for want in ["--output", "--json"] {
            assert!(got.iter().any(|s| s == want), "{want} in {got:?}");
        }
        let subs = values(
            clap_complete::engine::complete(
                &mut crate::Cli::command(),
                ["adbhub", "lastsh"].iter().map(Into::into).collect(),
                1,
                None,
            )
            .unwrap(),
        );
        assert_eq!(subs, ["lastshot"]);
        match crate::Cli::try_parse_from(["adbhub", "lastshot", "p11", "-o", "-"])
            .unwrap()
            .command
        {
            crate::Commands::Lastshot {
                device,
                output,
                json,
            } => {
                assert_eq!(device.as_deref(), Some("p11"));
                assert_eq!(output, Some(std::path::PathBuf::from("-")));
                assert!(!json);
            }
            _ => panic!("not the lastshot command"),
        }
        assert!(crate::Cli::try_parse_from(["adbhub", "lastshot", "--json"]).is_ok());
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

    fn item(key: &str, pkg: &str, channel: Option<&str>, by: Option<HiddenBy>) -> Item {
        Item {
            key: key.into(),
            pkg: pkg.into(),
            title: format!("title of {key}"),
            text: String::new(),
            post_time: 1,
            ongoing: false,
            clearable: true,
            importance: Some(3),
            channel: channel.map(Into::into),
            silent: false,
            system: false,
            hidden: by.is_some(),
            hidden_by: by,
        }
    }

    fn values(c: Vec<CompletionCandidate>) -> Vec<String> {
        c.iter()
            .map(|c| c.get_value().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn notification_completers_offer_the_right_things() {
        let items = vec![
            item("0|a.b|1|null|10", "a.b", Some("chat"), None),
            item(
                "0|a.b|2|null|10",
                "a.b",
                Some("promo"),
                Some(HiddenBy::Notification),
            ),
            item("0|g.ms|3|null|10", "g.ms", None, Some(HiddenBy::App)),
        ];
        let rules = NotifRules {
            notifications: vec!["0|a.b|2|null|10".into(), "0|gone|9|null|1".into()],
            apps: vec!["g.ms".into()],
            channels: vec!["a.b:ads".into()],
            ..NotifRules::default()
        };
        // Hide: only what is visible; unhide: only what is hidden (and gone-but-ruled keys).
        assert_eq!(
            values(notification_key_candidates(&items, &rules, "", false)),
            ["0|a.b|1|null|10"]
        );
        assert_eq!(
            values(notification_key_candidates(&items, &rules, "0|a", true)),
            ["0|a.b|2|null|10"]
        );
        // A hidden key the device does not list any more still shows (the rule is there).
        assert_eq!(
            values(notification_key_candidates(&items, &rules, "0|g", true)),
            ["0|gone|9|null|1"]
        );
        let help = notification_key_candidates(&items, &rules, "", false)[0]
            .get_help()
            .map(|h| h.to_string())
            .unwrap_or_default();
        assert!(help.contains("title of"), "{help}");
        // Apps: the ones not hidden yet / the hidden ones.
        assert_eq!(
            values(notification_app_candidates(&items, &rules, "", false)),
            ["a.b"]
        );
        assert_eq!(
            values(notification_app_candidates(&items, &rules, "g", true)),
            ["g.ms"]
        );
        assert!(notification_app_candidates(&items, &rules, "x", true).is_empty());
        // Channels: package:channel of visible notifications / the hidden rules.
        assert_eq!(
            values(notification_channel_candidates(&items, &rules, "", false)),
            ["a.b:chat"]
        );
        assert_eq!(
            values(notification_channel_candidates(
                &items, &rules, "a.b:", true
            )),
            ["a.b:ads"]
        );
    }

    #[test]
    fn the_notification_commands_complete_their_flags() {
        use clap::CommandFactory;
        let complete = |words: &[&str]| -> Vec<String> {
            let mut cmd = crate::Cli::command();
            let args: Vec<std::ffi::OsString> = words.iter().map(Into::into).collect();
            let idx = args.len() - 1;
            values(clap_complete::engine::complete(&mut cmd, args, idx, None).unwrap())
        };
        let got = complete(&["adbhub", "notifications", "--"]);
        for want in [
            "--all",
            "--hidden",
            "--no-silent",
            "--no-system",
            "--keys",
            "--json",
        ] {
            assert!(got.iter().any(|s| s == want), "{want} in {got:?}");
        }
        let got = complete(&["adbhub", "notification", ""]);
        for want in ["hide", "unhide", "rules"] {
            assert!(got.iter().any(|s| s == want), "{want} in {got:?}");
        }
        for sub in ["hide", "unhide"] {
            let got = complete(&["adbhub", "notification", sub, "p11", "--"]);
            for want in ["--app", "--channel"] {
                assert!(got.iter().any(|s| s == want), "{want} in {got:?}");
            }
        }
    }

    #[test]
    fn the_notification_commands_parse() {
        use clap::Parser;
        let parse = |args: &[&str]| crate::Cli::try_parse_from(args);
        match parse(&[
            "adbhub",
            "notifications",
            "p11",
            "--all",
            "--no-silent",
            "--no-system",
        ])
        .unwrap()
        .command
        {
            crate::Commands::Notifications {
                device,
                all,
                hidden,
                no_silent,
                no_system,
                ..
            } => {
                assert_eq!(device.as_deref(), Some("p11"));
                assert!(all && !hidden && no_silent && no_system);
            }
            _ => panic!("not the notifications command"),
        }
        assert!(parse(&["adbhub", "notifications", "--all", "--hidden"]).is_err());
        assert!(parse(&["adbhub", "notification", "hide", "p11", "k1"]).is_ok());
        assert!(parse(&["adbhub", "notification", "hide", "p11", "--app", "g.ms"]).is_ok());
        assert!(
            parse(&[
                "adbhub",
                "notification",
                "unhide",
                "p11",
                "--channel",
                "a.b:ads"
            ])
            .is_ok()
        );
        // Exactly one of KEY, --app, --channel.
        assert!(parse(&["adbhub", "notification", "hide", "p11"]).is_err());
        assert!(
            parse(&[
                "adbhub",
                "notification",
                "hide",
                "p11",
                "k1",
                "--app",
                "a.b"
            ])
            .is_err()
        );
        assert!(parse(&["adbhub", "notification", "rules", "p11", "--json"]).is_ok());
    }

    #[test]
    fn notification_completers_find_the_device_on_the_command_line() {
        let a = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            device_from_args(
                &a(&["adbhub", "notification", "hide", "p11", "--app", ""]),
                "hide"
            )
            .as_deref(),
            Some("p11")
        );
        assert_eq!(
            device_from_args(
                &a(&[
                    "adbhub",
                    "notification",
                    "unhide",
                    "--channel",
                    "x:y",
                    "p11",
                    ""
                ]),
                "unhide"
            )
            .as_deref(),
            Some("p11")
        );
    }
}
