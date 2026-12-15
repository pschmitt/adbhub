//! Shell completion: `COMPLETE=<shell> adbhub` prints a registration script that
//! completes subcommands, flags and values live; device ids come from the hub (or
//! the node's local socket) with a short timeout, and no candidates on any error.

use std::ffi::OsStr;
use std::time::Duration;

use clap_complete::engine::CompletionCandidate;

use crate::adb::DeviceView;
use crate::cli::HubClient;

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

/// Completer of every `DEVICE` argument.
pub fn device(current: &OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_string_lossy().into_owned();
    let url = std::env::var("ADBHUB_URL").unwrap_or_else(|_| crate::cli::default_url());
    let token =
        std::env::var("ADBHUB_TOKEN_FILE").unwrap_or_else(|_| "/run/adbhub/api-token".to_owned());
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return Vec::new();
    };
    let devices = rt.block_on(async {
        let client = HubClient::new(&url, std::path::Path::new(&token));
        tokio::time::timeout(TIMEOUT, client.devices()).await
    });
    match devices {
        Ok(Ok(devices)) => device_candidates(&devices, &prefix),
        _ => Vec::new(),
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
}
