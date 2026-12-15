use std::path::Path;
use std::process::Stdio;

use anyhow::{Context, Result};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

#[derive(Debug, Clone, Copy)]
pub enum DeclaroidAction {
    Diff,
    Apply { enforce: bool },
}

/// Spawn `declaroid` for `serial` and stream stdout/stderr lines over an mpsc channel.
pub fn spawn_declaroid(
    bin: &str,
    config_path: Option<&Path>,
    serial: &str,
    action: DeclaroidAction,
) -> Result<mpsc::Receiver<String>> {
    let mut cmd = Command::new(bin);
    match action {
        DeclaroidAction::Diff => {
            cmd.arg("diff");
        }
        DeclaroidAction::Apply { enforce } => {
            cmd.arg("apply").arg("--yes");
            if enforce {
                cmd.arg("--enforce");
            }
        }
    }
    cmd.arg("--serial").arg(serial);
    if let Some(cfg) = config_path {
        cmd.arg("--config").arg(cfg);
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
