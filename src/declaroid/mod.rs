use std::path::Path;
use std::process::Stdio;

use anyhow::{Context, Result};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{OnceCell, mpsc};

mod events;

pub use events::{Plan, parse_event_line};

#[derive(Debug, Clone, Copy)]
pub enum DeclaroidAction {
    Diff { full: bool },
    Modules,
    Apply { enforce: bool },
}

/// Whether the installed declaroid knows `--json` (JSON Lines events). Probed once
/// per process from `declaroid --help`: older builds reject the flag.
pub async fn supports_json(bin: &str) -> bool {
    static CACHE: OnceCell<bool> = OnceCell::const_new();
    *CACHE
        .get_or_init(|| async {
            match Command::new(bin).arg("--help").output().await {
                Ok(out) => String::from_utf8_lossy(&out.stdout).contains("--json"),
                Err(_) => false,
            }
        })
        .await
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
        DeclaroidAction::Apply { enforce } => {
            cmd.arg("apply").arg("--yes");
            if enforce {
                cmd.arg("--enforce");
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
        let tx_out = tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx_out.send(line).await.is_err() {
                    break;
                }
            }
        });
    }

    if let Some(err) = stderr {
        let tx_err = tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx_err.send(format!("[stderr] {line}")).await.is_err() {
                    break;
                }
            }
        });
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
