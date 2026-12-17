use std::path::Path;
use std::process::Stdio;

use anyhow::{Context, Result};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::{OnceCell, mpsc};

mod cmd;
pub mod detail;
mod events;
pub mod icons;
pub mod jobs;
mod split;

pub use cmd::{ApplyArgs, apply_command, diff_command, show_command};
pub use events::{DeclaroidEvent, Plan, parse_event_line};
use split::LineSplitter;
pub use split::{FINAL_PREFIX, PROGRESS_PREFIX};

#[derive(Debug, Clone)]
pub enum DeclaroidAction {
    Diff {
        full: bool,
    },
    Modules,
    /// `declaroid show PKG`: what the config and the lock file say about it.
    Show {
        package: String,
    },
    /// `enforce_only`: the exact packages the user confirmed for removal. Empty
    /// means remove nothing (`--no-enforce`, which also overrides a config's
    /// `enforce: true`); there is deliberately no "remove everything" variant.
    /// `only` runs just those parts (see [`APPLY_PARTS`]) and `packages`
    /// restricts them to a subset of the plan.
    Apply {
        enforce_only: Vec<String>,
        only: Vec<String>,
        packages: Vec<String>,
    },
}

/// The parts of an apply the hub lets a client run on their own.
pub const APPLY_PARTS: [&str; 4] = ["install", "update", "remove", "enforce"];

/// `declaroid --help`, read once per process.
async fn help_text(bin: &str) -> &'static str {
    static CACHE: OnceCell<String> = OnceCell::const_new();
    CACHE
        .get_or_init(|| async {
            match Command::new(bin).arg("--help").output().await {
                Ok(out) => String::from_utf8_lossy(&out.stdout).into_owned(),
                Err(_) => String::new(),
            }
        })
        .await
}

/// Whether the installed declaroid documents `flag`. Older builds reject
/// unknown flags, so callers probe instead of guessing.
pub async fn supports_flag(bin: &str, flag: &str) -> bool {
    help_text(bin).await.contains(flag)
}

/// Whether the installed declaroid knows `--json` (JSON Lines events).
pub async fn supports_json(bin: &str) -> bool {
    supports_flag(bin, "--json").await
}

/// Whether `apply` can enforce exactly a confirmed list (`--enforce-only`),
/// skip a config's own `enforce: true` (`--no-enforce`) and run one part
/// (`--only`, `--packages`).
pub async fn supports_safe_enforce(bin: &str) -> bool {
    for flag in ["--enforce-only", "--no-enforce", "--only", "--packages"] {
        if !supports_flag(bin, flag).await {
            return false;
        }
    }
    true
}

/// Package ids that must never be an enforce candidate: adbhub's own helper app.
pub fn is_protected_pkg(pkg: &str) -> bool {
    pkg == crate::helper::HELPER_PKG
}

/// Whether `pkg` looks like an Android package id (letters, digits, `_`, dots).
pub fn valid_package_id(pkg: &str) -> bool {
    let mut segs = pkg.split('.');
    let ok_seg =
        |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    segs.next()
        .is_some_and(|f| f.starts_with(|c: char| c.is_ascii_alphabetic()) && ok_seg(f))
        && pkg.contains('.')
        && segs.all(ok_seg)
}

/// How long a child may stay quiet before its unterminated output is shown.
const PARTIAL_FLUSH: Duration = Duration::from_millis(150);

/// Reads raw bytes (not lines) so `\r` progress updates survive, and sends the
/// terminal-style lines to `tx`. Stdout and stderr share one format: no prefix.
async fn forward<R: AsyncRead + Unpin>(mut rd: R, tx: mpsc::Sender<String>) {
    let mut splitter = LineSplitter::default();
    let mut buf = [0u8; 8192];
    loop {
        let outs = match tokio::time::timeout(PARTIAL_FLUSH, rd.read(&mut buf)).await {
            Ok(Ok(n)) if n > 0 => splitter.push(&buf[..n]),
            Ok(_) => {
                for o in splitter.finish() {
                    let _ = tx.send(o.to_wire()).await;
                }
                return;
            }
            Err(_) => splitter.flush(),
        };
        for o in outs {
            if tx.send(o.to_wire()).await.is_err() {
                return;
            }
        }
    }
}

/// Spawn `declaroid` for `serial` and stream stdout/stderr lines over an mpsc channel.
/// `adb_socket` (`host:port`) points declaroid's adb at a cluster peer's adb server.
pub fn spawn_declaroid(
    bin: &str,
    config_path: Option<&Path>,
    serial: &str,
    adb_socket: Option<&str>,
    action: DeclaroidAction,
    json: bool,
) -> Result<mpsc::Receiver<String>> {
    let mut cmd = Command::new(bin);
    cmd.env("CLICOLOR_FORCE", "1").env("FORCE_COLOR", "1");
    if let Some(addr) = adb_socket {
        cmd.env("ADB_SERVER_SOCKET", format!("tcp:{addr}"));
    }
    match action {
        DeclaroidAction::Diff { full } => {
            cmd.arg("diff");
            if full {
                cmd.arg("--full");
            }
        }
        DeclaroidAction::Modules => {
            cmd.arg("modules");
        }
        DeclaroidAction::Show { package } => {
            cmd.arg("show").arg(package);
        }
        DeclaroidAction::Apply {
            enforce_only,
            only,
            packages,
        } => {
            cmd.arg("apply").arg("--yes");
            if !only.is_empty() {
                cmd.arg("--only").arg(only.join(","));
            }
            if !packages.is_empty() {
                cmd.arg("--packages").arg(packages.join(","));
            }
            if !enforce_only.is_empty() {
                cmd.arg("--enforce-only").arg(enforce_only.join(","));
            } else if only.is_empty() {
                cmd.arg("--no-enforce");
            }
        }
    }
    if json {
        cmd.arg("--json");
    }
    cmd.arg("-d").arg(serial);
    if let Some(cfg) = config_path {
        cmd.arg("-c").arg(cfg);
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .with_context(|| format!("spawning declaroid binary {bin:?}"))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let (tx, rx) = mpsc::channel(128);

    if let Some(out) = stdout {
        tokio::spawn(forward(out, tx.clone()));
    }
    if let Some(err) = stderr {
        tokio::spawn(forward(err, tx.clone()));
    }

    tokio::spawn(async move {
        match child.wait().await {
            Ok(status) => {
                let _ = tx
                    .send(format!("__EXIT__:{}", status.code().unwrap_or(-1)))
                    .await;
            }
            Err(err) => {
                let _ = tx.send(format!("__ERROR__:{err}")).await;
            }
        }
    });

    Ok(rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_ids() {
        assert!(valid_package_id("com.example.app_1"));
        assert!(valid_package_id("a.b"));
        for bad in [
            "",
            "nodots",
            "com..x",
            ".com.x",
            "com.x.",
            "1com.x",
            "com.x;reboot",
            "com.x y",
            "a,b.c",
        ] {
            assert!(!valid_package_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn helper_is_protected() {
        assert!(is_protected_pkg("dev.pschmitt.adbhub.helper"));
        assert!(!is_protected_pkg("com.example"));
    }
}
