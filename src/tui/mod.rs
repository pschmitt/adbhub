//! `adbhub tui`: a device picker for the hub or, on a node, for the local socket,
//! with the device's screen and an embedded shell next to it.
//!
//! Every device is reached through this host's adb server, resolved the way
//! `adbhub connect` does (local USB or tcp, or the node's relay), so the hub and a
//! node behave the same.

mod apps;
mod embed;
mod keys;
mod layout;
mod logcat;
mod notifs;
mod panes;
mod scan;
mod screen;
mod shell;
mod view;

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use image::DynamicImage;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui_image::picker::Picker;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::cli::HubClient;
use crate::connect::{Session, Tools};
use crate::screenshot::{self, Mode};
use crate::style::Style;
use notifs::{Act as NotifAct, NotifView};
use panes::{ScreenView, Ui};
use scan::{Act as ScanAct, ScanView};
use screen::{Gesture, Input, coalesce, key_input, tv_key};
use shell::{Shell, encode_key};
use view::{Action, Ask, Focus, Level, Model, Tab, Theme};

const REFRESH_EVERY: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(4);
/// At most four frames a second; slower when `screencap` is.
const FRAME_EVERY: Duration = Duration::from_millis(250);

type Term = Terminal<CrosstermBackend<io::Stdout>>;

/// Fetch the devices (and, on a node, their local serials) into the model.
async fn refresh(client: &HubClient, tools: &Tools, m: &mut Model) {
    let fetched = tokio::time::timeout(REQUEST_TIMEOUT, client.devices()).await;
    match fetched {
        Ok(Ok(devices)) => {
            m.error = None;
            m.serials = vec![None; devices.len()];
            if client.is_node()
                && let Ok(session) = Session::new(client.clone(), tools.clone(), false).await
                && let Ok(serials) = session.local_serials(&devices).await
            {
                m.serials = serials;
            }
            m.devices = devices;
            m.clamp();
        }
        Ok(Err(err)) => m.error = Some(format!("{err:#}")),
        Err(_) => m.error = Some("the request timed out".to_owned()),
    }
    m.loaded = true;
}

fn suspend(terminal: &mut Term) -> Result<()> {
    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        DisableMouseCapture,
        LeaveAlternateScreen
    )?;
    terminal.show_cursor()?;
    Ok(())
}

fn resume(terminal: &mut Term) -> Result<()> {
    enable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        EnterAlternateScreen,
        EnableMouseCapture
    )?;
    terminal.clear()?;
    Ok(())
}

/// What the screen grabber sends.
enum FrameMsg {
    Image(DynamicImage),
    Error(String),
}

/// `adb exec-out screencap -p` in a loop, at most four frames a second.
async fn grab_frames(
    adb: String,
    env: Vec<(String, String)>,
    serial: String,
    tx: mpsc::UnboundedSender<FrameMsg>,
) {
    loop {
        let started = Instant::now();
        let output = tokio::process::Command::new(&adb)
            .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .args(["-s", &serial, "exec-out", "screencap", "-p"])
            .stdin(Stdio::null())
            .output()
            .await;
        let msg = match output {
            Ok(out) if out.status.success() => {
                match tokio::task::spawn_blocking(move || image::load_from_memory(&out.stdout))
                    .await
                {
                    Ok(Ok(img)) => FrameMsg::Image(img),
                    _ => FrameMsg::Error("cannot decode the screenshot".to_owned()),
                }
            }
            Ok(out) => FrameMsg::Error(
                String::from_utf8_lossy(&out.stderr)
                    .trim()
                    .lines()
                    .next()
                    .unwrap_or("screencap failed")
                    .to_owned(),
            ),
            Err(err) => FrameMsg::Error(format!("running {adb}: {err}")),
        };
        let failed = matches!(msg, FrameMsg::Error(_));
        if tx.send(msg).is_err() {
            return;
        }
        let pause = if failed {
            Duration::from_secs(2)
        } else {
            FRAME_EVERY.saturating_sub(started.elapsed())
        };
        tokio::time::sleep(pause).await;
    }
}

/// A persistent `adb shell` that `input` commands are written to, so a tap does not
/// pay for starting `adb` each time.
struct InputShell {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
}

impl InputShell {
    fn spawn(session: &Session, serial: &str) -> Result<Self> {
        let mut child = session
            .adb_command()
            .args(["-s", serial, "shell"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("starting adb shell for input")?;
        let stdin = child.stdin.take().context("no stdin")?;
        Ok(Self { child, stdin })
    }

    async fn send(&mut self, input: &Input) -> Result<()> {
        self.stdin
            .write_all(format!("{}\n", input.command()).as_bytes())
            .await?;
        self.stdin.flush().await?;
        Ok(())
    }
}

impl Drop for InputShell {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

/// The device the panes are connected to.
struct Live {
    device: String,
    serial: String,
    session: Session,
    input: Option<InputShell>,
    grabber: Option<JoinHandle<()>>,
    frames: mpsc::UnboundedReceiver<FrameMsg>,
    frame_tx: mpsc::UnboundedSender<FrameMsg>,
}

impl Live {
    /// Start the screencap loop (the fallback of the scrcpy video).
    fn start_grabber(&mut self) {
        if self.grabber.is_some() {
            return;
        }
        let env = self
            .session
            .adb_env()
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
        self.grabber = Some(tokio::spawn(grab_frames(
            self.session.tools.adb.clone(),
            env,
            self.serial.clone(),
            self.frame_tx.clone(),
        )));
    }

    fn stop_grabber(&mut self) {
        if let Some(handle) = self.grabber.take() {
            handle.abort();
        }
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.stop_grabber();
    }
}

/// What the scan requests running in the background send back.
enum ScanMsg {
    /// Only the count of new devices (the marker, while the view is closed).
    Badge(usize),
    Overview(Result<crate::scan::api::Overview, String>),
    Progress(crate::scan::scanner::Progress),
    /// A scan ended: a summary, or why it failed.
    Done(Result<String, String>),
    Notice(Level, String),
}

/// What the notification requests running in the background send back.
enum NotifMsg {
    Loaded {
        device: String,
        result: Result<(Vec<crate::notifications::Item>, crate::cli::NotifRules), String>,
    },
    Notice(Level, String),
    /// Something changed on the hub: load the list again.
    Reload,
}

/// What the app view's background requests send back.
enum AppsMsg {
    Loaded {
        device: String,
        catalog: Result<Vec<crate::apps::RemoteApp>, String>,
        facts: Result<Vec<crate::apps::inventory::AppFacts>, String>,
    },
    /// The upload of file `index` (of `size` bytes) started.
    Uploading {
        index: usize,
        size: u64,
    },
    Staged(Result<Vec<crate::apk::api::UploadInfo>, String>),
    Installed(Result<Vec<crate::apk::api::InstallResultInfo>, String>),
    Notice(Level, String),
    /// An action worked: show its effect now, the reload reconciles it.
    Applied {
        device: String,
        action: crate::apps::admin::AppAction,
        package: String,
    },
    Reload,
    /// The hub's refresh count of a device's app list.
    Generation {
        device: String,
        generation: Option<u64>,
    },
}

struct App {
    apps_tx: mpsc::UnboundedSender<AppsMsg>,
    apps_rx: mpsc::UnboundedReceiver<AppsMsg>,
    /// The running upload of the app view.
    apps_upload: Option<tokio::task::JoinHandle<()>>,
    scan_tx: mpsc::UnboundedSender<ScanMsg>,
    scan_rx: mpsc::UnboundedReceiver<ScanMsg>,
    notif_tx: mpsc::UnboundedSender<NotifMsg>,
    notif_rx: mpsc::UnboundedReceiver<NotifMsg>,
    /// Stored last pictures of offline devices, decoded in the background.
    shot_tx: mpsc::UnboundedSender<(String, Option<(DynamicImage, u64)>)>,
    shot_rx: mpsc::UnboundedReceiver<(String, Option<(DynamicImage, u64)>)>,
    client: HubClient,
    tools: Tools,
    theme: Theme,
    m: Model,
    ui: Ui,
    live: Option<Live>,
    /// Devices whose `confirm.connect` was answered yes in this run.
    confirmed: HashSet<String>,
    gesture: Gesture,
    dirty: bool,
    /// The unlock the user just said yes to (`confirm.unlock`).
    unlock_confirmed: bool,
    /// `P` on the Info tab: take a screenshot once the key is handled.
    want_shot: bool,
    /// Holds a bare Esc back in the Screen and Shell panes, for Esc Esc.
    escape: keys::EscapeGate,
    /// The device whose media volume others follow (`V` in the menu).
    volume_source: Option<String>,
    /// Devices whose volume follows `volume_source`, by device name.
    follows: HashMap<String, tokio::task::JoinHandle<()>>,
    /// What the follows report (a change, why one stopped).
    follow_tx: mpsc::UnboundedSender<(String, Level, String)>,
    follow_rx: mpsc::UnboundedReceiver<(String, Level, String)>,
}

impl App {
    fn draw(&mut self, terminal: &mut Term) -> Result<()> {
        // The video is shown only when the Screen pane draws it this frame.
        if let Some(viewer) = self.ui.screen.as_mut().and_then(|s| s.viewer.as_mut()) {
            viewer.hide_image();
        }
        terminal.draw(|f| view::draw(f, &self.m, &self.theme, &mut self.ui))?;
        // Terminal graphics go out after the frame's text.
        if let Some(viewer) = self.ui.screen.as_mut().and_then(|s| s.viewer.as_mut()) {
            viewer.draw_image();
        }
        self.dirty = false;
        Ok(())
    }

    /// Reach `name` through this host's adb server, like `adbhub connect`.
    async fn connect(&mut self, name: &str) -> Result<()> {
        if self.live.as_ref().is_some_and(|l| l.device == name) {
            return Ok(());
        }
        // A confirmation was answered in the dialog already (or was not needed).
        let session = Session::new(self.client.clone(), self.tools.clone(), true).await?;
        let serial = session.connect(name).await?;
        let (frame_tx, frames) = mpsc::unbounded_channel();
        self.ui.screen = None;
        self.live = Some(Live {
            device: name.to_owned(),
            serial,
            session,
            input: None,
            grabber: None,
            frames,
            frame_tx,
        });
        Ok(())
    }

    /// Show the screen or open a shell for `name` in the right pane.
    async fn open(&mut self, terminal: &Term, name: &str, action: Action) -> Result<()> {
        self.connect(name).await?;
        let live = self.live.as_mut().context("not connected")?;
        match action {
            Action::OpenScreen => {
                self.m.tab = Tab::Screen;
                // A new pane, or one on the screencap fallback that is tried again:
                // start the scrcpy video.
                let retry = self
                    .ui
                    .screen
                    .as_ref()
                    .is_none_or(|s| s.device != name || s.fallback.is_some());
                if retry {
                    let opts = embed::options(&live.session, &live.serial).await;
                    let mut screen = ScreenView::new(name);
                    screen.viewer = Some(embed::viewer(opts));
                    screen.watcher = Some(crate::vibration::spawn(
                        live.session.adb().clone(),
                        live.serial.clone(),
                    ));
                    self.ui.screen = Some(screen);
                    live.stop_grabber();
                }
            }
            Action::OpenShell => {
                self.m.tab = Tab::Shell;
                let running = self
                    .ui
                    .shells
                    .get(name)
                    .is_some_and(|s| !s.exited.load(std::sync::atomic::Ordering::Relaxed));
                if !running {
                    let size = terminal.size()?;
                    let area = ratatui::layout::Rect::new(0, 0, size.width, size.height);
                    // As the pane will be (it follows the layout on every draw).
                    self.m.focus = Focus::Pane;
                    let pane = layout::Plan::new(area, &self.m)
                        .pane_inner()
                        .unwrap_or_default();
                    let env = live.session.adb_env();
                    let shell = Shell::spawn(
                        &live.session.tools.adb,
                        &env,
                        &["-s", &live.serial, "shell"],
                        pane.height.max(5),
                        pane.width.max(20),
                    )?;
                    self.ui.shells.insert(name.to_owned(), shell);
                }
            }
            Action::OpenLogcat => {
                self.m.tab = Tab::Logcat;
                self.ensure_logcat(name).await?;
            }
            _ => {}
        }
        self.m.focus = Focus::Pane;
        Ok(())
    }

    /// Start (or keep) the log stream of `name`, with the view's filters.
    /// " 7/15 (47%), muted" for the notice after a volume key; empty when the
    /// volume cannot be read.
    async fn volume_text(&self, name: &str) -> String {
        let Ok(session) = Session::new(self.client.clone(), self.tools.clone(), true).await else {
            return String::new();
        };
        match session.volume(name, None).await {
            Ok(v) => format!(
                " {}/{} ({}%){}",
                v.level,
                v.max,
                v.percent(),
                if v.muted { ", muted" } else { "" }
            ),
            Err(_) => String::new(),
        }
    }

    async fn ensure_logcat(&mut self, name: &str) -> Result<()> {
        let running = self.ui.logs.get(name).is_some_and(|v| v.running());
        if running {
            return Ok(());
        }
        let live = self.live.as_ref().context("not connected")?;
        let adb = live.session.adb().clone();
        let serial = live.serial.clone();
        let view = self.ui.logs.entry(name.to_owned()).or_default();
        if view.catalog.is_empty() {
            view.catalog = crate::logcat::cli::catalog(&live.session, name, &serial).await;
        }
        let clock = crate::logcat::stream::device_clock(&adb, &serial).await;
        let plan = match view.opts.to_query().compile(&clock) {
            Ok(p) => p,
            Err(err) => {
                view.fail(format!("{err:#}"));
                return Ok(());
            }
        };
        let (tx, rx) = mpsc::channel(64);
        let task = tokio::spawn(crate::logcat::stream::run(
            adb, serial, plan, clock, tx, true,
        ));
        view.attach(rx, task);
        Ok(())
    }

    /// `connect`, `scrcpy` or a full-screen `shell` with the terminal handed back.
    async fn run_external(
        &mut self,
        terminal: &mut Term,
        action: Action,
        name: &str,
    ) -> Result<(Level, String)> {
        suspend(terminal)?;
        let result = async {
            let session = Session::new(self.client.clone(), self.tools.clone(), true).await?;
            match action {
                Action::Connect => session
                    .connect(name)
                    .await
                    .map(|serial| format!("connected {name} ({serial})")),
                Action::Scrcpy => session
                    .scrcpy(name, &[], false, false)
                    .await
                    .map(|code| format!("scrcpy for {name} ended ({code})")),
                _ => session
                    .shell_status(name, &[])
                    .await
                    .map(|code| format!("shell on {name} ended ({code})")),
            }
        }
        .await;
        resume(terminal)?;
        Ok(match result {
            Ok(text) => (Level::Ok, text),
            Err(err) => (Level::Err, format!("{err:#}")),
        })
    }

    /// Run `action` for the selected device, asking first when it needs a yes.
    async fn act(&mut self, terminal: &mut Term, action: Action) -> Result<()> {
        let Some(device) = self.m.selected_device() else {
            return Ok(());
        };
        let name = device.id.clone();
        let label = device.label.clone();
        let device_online = device.online;
        let ask_connect = device.confirm.connect
            && !self.confirmed.contains(&name)
            && action.needs_connect_confirmation();
        // An unlock never happens by itself: with `confirm.unlock` the user says yes first.
        let ask_unlock =
            action == Action::Unlock && device.confirm.unlock && !self.unlock_confirmed;
        self.unlock_confirmed = false;
        if ask_connect || ask_unlock {
            self.m.ask = Some(Ask {
                action,
                device: name,
                label,
            });
            return Ok(());
        }
        match action {
            Action::OpenScreen | Action::OpenShell | Action::OpenLogcat => {
                self.m.notify(Level::Info, format!("connecting {label}"));
                self.draw(terminal)?;
                match self.open(terminal, &name, action).await {
                    Ok(()) => self.m.notice = None,
                    Err(err) => self.m.notify(Level::Err, format!("{err:#}")),
                }
            }
            Action::Screenshot if !device_online => {
                // Offline: the stored last picture instead of a new capture.
                let saved = match self.client.lastshot(&name).await {
                    Ok(Some((jpeg, at))) => {
                        screenshot::save_jpeg_to_pictures(&name, at, &jpeg).await
                    }
                    Ok(None) => Err(anyhow::anyhow!("no stored screenshot of {label}")),
                    Err(err) => Err(err),
                };
                match saved {
                    Ok(path) => self.m.notify(
                        Level::Ok,
                        format!("saved {} (last screenshot, offline)", path.display()),
                    ),
                    Err(err) => self.m.notify(Level::Err, format!("{err:#}")),
                }
            }
            Action::Screenshot => {
                self.m
                    .notify(Level::Info, format!("taking a screenshot of {label}"));
                self.draw(terminal)?;
                let session = Session::new(self.client.clone(), self.tools.clone(), true).await;
                let shot = match session {
                    Ok(session) => session.screenshot(&name, Mode::Auto).await,
                    Err(err) => Err(err),
                };
                match shot {
                    Ok(shot) => match screenshot::save_to_pictures(&name, &shot.png).await {
                        Ok(path) => self.m.notify(
                            Level::Ok,
                            format!("saved {} {}", path.display(), shot.describe()),
                        ),
                        Err(err) => self.m.notify(Level::Err, format!("{err:#}")),
                    },
                    Err(err) => self.m.notify(Level::Err, format!("{err:#}")),
                }
            }
            Action::Press(key) => {
                let session = Session::new(self.client.clone(), self.tools.clone(), true).await;
                let result = match session {
                    Ok(session) => session.press(&name, &[key]).await,
                    Err(err) => Err(err),
                };
                match result {
                    Ok(()) => {
                        // The volume keys say where the volume stands now.
                        let now = if matches!(key.code, 24 | 25 | 164) {
                            self.volume_text(&name).await
                        } else {
                            String::new()
                        };
                        self.m
                            .notify(Level::Ok, format!("{}: {label}{now}", key.help));
                    }
                    Err(err) => self.m.notify(Level::Err, format!("{err:#}")),
                }
            }
            Action::SetVolumeSource => {
                self.volume_source = Some(name.clone());
                self.m.notify(
                    Level::Ok,
                    format!("{label} is the volume source: f on another device follows it"),
                );
            }
            Action::FollowVolume => {
                if let Some(task) = self.follows.remove(&name) {
                    task.abort();
                    self.m
                        .notify(Level::Ok, format!("{label}: volume no longer follows"));
                } else if let Some(source) = self.volume_source.clone().filter(|s| *s != name) {
                    let (client, tools, tx) = (
                        self.client.clone(),
                        self.tools.clone(),
                        self.follow_tx.clone(),
                    );
                    let (target, who) = (name.clone(), label.to_string());
                    let task = tokio::spawn(async move {
                        let result = async {
                            let session = Session::new(client, tools, true).await?;
                            let tx2 = tx.clone();
                            let (t, w) = (target.clone(), who.clone());
                            session
                                .follow_volume(&target, &source, move |v| {
                                    let _ = tx2.send((
                                        t.clone(),
                                        Level::Info,
                                        format!(
                                            "{w}: volume {}/{} ({}%)",
                                            v.level,
                                            v.max,
                                            v.percent()
                                        ),
                                    ));
                                })
                                .await
                        }
                        .await;
                        if let Err(err) = result {
                            let _ = tx.send((
                                target,
                                Level::Err,
                                format!("{who}: volume follow stopped: {err:#}"),
                            ));
                        }
                    });
                    self.follows.insert(name.clone(), task);
                    self.m.notify(
                        Level::Ok,
                        format!(
                            "{label}: volume follows {}",
                            self.volume_source.as_deref().unwrap_or("")
                        ),
                    );
                } else {
                    self.m.notify(
                        Level::Err,
                        "pick another device as the volume source first (V in its menu)",
                    );
                }
            }
            Action::ShowVolume => {
                let text = self.volume_text(&name).await;
                if text.is_empty() {
                    self.m
                        .notify(Level::Err, format!("{label}: cannot read the volume"));
                } else {
                    self.m.notify(Level::Info, format!("{label}: volume{text}"));
                }
            }
            Action::Unlock => {
                self.m.notify(Level::Info, format!("unlocking {label}"));
                self.draw(terminal)?;
                match self.client.unlock(&name).await {
                    Ok(()) => self.m.notify(Level::Ok, format!("unlocked {label}")),
                    Err(err) => self.m.notify(Level::Err, format!("{err:#}")),
                }
            }
            Action::Disconnect => match self.client.disconnect(&name).await {
                Ok(_) => {
                    self.m.notify(Level::Ok, format!("disconnected {label}"));
                    refresh(&self.client, &self.tools, &mut self.m).await;
                }
                Err(err) => self.m.notify(Level::Err, format!("{err:#}")),
            },
            Action::CopyId => {
                embed::copy_to_terminal(&name);
                self.m.notify(Level::Ok, format!("copied {name}"));
            }
            Action::Connect | Action::Scrcpy | Action::Shell => {
                let (level, text) = self.run_external(terminal, action, &name).await?;
                self.m.notify(level, text);
                refresh(&self.client, &self.tools, &mut self.m).await;
            }
            _ => {}
        }
        Ok(())
    }

    /// Frames and shell output that arrived since the last pass.
    fn poll_panes(&mut self) {
        let selected = self.m.selected_device().map(|d| d.id.clone());
        let want_screen = self.m.tab == Tab::Screen
            && selected.is_some()
            && selected == self.live.as_ref().map(|l| l.device.clone());
        if let Some(live) = self.live.as_mut() {
            // No frames for a device that is not on show.
            if !want_screen {
                live.stop_grabber();
            }
            if let Some(screen) = self.ui.screen.as_mut()
                && let Some(viewer) = screen.viewer.as_mut()
            {
                if want_screen {
                    viewer.start();
                    viewer.pump();
                    if let Some(text) = viewer.take_clipboard() {
                        embed::copy_to_terminal(&text);
                    }
                    if let Some(reason) = viewer.ended().map(str::to_owned) {
                        // The video failed: show the screencap picture and why.
                        viewer.stop();
                        screen.viewer = None;
                        screen.status = "connecting".to_owned();
                        screen.fallback = Some(format!("scrcpy video: {reason}"));
                        live.start_grabber();
                    }
                    self.dirty = true;
                } else if viewer.running() {
                    viewer.stop();
                    self.dirty = true;
                }
            }
            if let Some(screen) = self.ui.screen.as_mut()
                && let Some(watcher) = screen.watcher.as_mut()
            {
                while let Ok(update) = watcher.rx.try_recv() {
                    match update {
                        crate::vibration::Update::Event(event) => {
                            // A pulse is over when it is reported: no indicator.
                            screen.vibrating = event == crate::vibration::Event::On;
                        }
                        // Android before 12, or no vibrator: no indicator.
                        crate::vibration::Update::Unavailable(_) => {
                            screen.vibrating = false;
                            screen.watcher = None;
                            break;
                        }
                    }
                    self.dirty = true;
                }
            }
            let mut latest = None;
            while let Ok(msg) = live.frames.try_recv() {
                match msg {
                    FrameMsg::Image(img) => latest = Some(img),
                    FrameMsg::Error(err) => {
                        if let Some(screen) = self.ui.screen.as_mut() {
                            screen.status = err;
                            screen.proto = None;
                            self.dirty = true;
                        }
                    }
                }
            }
            if let Some(img) = latest {
                let device = live.device.clone();
                self.ui.set_frame(&device, img);
                self.dirty = true;
            }
        }
        for view in self.ui.logs.values_mut() {
            if view.pump() {
                self.dirty = true;
            }
        }
        for shell in self.ui.shells.values() {
            if shell
                .dirty
                .swap(false, std::sync::atomic::Ordering::Relaxed)
            {
                self.dirty = true;
            }
        }
    }

    /// The Screen tab of an offline device shows the hub's stored last picture:
    /// ask for it once, and ask again after the device was online in between.
    fn poll_lastshots(&mut self) {
        let online: Vec<String> = self
            .m
            .devices
            .iter()
            .filter(|d| d.online)
            .map(|d| d.id.clone())
            .collect();
        self.ui.lastshots.retain(|id, _| !online.contains(id));
        while let Ok((device, shot)) = self.shot_rx.try_recv() {
            self.ui.set_lastshot(&device, shot);
            self.dirty = true;
        }
        let Some(d) = self.m.selected_device() else {
            return;
        };
        if self.m.tab != Tab::Screen
            || d.online
            || self.client.is_node()
            || self.ui.lastshots.contains_key(&d.id)
        {
            return;
        }
        let id = d.id.clone();
        self.ui.lastshots.insert(id.clone(), Default::default());
        let (client, tx) = (self.client.clone(), self.shot_tx.clone());
        tokio::spawn(async move {
            let shot = match client.lastshot(&id).await {
                Ok(Some((jpeg, at))) => tokio::task::spawn_blocking(move || {
                    image::load_from_memory(&jpeg).ok().map(|img| (img, at))
                })
                .await
                .ok()
                .flatten(),
                _ => None,
            };
            let _ = tx.send((id, shot));
        });
    }

    /// Fetch the cached scan results into the scan view.
    fn load_scan(&self) {
        let (client, tx) = (self.client.clone(), self.scan_tx.clone());
        tokio::spawn(async move {
            let overview = client.scan_overview().await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(ScanMsg::Overview(overview));
        });
    }

    /// Look for the count of new devices, for the marker on `n`.
    fn load_scan_badge(&self) {
        let (client, tx) = (self.client.clone(), self.scan_tx.clone());
        tokio::spawn(async move {
            if let Ok(o) = client.scan_overview().await {
                let _ = tx.send(ScanMsg::Badge(o.new));
            }
        });
    }

    /// Start a scan from `host` (`None`: the hub's own).
    fn start_scan(&self, host: Option<String>) {
        use crate::scan::api::{ScanEvent, ScanRequest};
        let (client, tx) = (self.client.clone(), self.scan_tx.clone());
        tokio::spawn(async move {
            let req = ScanRequest {
                host,
                ..ScanRequest::default()
            };
            let progress = tx.clone();
            let done = client
                .scan_run(&req, |ev| {
                    if let ScanEvent::Progress(p) = ev {
                        let _ = progress.send(ScanMsg::Progress(p.clone()));
                    }
                })
                .await
                .map(|o| format!("{} on {} · {} new", o.results.len(), o.host, o.new))
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(ScanMsg::Done(done));
        });
    }

    /// Run `request` in the background; its outcome becomes a notice and the results reload.
    fn scan_request<F>(&self, request: impl FnOnce(HubClient) -> F + Send + 'static)
    where
        F: std::future::Future<Output = Result<String>> + Send + 'static,
    {
        let (client, tx) = (self.client.clone(), self.scan_tx.clone());
        tokio::spawn(async move {
            let msg = match request(client.clone()).await {
                Ok(text) => ScanMsg::Notice(Level::Ok, text),
                Err(err) => ScanMsg::Notice(Level::Err, format!("{err:#}")),
            };
            let _ = tx.send(msg);
            let overview = client.scan_overview().await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(ScanMsg::Overview(overview));
        });
    }

    /// Open the scan view.
    fn open_scan(&mut self) {
        self.m.scan = Some(ScanView::default());
        self.m.notice = None;
        self.load_scan();
    }

    /// Results of the background requests since the last pass.
    fn poll_scan(&mut self) {
        while let Ok(msg) = self.scan_rx.try_recv() {
            self.dirty = true;
            match msg {
                ScanMsg::Badge(n) => self.m.scan_new = n,
                ScanMsg::Overview(Ok(o)) => {
                    self.m.scan_new = o.new;
                    if let Some(v) = self.m.scan.as_mut() {
                        v.set_overview(o);
                    }
                }
                ScanMsg::Overview(Err(e)) => {
                    if let Some(v) = self.m.scan.as_mut() {
                        v.error = Some(e);
                    }
                }
                ScanMsg::Progress(p) => {
                    if let Some(v) = self.m.scan.as_mut() {
                        v.progress = Some(p);
                    }
                }
                ScanMsg::Done(result) => {
                    if let Some(v) = self.m.scan.as_mut() {
                        v.progress = None;
                    }
                    match result {
                        Ok(text) => self.m.notify(Level::Ok, format!("scan done: {text}")),
                        Err(e) => self.m.notify(Level::Err, e),
                    }
                    self.load_scan();
                }
                ScanMsg::Notice(level, text) => self.m.notify(level, text),
            }
        }
    }

    /// Open the notification view of the selected device.
    fn open_notifs(&mut self) {
        let Some(d) = self.m.selected_device() else {
            return;
        };
        if !d.online {
            self.m
                .notify(Level::Info, format!("{} is offline", d.label));
            return;
        }
        self.m.notifs = Some(NotifView::new(&d.id, &d.label));
        self.m.notice = None;
        self.load_notifs();
    }

    /// Fetch the notifications and what is hidden, with the view's filters.
    fn load_notifs(&self) {
        let Some(v) = self.m.notifs.as_ref() else {
            return;
        };
        let (client, tx, device, filter) = (
            self.client.clone(),
            self.notif_tx.clone(),
            v.device.clone(),
            v.filter,
        );
        tokio::spawn(async move {
            let result = async {
                let items = client.notifications(&device, filter).await?;
                let rules = client.notification_rules(&device).await?;
                anyhow::Ok((items, rules))
            }
            .await
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(NotifMsg::Loaded { device, result });
        });
    }

    /// Run `request` in the background; its outcome becomes a notice and the list reloads.
    fn notif_request<F>(&self, request: impl FnOnce(HubClient) -> F + Send + 'static)
    where
        F: std::future::Future<Output = Result<String>> + Send + 'static,
    {
        let (client, tx) = (self.client.clone(), self.notif_tx.clone());
        tokio::spawn(async move {
            let msg = match request(client).await {
                Ok(text) => NotifMsg::Notice(Level::Ok, text),
                Err(err) => NotifMsg::Notice(Level::Err, format!("{err:#}")),
            };
            let _ = tx.send(msg);
            let _ = tx.send(NotifMsg::Reload);
        });
    }

    /// Sends the dismissals that waited for an undo to the device.
    fn send_dismissals(&self, items: Vec<crate::notifications::Item>) {
        let Some(v) = self.m.notifs.as_ref() else {
            return;
        };
        let device = v.device.clone();
        self.send_dismissals_for(device, items);
    }

    fn send_dismissals_for(&self, device: String, items: Vec<crate::notifications::Item>) {
        if items.is_empty() {
            return;
        }
        self.notif_request(move |c| async move {
            let mut failed = Vec::new();
            for i in &items {
                if let Err(e) = c.dismiss_notification(&device, &i.key).await {
                    failed.push(format!("{}: {e:#}", i.title));
                }
            }
            if failed.is_empty() {
                Ok(match items.as_slice() {
                    [one] => format!("dismissed {}", one.title),
                    many => format!("dismissed {} notifications", many.len()),
                })
            } else {
                Err(anyhow::anyhow!("could not dismiss {}", failed.join("; ")))
            }
        });
    }

    /// Dismissals whose undo time is up; all of them when `force`d.
    fn flush_notifs(&mut self, force: bool) {
        let Some(v) = self.m.notifs.as_mut() else {
            return;
        };
        let due = v.take_due(Instant::now(), force);
        if !due.is_empty() {
            self.send_dismissals(due);
            self.dirty = true;
        }
    }

    /// What the volume follows reported since the last pass.
    fn poll_follows(&mut self) {
        while let Ok((name, level, text)) = self.follow_rx.try_recv() {
            if level == Level::Err {
                self.follows.remove(&name);
            }
            self.m.notify(level, text);
            self.dirty = true;
        }
    }

    /// Results of the background notification requests since the last pass.
    fn poll_notifs(&mut self) {
        self.flush_notifs(false);
        while let Ok(msg) = self.notif_rx.try_recv() {
            self.dirty = true;
            match msg {
                NotifMsg::Loaded { device, result } => {
                    if let Some(v) = self.m.notifs.as_mut().filter(|v| v.device == device) {
                        match result {
                            Ok((items, rules)) => v.set(items, rules),
                            Err(e) => v.error = Some(e),
                        }
                    }
                }
                NotifMsg::Notice(level, text) => self.m.notify(level, text),
                NotifMsg::Reload => self.load_notifs(),
            }
        }
    }

    /// A key in the notification view.
    fn notifs_key(&mut self, key: KeyEvent) {
        let Some(view) = self.m.notifs.as_mut() else {
            return;
        };
        let act = view.handle_key(key);
        let device = view.device.clone();
        match act {
            NotifAct::None => {}
            NotifAct::Close => {
                // Dismissals that wait for an undo go out now.
                self.flush_notifs(true);
                self.m.notifs = None;
            }
            NotifAct::Reload => {
                if let Some(v) = self.m.notifs.as_mut() {
                    v.loaded = false;
                }
                self.load_notifs();
            }
            NotifAct::Say(text) => self.m.notify(Level::Info, text),
            NotifAct::Undo => {
                let n = self.m.notifs.as_mut().map_or(0, NotifView::undo);
                self.m.notify(
                    Level::Info,
                    if n == 0 {
                        "nothing to undo".to_owned()
                    } else {
                        format!("{n} restored")
                    },
                );
            }
            NotifAct::Dismiss => {
                if let Some(v) = self.m.notifs.as_mut() {
                    v.dismiss_selected(Instant::now());
                }
            }
            NotifAct::Hide(what) => self.notif_request(move |c| async move {
                crate::notifcmd::set(&c, &device, what, true).await
            }),
            NotifAct::Unhide(what) => self.notif_request(move |c| async move {
                crate::notifcmd::set(&c, &device, what, false).await
            }),
        }
    }

    /// Open the app view of the selected device.
    fn open_apps(&mut self) {
        let Some(d) = self.m.selected_device() else {
            return;
        };
        if !d.online {
            self.m
                .notify(Level::Info, format!("{} is offline", d.label));
            return;
        }
        self.m.apps = Some(apps::AppsView::new(&d.id, &d.label));
        self.m.notice = None;
        self.load_apps(false);
    }

    /// Fetch the catalog and the inventory (versions, enabled state). Without
    /// the inventory the list still shows, minus those columns.
    fn load_apps(&self, refresh: bool) {
        let Some(v) = self.m.apps.as_ref() else {
            return;
        };
        let (client, tx, device) = (self.client.clone(), self.apps_tx.clone(), v.device.clone());
        tokio::spawn(async move {
            let (catalog, facts) =
                tokio::join!(client.apps(&device, refresh), client.inventory(&device));
            let _ = tx.send(AppsMsg::Loaded {
                device,
                catalog: catalog.map_err(|e| format!("{e:#}")),
                facts: facts.map_err(|e| format!("{e:#}")),
            });
        });
    }

    /// Run `request` in the background; its outcome becomes a notice, then maybe a reload.
    fn apps_request<F>(&self, reload: bool, request: impl FnOnce(HubClient) -> F + Send + 'static)
    where
        F: std::future::Future<Output = Result<String>> + Send + 'static,
    {
        let (client, tx) = (self.client.clone(), self.apps_tx.clone());
        tokio::spawn(async move {
            let msg = match request(client).await {
                Ok(text) => AppsMsg::Notice(Level::Ok, text),
                Err(err) => AppsMsg::Notice(Level::Err, format!("{err:#}")),
            };
            let _ = tx.send(msg);
            if reload {
                let _ = tx.send(AppsMsg::Reload);
            }
        });
    }

    /// Uploads `files` one after the other; the hub reads each and answers
    /// what it is and how it compares with the device.
    fn start_upload(&mut self, files: Vec<PathBuf>) {
        let Some(v) = self.m.apps.as_mut() else {
            return;
        };
        let sent = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let size = files
            .first()
            .and_then(|f| std::fs::metadata(f).ok())
            .map_or(0, |m| m.len());
        v.mode = apps::Mode::Uploading(apps::Uploading {
            files: files.clone(),
            index: 0,
            sent: sent.clone(),
            size,
        });
        let (client, tx, device) = (self.client.clone(), self.apps_tx.clone(), v.device.clone());
        if let Some(old) = self.apps_upload.take() {
            old.abort();
        }
        self.apps_upload = Some(tokio::spawn(async move {
            let mut done = Vec::new();
            for (index, file) in files.iter().enumerate() {
                let size = std::fs::metadata(file).map_or(0, |m| m.len());
                sent.store(0, std::sync::atomic::Ordering::Relaxed);
                let _ = tx.send(AppsMsg::Uploading { index, size });
                match client
                    .inspect_upload(Some(&device), file, sent.clone())
                    .await
                {
                    Ok(up) => done.push(up),
                    Err(e) => {
                        for up in &done {
                            let _ = client.discard_upload(&up.token).await;
                        }
                        let _ = tx.send(AppsMsg::Staged(Err(format!(
                            "{}: {e:#}",
                            apps::short(file)
                        ))));
                        return;
                    }
                }
            }
            let _ = tx.send(AppsMsg::Staged(Ok(done)));
        }));
    }

    fn discard_uploads(&self, tokens: Vec<String>) {
        if tokens.is_empty() {
            return;
        }
        let client = self.client.clone();
        tokio::spawn(async move {
            for t in tokens {
                let _ = client.discard_upload(&t).await;
            }
        });
    }

    /// Results of the background app requests since the last pass.
    fn poll_apps(&mut self) {
        while let Ok(msg) = self.apps_rx.try_recv() {
            self.dirty = true;
            match msg {
                AppsMsg::Loaded {
                    device,
                    catalog,
                    facts,
                } => {
                    let mut back = None;
                    if let Some(v) = self.m.apps.as_mut().filter(|v| v.device == device) {
                        match catalog {
                            Ok(c) => {
                                v.set(c, facts);
                                back = v.still_installed();
                            }
                            Err(e) => v.error = Some(e),
                        }
                    }
                    if let Some(text) = back {
                        self.m.notify(Level::Err, text);
                    }
                }
                AppsMsg::Applied {
                    device,
                    action,
                    package,
                } => {
                    if let Some(v) = self.m.apps.as_mut().filter(|v| v.device == device) {
                        v.apply(action, &package);
                    }
                }
                AppsMsg::Uploading { index, size } => {
                    if let Some(apps::Mode::Uploading(u)) =
                        self.m.apps.as_mut().map(|v| &mut v.mode)
                    {
                        u.index = index;
                        u.size = size;
                    }
                }
                AppsMsg::Staged(result) => {
                    self.apps_upload = None;
                    let Some(v) = self.m.apps.as_mut() else {
                        // The view closed meanwhile: drop what arrived.
                        if let Ok(ups) = result {
                            self.discard_uploads(ups.into_iter().map(|u| u.token).collect());
                        }
                        continue;
                    };
                    if !matches!(v.mode, apps::Mode::Uploading(_)) {
                        if let Ok(ups) = result {
                            self.discard_uploads(ups.into_iter().map(|u| u.token).collect());
                        }
                        continue;
                    }
                    match result {
                        Ok(uploads) => {
                            v.mode = apps::Mode::Review(apps::Review {
                                uploads,
                                opts: crate::apps::install::InstallOpts {
                                    replace: true,
                                    downgrade: false,
                                    grant: false,
                                },
                            });
                        }
                        Err(e) => {
                            v.mode = apps::Mode::List;
                            self.m.notify(Level::Err, e);
                        }
                    }
                }
                AppsMsg::Installed(result) => {
                    let Some(v) = self.m.apps.as_mut() else {
                        continue;
                    };
                    let review = match std::mem::take(&mut v.mode) {
                        apps::Mode::Installing => v.pending.take(),
                        _ => None,
                    };
                    match (result, review) {
                        (Ok(results), Some(review)) => {
                            let ok = results.iter().filter(|r| r.ok).count();
                            let level = if ok == results.len() {
                                Level::Ok
                            } else {
                                Level::Err
                            };
                            v.mode = apps::Mode::Done(apps::Done { results, review });
                            self.m.notify(level, format!("{ok} installed"));
                        }
                        (Err(e), review) => {
                            // The uploads are still there: back to the dialog.
                            if let Some(r) = review {
                                v.mode = apps::Mode::Review(r);
                            }
                            self.m.notify(Level::Err, e);
                        }
                        (Ok(_), None) => {}
                    }
                }
                AppsMsg::Notice(level, text) => self.m.notify(level, text),
                AppsMsg::Reload => self.load_apps(false),
                AppsMsg::Generation { device, generation } => {
                    let Some(v) = self.m.apps.as_mut().filter(|v| v.device == device) else {
                        continue;
                    };
                    // An app was installed, removed or updated on the device:
                    // the hub refreshed its list, fetch it.
                    match generation {
                        Some(g) if v.generation_seen(g) => self.load_apps(false),
                        Some(_) => {}
                        None => v.generation_pending = false,
                    }
                }
            }
        }
        self.ask_apps_generation();
    }

    /// Asks the hub now and then whether the open app list changed.
    fn ask_apps_generation(&mut self) {
        let now = Instant::now();
        let Some(v) = self.m.apps.as_mut().filter(|v| v.generation_due(now)) else {
            return;
        };
        v.generation_asked = Some(now);
        v.generation_pending = true;
        let (client, tx, device) = (self.client.clone(), self.apps_tx.clone(), v.device.clone());
        tokio::spawn(async move {
            let generation = client.apps_generation(&device).await.ok();
            let _ = tx.send(AppsMsg::Generation { device, generation });
        });
    }

    /// A key in the app view.
    fn apps_key(&mut self, key: KeyEvent) {
        let Some(view) = self.m.apps.as_mut() else {
            return;
        };
        let review = match &view.mode {
            apps::Mode::Review(r) => Some(r.clone()),
            _ => None,
        };
        let act = view.handle_key(key);
        let device = view.device.clone();
        match act {
            apps::Act::None => {}
            apps::Act::Close => {
                if let Some(h) = self.apps_upload.take() {
                    h.abort();
                }
                self.m.apps = None;
            }
            apps::Act::Reload { refresh } => {
                if let Some(v) = self.m.apps.as_mut() {
                    v.loaded = false;
                }
                self.load_apps(refresh);
            }
            apps::Act::Say(text) => self.m.notify(Level::Info, text),
            apps::Act::Run(action, package) => {
                let reload = !matches!(
                    action,
                    crate::apps::admin::AppAction::Launch
                        | crate::apps::admin::AppAction::ForceStop
                        | crate::apps::admin::AppAction::AppInfo
                );
                self.m.notify(Level::Info, format!("{package}: working"));
                let tx = self.apps_tx.clone();
                self.apps_request(reload, move |c| async move {
                    let results = c
                        .app_action(&device, action.as_str(), std::slice::from_ref(&package))
                        .await?;
                    let r = results.first().context("the hub answered nothing")?;
                    anyhow::ensure!(r.ok, "{package}: {}", r.output.trim());
                    let _ = tx.send(AppsMsg::Applied {
                        device: device.clone(),
                        action,
                        package: package.clone(),
                    });
                    Ok(format!("{package}: {}", action.done_text()))
                });
            }
            apps::Act::Stage(files) => self.start_upload(files),
            apps::Act::Cancel => {
                if let Some(h) = self.apps_upload.take() {
                    h.abort();
                }
                self.m.notify(Level::Info, "upload cancelled");
            }
            apps::Act::Install(tokens, opts) => {
                if let Some(v) = self.m.apps.as_mut() {
                    v.pending = review;
                }
                let (client, tx) = (self.client.clone(), self.apps_tx.clone());
                tokio::spawn(async move {
                    let result = client
                        .install_staged(&device, &tokens, opts)
                        .await
                        .map_err(|e| format!("{e:#}"));
                    let _ = tx.send(AppsMsg::Installed(result));
                });
            }
            apps::Act::Discard(tokens) => {
                self.discard_uploads(tokens);
                self.m.notify(Level::Info, "cancelled");
            }
            apps::Act::Finish(tokens) => {
                self.discard_uploads(tokens);
                if let Some(v) = self.m.apps.as_mut() {
                    v.loaded = false;
                }
                self.load_apps(true);
            }
        }
    }

    /// A key in the scan view.
    fn scan_key(&mut self, key: KeyEvent) {
        let Some(view) = self.m.scan.as_mut() else {
            return;
        };
        let act = view.handle_key(key);
        let host = view.host_arg();
        let scanning = view.scanning();
        let row = view
            .row()
            .map(|r| (r.entry.found.target(), r.title(), r.device.clone()));
        match (act, row) {
            (ScanAct::None, _) => {}
            (ScanAct::Close, _) => self.m.scan = None,
            (ScanAct::Reload, _) => {
                self.load_scan();
                self.m.notify(Level::Info, "reloading");
            }
            (ScanAct::Scan, _) => {
                if scanning {
                    self.m.notify(Level::Info, "a scan is already running");
                } else {
                    if let Some(v) = self.m.scan.as_mut() {
                        v.progress = Some(crate::scan::scanner::Progress {
                            phase: "mdns".to_owned(),
                            done: 0,
                            total: 0,
                            found: 0,
                        });
                    }
                    self.m.notify(Level::Info, "scanning");
                    self.start_scan(host);
                }
            }
            (ScanAct::Connect, Some((target, ..))) => {
                self.m.notify(Level::Info, format!("connecting {target}"));
                self.scan_request(move |c| async move {
                    c.scan_connect(host.as_deref(), &target).await
                });
            }
            (ScanAct::Dismiss(undo), Some((target, ..))) => {
                let text = format!("{} {target}", if undo { "restored" } else { "dismissed" });
                self.scan_request(move |c| async move {
                    c.scan_dismiss(host.as_deref(), &target, undo).await?;
                    Ok(text)
                });
            }
            (ScanAct::ConnectTarget(target), _) => {
                self.m.notify(Level::Info, format!("connecting {target}"));
                self.scan_request(move |c| async move {
                    c.scan_connect(host.as_deref(), &target).await
                });
            }
            (ScanAct::Pair { target, code }, _) => {
                self.m.notify(Level::Info, format!("pairing {target}"));
                self.scan_request(
                    move |c| async move { c.pair(host.as_deref(), &target, &code).await },
                );
            }
            (ScanAct::Copy, Some((target, title, device))) => {
                let id = device.unwrap_or_else(|| crate::scan::api::suggest_device_id(&title));
                let snippet = crate::scan::api::nix_snippet(&id, &target);
                // OSC 52 puts it in the clipboard of terminals that allow it; the
                // notice shows it for the others.
                use base64::Engine;
                use std::io::Write;
                let osc = format!(
                    "\x1b]52;c;{}\x07",
                    base64::engine::general_purpose::STANDARD.encode(&snippet)
                );
                let mut out = io::stdout();
                let _ = out.write_all(osc.as_bytes());
                let _ = out.flush();
                self.m.notify(Level::Ok, format!("copied: {snippet}"));
            }
            _ => {}
        }
    }

    /// Whether something live is on show, so the loop must poll quickly.
    fn animated(&self) -> bool {
        let video = self
            .ui
            .screen
            .as_ref()
            .and_then(|s| s.viewer.as_ref())
            .is_some_and(|v| v.running());
        let screen = self.m.tab == Tab::Screen
            && (video || self.live.as_ref().is_some_and(|l| l.grabber.is_some()));
        let shell = self.m.tab == Tab::Shell && !self.ui.shells.is_empty();
        let log = self.m.tab == Tab::Logcat && self.ui.logs.values().any(|v| v.running());
        screen || shell || log
    }

    /// The key a focused pane gets; the inputs for the device are returned.
    fn pane_key(&mut self, key: KeyEvent) -> Vec<Input> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if key.code == KeyCode::F(12) || (ctrl && matches!(key.code, KeyCode::Char(']' | '5'))) {
            self.m.focus = Focus::List;
            return Vec::new();
        }
        // F10 takes a screenshot from any tab (plain keys on the Screen tab are
        // typed into the device).
        if key.code == KeyCode::F(10) {
            self.want_shot = true;
            return Vec::new();
        }
        let tv = self
            .m
            .selected_device()
            .is_some_and(|d| d.form_factor == "tv");
        match self.m.tab {
            // Home, back, volume and the rest work over the video too.
            Tab::Screen if screen::shortcut(key).is_some() => {
                screen::shortcut(key).into_iter().collect()
            }
            Tab::Screen if tv && tv_key(key).is_some() => tv_key(key).into_iter().collect(),
            Tab::Screen => {
                if let Some(viewer) = self.ui.screen.as_mut().and_then(|s| s.viewer.as_mut()) {
                    // The video: keys go to the device as they are, Ctrl+T aside.
                    if ctrl && key.code == KeyCode::Char('t') {
                        let view_only = viewer.toggle_view_only();
                        let text = if view_only {
                            "screen: view-only (Ctrl+T gives the keyboard back)"
                        } else {
                            "screen: input enabled"
                        };
                        self.m.notify(Level::Info, text);
                    } else {
                        viewer.send_key(key.code, key.modifiers);
                    }
                    Vec::new()
                } else {
                    key_input(key).into_iter().collect()
                }
            }
            Tab::Shell => {
                let id = self.m.selected_device().map(|d| d.id.clone());
                if let Some(shell) = id.and_then(|id| self.ui.shells.get_mut(&id)) {
                    let page = usize::from(shell.size().0 / 2).max(1);
                    match key.code {
                        KeyCode::PageUp if key.modifiers.contains(KeyModifiers::SHIFT) => {
                            shell.scroll_by(true, page)
                        }
                        KeyCode::PageDown if key.modifiers.contains(KeyModifiers::SHIFT) => {
                            shell.scroll_by(false, page)
                        }
                        _ => shell.write(&encode_key(key)),
                    }
                }
                Vec::new()
            }
            // Handled by `logcat_key`, which can wait on the device.
            Tab::Logcat => Vec::new(),
            Tab::Info => {
                match key.code {
                    KeyCode::Tab => self.m.tab = self.m.tab.next(),
                    KeyCode::Char('P') => self.want_shot = true,
                    _ => {}
                }
                Vec::new()
            }
        }
    }

    /// The Esc the Screen or Shell pane held back, now for the device or the PTY.
    fn forward_esc(&mut self) -> Vec<Input> {
        let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        let tv = self
            .m
            .selected_device()
            .is_some_and(|d| d.form_factor == "tv");
        match self.m.tab {
            Tab::Screen if tv => tv_key(esc).into_iter().collect(),
            Tab::Screen => {
                if let Some(viewer) = self.ui.screen.as_mut().and_then(|s| s.viewer.as_mut()) {
                    viewer.send_key(esc.code, esc.modifiers);
                    Vec::new()
                } else {
                    key_input(esc).into_iter().collect()
                }
            }
            Tab::Shell => {
                let id = self.m.selected_device().map(|d| d.id.clone());
                if let Some(shell) = id.and_then(|id| self.ui.shells.get_mut(&id)) {
                    shell.write(&encode_key(esc));
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// Send inputs to the device through the persistent shell.
    async fn send_inputs(&mut self, inputs: Vec<Input>) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        for input in coalesce(inputs) {
            if live.input.is_none() {
                match InputShell::spawn(&live.session, &live.serial) {
                    Ok(shell) => live.input = Some(shell),
                    Err(err) => {
                        self.m.notify(Level::Err, format!("{err:#}"));
                        return;
                    }
                }
            }
            let sent = match live.input.as_mut() {
                Some(shell) => shell.send(&input).await,
                None => Ok(()),
            };
            if sent.is_err() {
                // The shell died (the device went away): start a new one next time.
                live.input = None;
            }
        }
    }
}

pub async fn run_tui(
    base_url: &str,
    token_file: &std::path::Path,
    tools: Tools,
    style: Style,
) -> Result<()> {
    let client = HubClient::new(base_url, token_file);
    let (scan_tx, scan_rx) = mpsc::unbounded_channel();
    let (notif_tx, notif_rx) = mpsc::unbounded_channel();
    let (apps_tx, apps_rx) = mpsc::unbounded_channel();
    let (shot_tx, shot_rx) = mpsc::unbounded_channel();
    let (follow_tx, follow_rx) = mpsc::unbounded_channel();
    let mut app = App {
        volume_source: None,
        follows: HashMap::new(),
        follow_tx,
        follow_rx,
        apps_tx,
        apps_rx,
        apps_upload: None,
        shot_tx,
        shot_rx,
        scan_tx,
        scan_rx,
        notif_tx,
        notif_rx,
        theme: Theme { st: style },
        m: Model {
            endpoint: if client.is_node() {
                format!("node · {base_url}")
            } else {
                base_url.to_owned()
            },
            ..Model::default()
        },
        ui: Ui::default(),
        live: None,
        confirmed: HashSet::new(),
        gesture: Gesture::default(),
        dirty: true,
        want_shot: false,
        unlock_confirmed: false,
        escape: keys::EscapeGate::default(),
        client,
        tools,
    };

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout))?;
    // Kitty, sixel or iTerm2 graphics when the terminal answers, else half blocks.
    app.ui.picker = Some(Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks()));

    let res = app.event_loop(&mut terminal).await;

    // Dismissals still waiting for an undo go out before the TUI ends.
    if let Some(v) = app.m.notifs.as_mut() {
        let device = v.device.clone();
        for item in v.take_due(Instant::now(), true) {
            let _ = app.client.dismiss_notification(&device, &item.key).await;
        }
    }

    if let Some(viewer) = app.ui.screen.as_mut().and_then(|s| s.viewer.as_mut()) {
        viewer.shutdown(false);
    }
    app.ui.shells.clear();
    app.ui.logs.clear();
    app.live = None;
    suspend(&mut terminal)?;
    res
}

impl App {
    async fn event_loop(&mut self, terminal: &mut Term) -> Result<()> {
        let mut last = None::<Instant>;
        loop {
            if last.is_none_or(|t| t.elapsed() >= REFRESH_EVERY) {
                // First paint before the (possibly slow) first fetch.
                if last.is_none() {
                    self.draw(terminal)?;
                }
                refresh(&self.client, &self.tools, &mut self.m).await;
                if self.m.scan.is_none() {
                    self.load_scan_badge();
                }
                last = Some(Instant::now());
                self.dirty = true;
            }
            self.poll_panes();
            self.poll_lastshots();
            self.poll_scan();
            self.poll_notifs();
            self.poll_apps();
            self.poll_follows();
            if self.dirty {
                self.draw(terminal)?;
            }
            // Only live panes and the spinner animate; otherwise redraw on input or data.
            let scan_busy = self
                .m
                .scan
                .as_ref()
                .is_some_and(|v| v.scanning() || v.overview.is_none());
            let notifs_busy = self
                .m
                .notifs
                .as_ref()
                .is_some_and(|v| !v.loaded && v.error.is_none());
            let apps_busy = self.m.apps.as_ref().is_some_and(|v| {
                (!v.loaded && v.error.is_none())
                    || matches!(v.mode, apps::Mode::Uploading(_) | apps::Mode::Installing)
            });
            let spinner =
                !self.m.loaded || self.m.error.is_some() || scan_busy || notifs_busy || apps_busy;
            // A held Esc is sent on once its window is over.
            let now = Instant::now();
            if self.m.focus != Focus::Pane {
                self.escape.clear();
            } else if self.escape.expired(now) {
                let inputs = self.forward_esc();
                if !inputs.is_empty() {
                    self.send_inputs(inputs).await;
                }
            }
            let mut wait: u64 = if self.animated() {
                30
            } else if spinner {
                120
            } else {
                500
            };
            if let Some(t) = self.escape.timeout(now) {
                wait = wait.min(u64::try_from(t.as_millis()).unwrap_or(wait) + 1);
            }
            if !event::poll(Duration::from_millis(wait))? {
                if spinner {
                    self.m.tick += 1;
                    if let Some(v) = self.m.scan.as_mut() {
                        v.tick += 1;
                    }
                    if let Some(v) = self.m.notifs.as_mut() {
                        v.tick += 1;
                    }
                    if let Some(v) = self.m.apps.as_mut() {
                        v.tick += 1;
                    }
                    self.dirty = true;
                }
                continue;
            }
            // Everything that is waiting, so typed text goes out as one command.
            let mut inputs = Vec::new();
            loop {
                match event::read()? {
                    Event::Key(key) if key.kind != KeyEventKind::Release => {
                        self.dirty = true;
                        if self.key(terminal, key, &mut inputs).await? {
                            return Ok(());
                        }
                    }
                    Event::Mouse(ev) => {
                        if self.m.focus == Focus::Pane
                            && self.m.tab == Tab::Screen
                            && let Some(screen) = self.ui.screen.as_mut()
                        {
                            if let Some(viewer) = screen.viewer.as_mut() {
                                viewer.mouse(ev);
                            } else if let Some(input) =
                                self.gesture.mouse(ev, screen.fit, screen.size)
                            {
                                inputs.push(input);
                            }
                        }
                    }
                    Event::Resize(..) => self.dirty = true,
                    _ => {}
                }
                if !event::poll(Duration::ZERO)? {
                    break;
                }
            }
            if !inputs.is_empty() {
                self.send_inputs(inputs).await;
            }
            if last.is_some_and(|t| t.elapsed() >= REFRESH_EVERY) {
                last = None;
            }
        }
    }

    /// A key for the Logcat tab: edits the view, may restart the stream or clear
    /// the device's buffers.
    async fn logcat_key(&mut self, key: KeyEvent) {
        let Some(id) = self.m.selected_device().map(|d| d.id.clone()) else {
            return;
        };
        let Some(view) = self.ui.logs.get_mut(&id) else {
            self.m.focus = Focus::List;
            return;
        };
        match view.key(key) {
            logcat::LogAction::None => {}
            logcat::LogAction::Back => self.m.focus = Focus::List,
            logcat::LogAction::Restart => {
                if let Some(v) = self.ui.logs.get_mut(&id) {
                    // `ensure_logcat` only restarts a stopped stream.
                    if let Some(t) = v.task.take() {
                        t.abort();
                    }
                    v.rx = None;
                }
                if let Err(err) = self.ensure_logcat(&id).await {
                    self.m.notify(Level::Err, format!("{err:#}"));
                }
            }
            logcat::LogAction::ClearDevice => {
                let result = match self.live.as_ref() {
                    Some(live) => live
                        .session
                        .adb()
                        .shell(&live.serial, "logcat -c")
                        .await
                        .map_err(|e| format!("{e:#}")),
                    None => Err("not connected".to_owned()),
                };
                match result {
                    Ok(out) if out.trim().is_empty() => {
                        self.m.notify(Level::Ok, "device log buffers cleared");
                        if let Some(v) = self.ui.logs.get_mut(&id) {
                            v.entries.clear();
                        }
                    }
                    Ok(out) => self.m.notify(Level::Err, out.trim().to_owned()),
                    Err(err) => self.m.notify(Level::Err, err),
                }
            }
        }
    }

    /// Handle a key; true: quit.
    async fn key(
        &mut self,
        terminal: &mut Term,
        key: KeyEvent,
        inputs: &mut Vec<Input>,
    ) -> Result<bool> {
        // Alt+Shift+Q quits from anywhere, even where keys go to the device or the PTY.
        if keys::is_force_quit(key) {
            return Ok(true);
        }
        // A confirmation dialog takes every key.
        if let Some(ask) = self.m.ask.take() {
            match key.code {
                KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                    self.confirmed.insert(ask.device.clone());
                    self.unlock_confirmed = ask.action == Action::Unlock;
                    self.act(terminal, ask.action).await?;
                }
                KeyCode::Char('n' | 'N') | KeyCode::Esc => self.m.notify(Level::Info, "cancelled"),
                _ => self.m.ask = Some(ask),
            }
            return Ok(false);
        }
        if self.m.scan.is_some() {
            self.scan_key(key);
            return Ok(false);
        }
        if self.m.notifs.is_some() {
            self.notifs_key(key);
            return Ok(false);
        }
        if self.m.apps.is_some() {
            self.apps_key(key);
            return Ok(false);
        }
        if self.m.focus == Focus::Pane && self.m.tab == Tab::Logcat {
            self.logcat_key(key).await;
            return Ok(false);
        }
        if self.m.focus == Focus::Pane {
            // Screen and Shell forward every key, so a lone Esc waits for a second.
            if matches!(self.m.tab, Tab::Screen | Tab::Shell) {
                let out = self.escape.key(Instant::now(), keys::is_bare_escape(key));
                if out.flush {
                    inputs.extend(self.forward_esc());
                }
                match out.step {
                    keys::Step::Detach => self.m.focus = Focus::List,
                    keys::Step::Hold => {}
                    keys::Step::Forward => inputs.extend(self.pane_key(key)),
                }
            } else {
                inputs.extend(self.pane_key(key));
            }
            if std::mem::take(&mut self.want_shot) {
                self.act(terminal, Action::Screenshot).await?;
            }
            return Ok(false);
        }
        match self.m.handle_key(key) {
            Action::Quit => return Ok(true),
            Action::None => {}
            Action::OpenScan => self.open_scan(),
            Action::OpenNotifications => self.open_notifs(),
            Action::OpenApps => self.open_apps(),
            Action::Refresh => {
                self.m.notify(Level::Info, "refreshing");
                refresh(&self.client, &self.tools, &mut self.m).await;
                let n = self.m.devices.len();
                self.m.notify(Level::Ok, format!("{n} devices"));
            }
            action => self.act(terminal, action).await?,
        }
        Ok(false)
    }
}
