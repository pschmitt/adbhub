//! `adbhub connect`, `scrcpy`, `shell` and `desktop-entries`: put a hub device on
//! this host's adb server and drive it with the local `adb` / `scrcpy`.
//!
//! A device attached to this host's own adb server (USB or tcp) is used as is.
//! Any other device is reached through the node daemon: it opens a loopback port
//! that relays adb connections over the authenticated cluster channel to the hub,
//! and `adb connect 127.0.0.1:<port>` puts it on the local adb server. Against a
//! hub's HTTP API (no node socket) the device's proxy port on the hub is used.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::adb::{AdbClient, AdbDevice, DeviceView};
use crate::cli::{HubClient, NodeInfo};

/// The external programs, overridable with `--adb`/`ADBHUB_ADB` and `--scrcpy`/`ADBHUB_SCRCPY`.
#[derive(Debug, Clone)]
pub struct Tools {
    pub adb: String,
    pub scrcpy: String,
}

impl Tools {
    /// An explicitly chosen `adb` binary (not just the name on `PATH`).
    fn explicit_adb(&self) -> Option<&str> {
        (self.adb != "adb").then_some(self.adb.as_str())
    }
}

/// An error retrying cannot fix (unknown device, a declined confirmation).
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Fatal(pub String);

impl Fatal {
    fn err(msg: impl Into<String>) -> anyhow::Error {
        anyhow::Error::new(Self(msg.into()))
    }
}

// ---- pure helpers ---------------------------------------------------------

/// Whether a typed answer means yes.
pub fn parse_yes(answer: &str) -> bool {
    matches!(answer.trim().to_lowercase().as_str(), "y" | "yes")
}

/// The hub device called `name`: its ID, or its label (case-insensitive).
pub fn find_device<'a>(devices: &'a [DeviceView], name: &str) -> Result<&'a DeviceView> {
    if let Some(d) = devices.iter().find(|d| d.id == name) {
        return Ok(d);
    }
    let want = name.to_lowercase();
    let by_label: Vec<_> = devices
        .iter()
        .filter(|d| d.id.to_lowercase() == want || d.label.to_lowercase() == want)
        .collect();
    match by_label.as_slice() {
        [one] => Ok(one),
        [] => {
            let ids: Vec<_> = devices.iter().map(|d| d.id.as_str()).collect();
            bail!("no device {name:?} (known: {})", ids.join(", "))
        }
        _ => bail!("{name:?} matches several devices; use the device ID"),
    }
}

/// The serial of `view` on this host's own adb server, if it is attached there.
///
/// Connections of ours (`127.0.0.1:<relay port>`, a hub proxy port) never count.
/// By serial first; else by model and device name, but only when that is
/// unambiguous both locally and among the hub's devices.
pub fn local_serial(view: &DeviceView, all: &[DeviceView], locals: &[AdbDevice]) -> Option<String> {
    let proxy_ports: Vec<u16> = all.iter().filter_map(|d| d.proxy_port).collect();
    let ours = |d: &&AdbDevice| {
        d.serial
            .rsplit_once(':')
            .and_then(|(_, p)| p.parse::<u16>().ok())
            .is_some_and(|p| proxy_ports.contains(&p) || d.serial.starts_with("127.0.0.1:"))
    };
    let mut cands: Vec<&AdbDevice> = locals
        .iter()
        .filter(|d| d.is_online())
        .filter(|d| !ours(d))
        .collect();
    cands.sort_by_key(|d| !d.is_usb());
    if let Some(serial) = &view.serial
        && let Some(d) = cands.iter().find(|d| &d.serial == serial)
    {
        return Some(d.serial.clone());
    }
    let (Some(model), Some(device)) = (&view.model, &view.device) else {
        return None;
    };
    let hub_same = all
        .iter()
        .filter(|d| {
            d.online && d.model.as_ref() == Some(model) && d.device.as_ref() == Some(device)
        })
        .count();
    let local_same: Vec<_> = cands
        .iter()
        .filter(|d| d.model.as_ref() == Some(model) && d.device.as_ref() == Some(device))
        .collect();
    match (hub_same, local_same.as_slice()) {
        (1, [one]) => Some(one.serial.clone()),
        _ => None,
    }
}

/// The serial an `adb connect` answer reports, or its error.
pub fn parse_connect_reply(reply: &str, target: &str) -> Result<String> {
    let reply = reply.trim();
    if reply.starts_with("connected to") || reply.starts_with("already connected to") {
        Ok(target.to_owned())
    } else if reply.is_empty() {
        bail!("adb connect {target}: no answer")
    } else {
        bail!("adb connect {target}: {reply}")
    }
}

#[derive(Deserialize)]
struct HyprClient {
    address: String,
    #[serde(default)]
    title: String,
}

/// Address of the Hyprland window titled `title` (`hyprctl -j clients`).
pub fn hypr_window(json: &str, title: &str) -> Option<String> {
    serde_json::from_str::<Vec<HyprClient>>(json)
        .ok()?
        .into_iter()
        .find(|c| c.title == title)
        .map(|c| c.address)
}

#[derive(Deserialize)]
struct NiriWindow {
    id: u64,
    #[serde(default)]
    title: Option<String>,
}

/// ID of the niri window titled `title` (`niri msg --json windows`).
pub fn niri_window(json: &str, title: &str) -> Option<u64> {
    serde_json::from_str::<Vec<NiriWindow>>(json)
        .ok()?
        .into_iter()
        .find(|w| w.title.as_deref() == Some(title))
        .map(|w| w.id)
}

/// Delay before the next reconnect: doubles up to 30 s; a session that ran for
/// a while starts over.
pub fn next_backoff(prev: Duration, ran_for: Duration) -> Duration {
    if ran_for >= Duration::from_secs(10) {
        return Duration::from_secs(1);
    }
    (prev * 2).clamp(Duration::from_secs(1), Duration::from_secs(30))
}

/// What to do when scrcpy ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Ended {
    /// The window was closed: done.
    Clean,
    /// The connection dropped or scrcpy could not start: reconnect.
    Retry,
    /// Killed by a signal (Ctrl-C): stop.
    Interrupted,
}

pub fn classify_exit(code: Option<i32>) -> Ended {
    match code {
        Some(0) => Ended::Clean,
        // 1: start failure, 2: device disconnected.
        Some(_) => Ended::Retry,
        None => Ended::Interrupted,
    }
}

/// The scrcpy flag for the audio choice: scrcpy forwards audio unless told not to.
fn audio_args(audio: bool) -> &'static [&'static str] {
    if audio { &[] } else { &["--no-audio"] }
}

/// `adbhub-scrcpy-<id>.desktop` for a hub device.
pub fn desktop_entry(id: &str, label: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=scrcpy ({label})\nComment=Mirror {label} with scrcpy through adbhub\n\
         Exec=adbhub scrcpy {id}\nIcon=scrcpy\nTerminal=false\nCategories=Utility;\nX-Adbhub-Generated=true\n"
    )
}

const DESKTOP_MARKER: &str = "X-Adbhub-Generated=true";

/// Write one entry per configured device and remove the stale ones adbhub wrote.
pub fn sync_desktop_entries(dir: &Path, devices: &[DeviceView]) -> Result<(usize, usize)> {
    std::fs::create_dir_all(dir)?;
    let mut keep = Vec::new();
    for d in devices.iter().filter(|d| d.configured) {
        let name = format!("adbhub-scrcpy-{}.desktop", d.id);
        std::fs::write(dir.join(&name), desktop_entry(&d.id, &d.label))?;
        keep.push(name);
    }
    let mut removed = 0;
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with("adbhub-scrcpy-")
            && name.ends_with(".desktop")
            && !keep.iter().any(|k| k == name)
            && std::fs::read_to_string(&path).is_ok_and(|c| c.contains(DESKTOP_MARKER))
        {
            std::fs::remove_file(&path)?;
            removed += 1;
        }
    }
    Ok((keep.len(), removed))
}

/// Non-blocking exclusive lock on `path`; `None` when someone else holds it.
pub fn try_lock(path: &Path) -> Result<Option<std::fs::File>> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .with_context(|| format!("opening lock file {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(err)) => Err(err.into()),
    }
}

fn lock_path(device: &str) -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let safe: String = device
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    dir.join(format!("adbhub-scrcpy-{safe}.lock"))
}

// ---- the local adb server -------------------------------------------------

/// `host:port` of this host's adb server (the node daemon's, else the usual env vars).
fn local_adb_addr(node: Option<&NodeInfo>) -> String {
    if let Some(n) = node {
        return n.adb_addr.clone();
    }
    if let Ok(sock) = std::env::var("ADB_SERVER_SOCKET")
        && let Some(addr) = sock.strip_prefix("tcp:")
    {
        return addr.to_owned();
    }
    let host = std::env::var("ANDROID_ADB_SERVER_ADDRESS").unwrap_or_else(|_| "127.0.0.1".into());
    let port = std::env::var("ANDROID_ADB_SERVER_PORT").unwrap_or_else(|_| "5037".into());
    format!("{host}:{port}")
}

/// A yes/no from a graphical dialog (zenity, then kdialog); `None` without either.
async fn dialog_answer(question: &str) -> Option<bool> {
    let programs: [(&str, &[&str]); 2] = [
        ("zenity", &["--question", "--title", "adbhub", "--text"]),
        ("kdialog", &["--title", "adbhub", "--yesno"]),
    ];
    for (program, args) in programs {
        match tokio::process::Command::new(program)
            .args(args)
            .arg(question)
            .stdin(Stdio::null())
            .status()
            .await
        {
            Ok(status) => return Some(status.success()),
            Err(_) => continue,
        }
    }
    None
}

/// Ask "Connect to <label>?": on the terminal when there is one, else in a dialog.
/// `yes` (`--yes`) answers for the user.
async fn confirm_connect(label: &str, yes: bool) -> Result<()> {
    if yes {
        return Ok(());
    }
    let question = format!("Connect to {label}?");
    let answer = if std::io::stdin().is_terminal() && std::io::stderr().is_terminal() {
        eprint!("{question} [y/N] ");
        let line = tokio::task::spawn_blocking(|| {
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            line
        })
        .await?;
        parse_yes(&line)
    } else {
        dialog_answer(&question).await.ok_or_else(|| {
            Fatal::err(format!(
                "connecting to {label} needs your confirmation: run it in a terminal or pass --yes"
            ))
        })?
    };
    anyhow::ensure!(
        answer,
        Fatal(format!("connecting to {label} was not confirmed"))
    );
    Ok(())
}

/// A hub client plus what is needed to reach devices from this host.
pub struct Session {
    pub client: HubClient,
    pub tools: Tools,
    node: Option<NodeInfo>,
    adb: AdbClient,
    /// `--yes`: answer confirmation questions with yes.
    yes: bool,
    /// Confirmed already (once per run: reconnects do not ask again).
    confirmed: AtomicBool,
}

impl Session {
    pub async fn new(client: HubClient, tools: Tools, yes: bool) -> Result<Self> {
        let node = if client.is_node() {
            Some(client.node_info().await?)
        } else {
            None
        };
        let adb = AdbClient::new(local_adb_addr(node.as_ref()));
        Ok(Self {
            client,
            tools,
            node,
            adb,
            yes,
            confirmed: AtomicBool::new(false),
        })
    }

    /// The client of this host's adb server.
    pub fn adb(&self) -> &AdbClient {
        &self.adb
    }

    /// `adb` as a command that talks to this host's adb server.
    pub fn adb_command(&self) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(&self.tools.adb);
        for (k, v) in self.adb_env() {
            command.env(k, v);
        }
        command
    }

    /// Environment that points `adb` and `scrcpy` at the right adb server.
    pub fn adb_env(&self) -> Vec<(&'static str, String)> {
        let mut env = Vec::new();
        if let Some(adb) = self.tools.explicit_adb() {
            env.push(("ADB", adb.to_owned()));
        }
        if let Some(n) = &self.node
            && n.adb_addr != "127.0.0.1:5037"
        {
            env.push(("ADB_SERVER_SOCKET", format!("tcp:{}", n.adb_addr)));
        }
        env
    }

    /// Put the device on this host's adb server and return its serial.
    pub async fn connect(&self, name: &str) -> Result<String> {
        let devices = self.client.devices().await?;
        let view = find_device(&devices, name).map_err(|e| Fatal::err(e.to_string()))?;
        if view.confirm.connect && !self.confirmed.load(Ordering::Relaxed) {
            confirm_connect(&view.label, self.yes).await?;
            self.confirmed.store(true, Ordering::Relaxed);
        }
        let locals = self.adb.list_devices().await.with_context(|| {
            format!(
                "this host's adb server ({}) is not reachable",
                self.adb.addr()
            )
        })?;
        if let Some(serial) = local_serial(view, &devices, &locals) {
            return Ok(serial);
        }
        anyhow::ensure!(view.online, "{} is offline", view.id);
        let target = if self.client.is_node() {
            let port = self.client.proxy_port(&view.id).await?;
            format!("127.0.0.1:{port}")
        } else {
            let port = view
                .proxy_port
                .with_context(|| format!("{} has no proxy port", view.id))?;
            let host = self
                .client
                .http_host()
                .unwrap_or_else(|| "127.0.0.1".into());
            if host.contains(':') {
                format!("[{host}]:{port}")
            } else {
                format!("{host}:{port}")
            }
        };
        let reply = self.adb.connect(&target).await?;
        let serial = parse_connect_reply(&reply, &target)?;
        self.wait_online(&serial).await?;
        Ok(serial)
    }

    /// For each device, its serial on this host's adb server: where it is attached,
    /// else its relay (`127.0.0.1:<port>`) when that is connected.
    pub async fn local_serials(&self, devices: &[DeviceView]) -> Result<Vec<Option<String>>> {
        let locals = self.adb.list_devices().await?;
        let relays = self.client.relays().await.unwrap_or_default();
        Ok(devices
            .iter()
            .map(|d| {
                local_serial(d, devices, &locals).or_else(|| {
                    let target = format!("127.0.0.1:{}", relays.get(&d.id)?);
                    locals
                        .iter()
                        .any(|l| l.serial == target && l.is_online())
                        .then_some(target)
                })
            })
            .collect())
    }

    /// A screenshot of `name`, taken through this host's adb server (so on a node
    /// with the node's own adb and scrcpy).
    pub async fn screenshot(
        &self,
        name: &str,
        mode: crate::screenshot::Mode,
    ) -> Result<crate::screenshot::Shot> {
        let serial = self.connect(name).await?;
        let server = if mode == crate::screenshot::Mode::Screencap {
            None
        } else {
            crate::screenshot::local_server(&self.tools.scrcpy)
                .await
                .ok()
        };
        crate::screenshot::capture(&self.adb, &serial, mode, server.as_ref()).await
    }

    async fn wait_online(&self, serial: &str) -> Result<()> {
        let mut state = String::from("missing");
        for _ in 0..20 {
            if let Some(d) = self
                .adb
                .list_devices()
                .await?
                .into_iter()
                .find(|d| d.serial == serial)
            {
                if d.is_online() {
                    return Ok(());
                }
                state = d.state;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        bail!("{serial} did not come online (state: {state})")
    }

    /// Press `keys` on `name` (`input keyevent`).
    pub async fn press(&self, name: &str, keys: &[crate::keycodes::Key]) -> Result<()> {
        let serial = self.connect(name).await?;
        let out = self
            .adb
            .shell(&serial, &crate::keycodes::command(keys))
            .await?;
        let out = out.trim();
        anyhow::ensure!(out.is_empty(), "{out}");
        Ok(())
    }

    /// The media volume of `name`, after applying `change` when given.
    pub async fn volume(
        &self,
        name: &str,
        change: Option<crate::volume::Change>,
    ) -> Result<crate::volume::Volume> {
        let serial = self.connect(name).await?;
        match change {
            Some(c) => crate::volume::apply(&self.adb, &serial, c).await,
            None => crate::volume::get(&self.adb, &serial).await,
        }
    }

    /// Makes `target`'s media volume follow `source`'s until the future is
    /// dropped or the source stops reporting (see [`crate::volume::follow`]).
    pub async fn follow_volume(
        &self,
        target: &str,
        source: &str,
        on_set: impl FnMut(crate::volume::Volume),
    ) -> Result<()> {
        let target_serial = self.connect(target).await?;
        let source_serial = self.connect(source).await?;
        if target_serial == source_serial {
            bail!("a device cannot follow its own volume");
        }
        crate::volume::follow(&self.adb, &source_serial, &self.adb, &target_serial, on_set).await
    }

    /// `adb -s <serial> shell [cmd...]`, replacing this process.
    pub async fn shell(&self, name: &str, cmd: &[String]) -> Result<std::convert::Infallible> {
        use std::os::unix::process::CommandExt;
        let serial = self.connect(name).await?;
        let mut command = std::process::Command::new(&self.tools.adb);
        command.args(["-s", &serial, "shell"]).args(cmd);
        for (k, v) in self.adb_env() {
            command.env(k, v);
        }
        let err = command.exec();
        bail!("running {}: {err}", self.tools.adb)
    }

    /// `adb -s <serial> shell [cmd...]` as a child (the TUI takes the terminal back
    /// afterwards); the exit code.
    pub async fn shell_status(&self, name: &str, cmd: &[String]) -> Result<i32> {
        let serial = self.connect(name).await?;
        let mut command = std::process::Command::new(&self.tools.adb);
        command.args(["-s", &serial, "shell"]).args(cmd);
        for (k, v) in self.adb_env() {
            command.env(k, v);
        }
        let status = command
            .status()
            .with_context(|| format!("running {}", self.tools.adb))?;
        Ok(status.code().unwrap_or(130))
    }

    /// Focus the scrcpy window of `name`, or run a reconnecting session; the exit code.
    /// `audio` forwards the device's sound (scrcpy's own default); without it
    /// the session runs with `--no-audio`.
    pub async fn scrcpy(
        &self,
        name: &str,
        args: &[String],
        notify: bool,
        audio: bool,
    ) -> Result<i32> {
        let title = format!("scrcpy ({name})");
        if focus_window(&title).await {
            return Ok(0);
        }
        let Some(_lock) = try_lock(&lock_path(name))? else {
            say(true, name, "already connecting");
            crate::style::warn(&format!("{name} is already being connected"));
            return Ok(0);
        };
        let mut backoff = Duration::from_secs(1);
        let mut initial_failures = 0;
        let mut announced = false;
        loop {
            let serial = match self.connect(name).await {
                Ok(serial) => serial,
                Err(err) => {
                    let fatal = err.downcast_ref::<Fatal>().is_some()
                        || (!announced && initial_failures >= 4);
                    crate::style::error(&format!("{err:#}"));
                    if fatal {
                        say(notify, name, &format!("cannot connect: {err}"));
                        return Ok(1);
                    }
                    initial_failures += 1;
                    tokio::time::sleep(backoff).await;
                    backoff = next_backoff(backoff, Duration::ZERO);
                    continue;
                }
            };
            let verb = if announced {
                "reconnected"
            } else {
                "connected"
            };
            crate::style::success(&format!("{verb} to {name} ({serial})"));
            say(notify, name, verb);
            let started = std::time::Instant::now();
            let mut command = tokio::process::Command::new(&self.tools.scrcpy);
            command
                .args(["--serial", &serial, "--window-title", &title])
                .args(audio_args(audio))
                .args(args)
                .stdin(Stdio::null());
            for (k, v) in self.adb_env() {
                command.env(k, v);
            }
            let status = command
                .status()
                .await
                .with_context(|| format!("running {}", self.tools.scrcpy))?;
            announced = true;
            match classify_exit(status.code()) {
                Ended::Clean => return Ok(0),
                Ended::Interrupted => return Ok(130),
                Ended::Retry => {
                    backoff = next_backoff(backoff, started.elapsed());
                    crate::style::warn(&format!(
                        "connection to {name} lost, retrying in {}s",
                        backoff.as_secs()
                    ));
                    say(
                        notify,
                        name,
                        &format!("connection lost, retrying in {}s", backoff.as_secs()),
                    );
                    tokio::time::sleep(backoff).await;
                }
            }
        }
    }
}

/// A desktop notification (best effort).
fn say(enabled: bool, device: &str, text: &str) {
    if !enabled {
        return;
    }
    let _ = std::process::Command::new("notify-send")
        .args(["-a", "adbhub", &format!("scrcpy ({device})"), text])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

async fn run_json(program: &str, args: &[&str]) -> Option<String> {
    let out = tokio::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn run_ok(program: &str, args: &[&str]) -> bool {
    tokio::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
}

/// Focus an existing window titled `title` (Hyprland or niri); whether there was one.
async fn focus_window(title: &str) -> bool {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
        && let Some(json) = run_json("hyprctl", &["-j", "clients"]).await
        && let Some(address) = hypr_window(&json, title)
    {
        return run_ok(
            "hyprctl",
            &["dispatch", "focuswindow", &format!("address:{address}")],
        )
        .await;
    }
    if std::env::var_os("NIRI_SOCKET").is_some()
        && let Some(json) = run_json("niri", &["msg", "--json", "windows"]).await
        && let Some(id) = niri_window(&json, title)
    {
        return run_ok(
            "niri",
            &["msg", "action", "focus-window", "--id", &id.to_string()],
        )
        .await;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(id: &str, serial: Option<&str>, server: Option<&str>) -> DeviceView {
        DeviceView {
            id: id.to_owned(),
            label: id.to_uppercase(),
            configured: true,
            online: true,
            serial: serial.map(str::to_owned),
            state: "device".to_owned(),
            transport: None,
            transports: Vec::new(),
            form_factor: "phone".to_owned(),
            image_url: None,
            model: Some("PIXEL".to_owned()),
            product: None,
            device: Some("pixel".to_owned()),
            proxy_port: Some(15555),
            connect_targets: Vec::new(),
            addresses: Vec::new(),
            commands: Vec::new(),
            can_unlock: false,
            usb_stuck: false,
            server: server.map(str::to_owned),
            confirm: Default::default(),
            relay_index: None,
            relay_port: None,
            auto_stream: false,
        }
    }

    fn local(serial: &str, usb: bool, model: &str) -> AdbDevice {
        AdbDevice {
            serial: serial.to_owned(),
            state: "device".to_owned(),
            usb: usb.then(|| "1-2".to_owned()),
            product: None,
            model: Some(model.to_owned()),
            device: Some(model.to_lowercase()),
            transport_id: None,
            server: None,
        }
    }

    #[test]
    fn finds_devices_by_id_or_label() {
        let devs = vec![view("zf10", None, None), view("px5", None, None)];
        assert_eq!(find_device(&devs, "zf10").unwrap().id, "zf10");
        assert_eq!(find_device(&devs, "PX5").unwrap().id, "px5");
        assert!(
            find_device(&devs, "nope")
                .unwrap_err()
                .to_string()
                .contains("zf10, px5")
        );
    }

    #[test]
    fn local_serial_by_serial() {
        let v = view("px5", Some("ABC"), Some("gk4"));
        let all = vec![v.clone()];
        let locals = vec![local("ABC", true, "PIXEL")];
        assert_eq!(local_serial(&v, &all, &locals).as_deref(), Some("ABC"));
        // Not attached here: nothing.
        assert_eq!(local_serial(&v, &all, &[]), None);
        // Offline locally: nothing.
        let mut off = local("ABC", true, "PIXEL");
        off.state = "offline".to_owned();
        assert_eq!(local_serial(&v, &all, &[off]), None);
    }

    #[test]
    fn local_serial_ignores_our_own_relays() {
        let v = view("px5", Some("ABC"), Some("hub"));
        let all = vec![v.clone()];
        let locals = vec![
            local("127.0.0.1:41234", false, "PIXEL"),
            local("hub.example:15555", false, "PIXEL"),
        ];
        assert_eq!(local_serial(&v, &all, &locals), None);
    }

    #[test]
    fn local_serial_by_model_only_when_unambiguous() {
        let v = view("px5", Some("HUBSERIAL"), None);
        let locals = vec![local("LOCALSERIAL", true, "PIXEL")];
        assert_eq!(
            local_serial(&v, std::slice::from_ref(&v), &locals).as_deref(),
            Some("LOCALSERIAL")
        );
        // Two such phones on the hub: ambiguous.
        let w = view("px6", Some("OTHER"), None);
        assert_eq!(local_serial(&v, &[v.clone(), w], &locals), None);
        // Two such phones here: ambiguous.
        let locals = vec![local("A", true, "PIXEL"), local("B", true, "PIXEL")];
        assert_eq!(local_serial(&v, std::slice::from_ref(&v), &locals), None);
    }

    #[test]
    fn parses_typed_answers() {
        assert!(parse_yes("y\n"));
        assert!(parse_yes(" YES "));
        assert!(!parse_yes("\n"));
        assert!(!parse_yes("n"));
        assert!(!parse_yes("yep"));
    }

    #[tokio::test]
    async fn yes_flag_confirms_and_fatal_errors_are_marked() {
        assert!(confirm_connect("P11", true).await.is_ok());
        let err = find_device(&[], "x")
            .map_err(|e| Fatal::err(e.to_string()))
            .unwrap_err();
        assert!(err.downcast_ref::<Fatal>().is_some());
    }

    #[test]
    fn parses_connect_replies() {
        let t = "127.0.0.1:4000";
        assert_eq!(
            parse_connect_reply("connected to 127.0.0.1:4000\n", t).unwrap(),
            t
        );
        assert_eq!(
            parse_connect_reply("already connected to 127.0.0.1:4000", t).unwrap(),
            t
        );
        let err = parse_connect_reply("failed to connect to '127.0.0.1:4000'", t).unwrap_err();
        assert!(err.to_string().contains("failed to connect"));
    }

    #[test]
    fn finds_windows_by_exact_title() {
        let hypr = r#"[{"address":"0xaa","title":"scrcpy (zf10)","class":"scrcpy"},
                       {"address":"0xbb","title":"scrcpy (zf10) - notes"}]"#;
        assert_eq!(hypr_window(hypr, "scrcpy (zf10)").as_deref(), Some("0xaa"));
        assert_eq!(hypr_window(hypr, "scrcpy (px5)"), None);
        assert_eq!(hypr_window("not json", "x"), None);
        let niri = r#"[{"id":3,"title":"term","app_id":"foot"},{"id":7,"title":"scrcpy (zf10)","app_id":"scrcpy"},{"id":9,"title":null}]"#;
        assert_eq!(niri_window(niri, "scrcpy (zf10)"), Some(7));
        assert_eq!(niri_window(niri, "other"), None);
    }

    #[test]
    fn backoff_doubles_to_thirty_seconds_and_resets() {
        let s = Duration::from_secs;
        assert_eq!(next_backoff(s(1), s(0)), s(2));
        assert_eq!(next_backoff(s(16), s(1)), s(30));
        assert_eq!(next_backoff(s(30), s(1)), s(30));
        assert_eq!(next_backoff(s(30), s(60)), s(1));
    }

    #[test]
    fn audio_is_off_unless_asked_for() {
        assert_eq!(audio_args(false), ["--no-audio"]);
        assert!(audio_args(true).is_empty());
    }

    #[test]
    fn classifies_scrcpy_exits() {
        assert_eq!(classify_exit(Some(0)), Ended::Clean);
        assert_eq!(classify_exit(Some(1)), Ended::Retry);
        assert_eq!(classify_exit(Some(2)), Ended::Retry);
        assert_eq!(classify_exit(None), Ended::Interrupted);
    }

    #[test]
    fn lock_is_exclusive() {
        let path = std::env::temp_dir().join(format!("adbhub-lock-test-{}", std::process::id()));
        let first = try_lock(&path).unwrap();
        assert!(first.is_some());
        assert!(try_lock(&path).unwrap().is_none());
        drop(first);
        assert!(try_lock(&path).unwrap().is_some());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn desktop_entries_are_synced() {
        let dir = std::env::temp_dir().join(format!("adbhub-desktop-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut gone = view("gone", None, None);
        gone.label = "Gone".to_owned();
        let devs = vec![view("zf10", None, None), gone.clone()];
        assert_eq!(sync_desktop_entries(&dir, &devs).unwrap(), (2, 0));
        let text = std::fs::read_to_string(dir.join("adbhub-scrcpy-zf10.desktop")).unwrap();
        assert!(text.contains("Exec=adbhub scrcpy zf10"));
        assert!(text.contains("Name=scrcpy (ZF10)"));
        // A foreign file with the same prefix is left alone; a stale generated one goes.
        std::fs::write(dir.join("adbhub-scrcpy-mine.desktop"), "[Desktop Entry]\n").unwrap();
        assert_eq!(sync_desktop_entries(&dir, &devs[..1]).unwrap(), (1, 1));
        assert!(dir.join("adbhub-scrcpy-mine.desktop").exists());
        assert!(!dir.join("adbhub-scrcpy-gone.desktop").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
