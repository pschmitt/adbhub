//! Admin actions on installed apps (force stop, clear data, uninstall, ...).
//!
//! Package names end up in a device shell command, so they are validated
//! strictly before anything is built.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::adb::AdbClient;

/// Per-command limit: some devices hang on `pm clear --cache-only`.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

/// Upper bound of packages per request.
pub const MAX_PACKAGES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppAction {
    /// Start the app on the device (its launcher activity).
    Launch,
    ForceStop,
    ClearCache,
    ClearData,
    Uninstall,
    /// Remove for the current user only; reversible.
    UninstallUser,
    Disable,
    Enable,
    AppInfo,
}

impl AppAction {
    /// The name the API uses (`force_stop`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Launch => "launch",
            Self::ForceStop => "force_stop",
            Self::ClearCache => "clear_cache",
            Self::ClearData => "clear_data",
            Self::Uninstall => "uninstall",
            Self::UninstallUser => "uninstall_user",
            Self::Disable => "disable",
            Self::Enable => "enable",
            Self::AppInfo => "app_info",
        }
    }

    /// The question asked before an action that deletes or hides something.
    pub fn confirm_question(self) -> Option<&'static str> {
        match self {
            Self::Uninstall => Some("Uninstall"),
            Self::UninstallUser => Some("Remove for the current user"),
            Self::Disable => Some("Disable"),
            Self::ClearData => Some("Delete all data of"),
            _ => None,
        }
    }

    /// What was done, for a message after it worked.
    pub fn done_text(self) -> &'static str {
        match self {
            Self::Launch => "started",
            Self::ForceStop => "stopped",
            Self::Uninstall => "uninstalled",
            Self::UninstallUser => "removed for the user",
            Self::Disable => "disabled",
            Self::Enable => "enabled",
            Self::ClearData => "data cleared",
            Self::ClearCache => "cache cleared",
            Self::AppInfo => "app info opened",
        }
    }

    /// Whether the action changes the installed app list.
    pub fn changes_catalog(self) -> bool {
        matches!(
            self,
            Self::Uninstall | Self::UninstallUser | Self::Disable | Self::Enable
        )
    }

    /// The device shell command; `package` must already be validated.
    pub fn command(self, package: &str) -> String {
        match self {
            Self::Launch => {
                format!("monkey -p {package} -c android.intent.category.LAUNCHER 1 2>&1")
            }
            Self::ForceStop => format!("am force-stop {package}"),
            Self::ClearCache => format!("pm clear --cache-only {package}"),
            Self::ClearData => format!("pm clear {package}"),
            Self::Uninstall => format!("pm uninstall {package}"),
            Self::UninstallUser => format!("pm uninstall -k --user 0 {package}"),
            Self::Disable => format!("pm disable-user --user 0 {package}"),
            Self::Enable => format!("pm enable {package}"),
            Self::AppInfo => format!(
                "am start -a android.settings.APPLICATION_DETAILS_SETTINGS -d package:{package}"
            ),
        }
    }

    /// Judge the command output; the exit status is not available over the
    /// shell service, so success is recognised from the text.
    pub fn succeeded(self, output: &str) -> bool {
        let out = output.trim();
        match self {
            Self::Launch => {
                !out.contains("No activities found")
                    && !out.contains("Error:")
                    && !out.contains("Aborted")
            }
            Self::ForceStop => !out.to_ascii_lowercase().contains("error"),
            Self::ClearCache | Self::ClearData | Self::Uninstall | Self::UninstallUser => {
                out.contains("Success")
            }
            Self::Disable => out.contains("new state: disabled"),
            Self::Enable => out.contains("new state: enabled"),
            Self::AppInfo => !out.contains("Error"),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct AppActionRequest {
    pub action: AppAction,
    pub packages: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppActionResult {
    pub package: String,
    pub ok: bool,
    pub output: String,
}

/// `com.example.app`: at least two dot-separated segments of `[A-Za-z0-9_]`.
pub fn is_valid_package(pkg: &str) -> bool {
    let mut segments = 0;
    for seg in pkg.split('.') {
        if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return false;
        }
        segments += 1;
    }
    segments >= 2
}

/// Validate a request; returns the first problem.
pub fn validate(req: &AppActionRequest) -> Result<(), String> {
    if req.packages.is_empty() {
        return Err("no packages given".into());
    }
    if req.packages.len() > MAX_PACKAGES {
        return Err(format!("too many packages (max {MAX_PACKAGES})"));
    }
    match req.packages.iter().find(|p| !is_valid_package(p)) {
        Some(bad) => Err(format!("invalid package name: {bad:?}")),
        None => Ok(()),
    }
}

async fn shell_with_timeout(adb: &AdbClient, serial: &str, cmd: &str) -> Result<String, String> {
    match tokio::time::timeout(COMMAND_TIMEOUT, adb.shell(serial, cmd)).await {
        Ok(res) => res.map_err(|err| err.to_string()),
        Err(_) => Err(format!(
            "timed out after {}s (the device did not answer)",
            COMMAND_TIMEOUT.as_secs()
        )),
    }
}

/// Result for a plain uninstall that would fail: a system app on a device
/// without root.
pub fn uninstall_blocked_result(package: &str) -> AppActionResult {
    AppActionResult {
        package: package.to_string(),
        ok: false,
        output: "system app: cannot be uninstalled without root; use \"Remove for user\" (reversible) or Disable".into(),
    }
}

/// Run `action` for one package.
pub async fn run_action(
    adb: &AdbClient,
    serial: &str,
    action: AppAction,
    package: &str,
) -> AppActionResult {
    let res = shell_with_timeout(adb, serial, &action.command(package)).await;
    let (ok, mut output) = match res {
        Ok(out) => (action.succeeded(&out), out.trim().to_string()),
        Err(err) => (false, err),
    };
    if !ok && action == AppAction::UninstallUser && output.contains("DELETE_FAILED_INTERNAL_ERROR")
    {
        output = format!("this is a core package that Android refuses to remove: {output}");
    }
    if !ok && action == AppAction::ClearCache {
        let lower = output.to_ascii_lowercase();
        if lower.contains("option") || lower.contains("timed out") {
            output = format!("clearing only the cache is not supported on this device: {output}");
        }
    }
    AppActionResult {
        package: package.to_string(),
        ok,
        output,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_validation() {
        for ok in ["com.example.app", "a.b", "com.Foo_1.bar2"] {
            assert!(is_valid_package(ok), "{ok}");
        }
        for bad in [
            "",
            "single",
            ".a.b",
            "a..b",
            "a.b.",
            "a.b; rm -rf /",
            "a.b c",
            "a.b$(id)",
            "a.b-c",
            "a.b\n",
            "../x.y",
        ] {
            assert!(!is_valid_package(bad), "{bad:?}");
        }
    }

    #[test]
    fn request_validation() {
        let req = |packages: Vec<&str>| AppActionRequest {
            action: AppAction::ForceStop,
            packages: packages.into_iter().map(String::from).collect(),
        };
        assert!(validate(&req(vec!["a.b"])).is_ok());
        assert!(validate(&req(vec![])).is_err());
        assert!(validate(&req(vec!["a.b", "x;y.z"])).is_err());
        assert!(validate(&req(vec!["a.b"; MAX_PACKAGES + 1])).is_err());
    }

    #[test]
    fn command_building() {
        assert_eq!(AppAction::ForceStop.command("a.b"), "am force-stop a.b");
        assert!(
            AppAction::Launch
                .command("a.b")
                .starts_with("monkey -p a.b -c android.intent.category.LAUNCHER")
        );
        assert_eq!(
            AppAction::ClearCache.command("a.b"),
            "pm clear --cache-only a.b"
        );
        assert_eq!(AppAction::ClearData.command("a.b"), "pm clear a.b");
        assert_eq!(AppAction::Uninstall.command("a.b"), "pm uninstall a.b");
        assert_eq!(
            AppAction::UninstallUser.command("a.b"),
            "pm uninstall -k --user 0 a.b"
        );
        assert_eq!(
            AppAction::Disable.command("a.b"),
            "pm disable-user --user 0 a.b"
        );
        assert_eq!(AppAction::Enable.command("a.b"), "pm enable a.b");
        assert!(
            AppAction::AppInfo
                .command("a.b")
                .ends_with("-d package:a.b")
        );
    }

    #[test]
    fn success_detection() {
        assert!(AppAction::ClearData.succeeded("Success\n"));
        assert!(!AppAction::ClearCache.succeeded("Error: Unknown option: --cache-only"));
        assert!(!AppAction::Uninstall.succeeded("Failure [DELETE_FAILED_INTERNAL_ERROR]"));
        assert!(AppAction::UninstallUser.succeeded("Success"));
        assert!(
            AppAction::Launch.succeeded("Events injected: 1\n## Network stats: elapsed time=5ms")
        );
        assert!(!AppAction::Launch.succeeded("** No activities found to run, monkey aborted."));
        assert!(!AppAction::UninstallUser.succeeded("Failure [DELETE_FAILED_INTERNAL_ERROR]"));
        assert!(AppAction::Disable.succeeded("Package a.b new state: disabled-user"));
        assert!(AppAction::Enable.succeeded("Package a.b new state: enabled"));
        assert!(!AppAction::Enable.succeeded("Error: Unknown package"));
    }

    #[test]
    fn names_match_the_api() {
        for a in [
            AppAction::Launch,
            AppAction::ForceStop,
            AppAction::ClearCache,
            AppAction::ClearData,
            AppAction::Uninstall,
            AppAction::UninstallUser,
            AppAction::Disable,
            AppAction::Enable,
            AppAction::AppInfo,
        ] {
            let req = format!(r#"{{"action":"{}","packages":["a.b"]}}"#, a.as_str());
            assert_eq!(
                serde_json::from_str::<AppActionRequest>(&req)
                    .unwrap()
                    .action,
                a
            );
        }
    }

    #[test]
    fn action_deserializes_snake_case() {
        let r: AppActionRequest =
            serde_json::from_str(r#"{"action":"clear_data","packages":["a.b"]}"#).unwrap();
        assert_eq!(r.action, AppAction::ClearData);
    }
}
