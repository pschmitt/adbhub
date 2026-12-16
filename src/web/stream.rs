//! The stream WebSocket (`/api/ws/scrcpy/<id>`): several viewers share one
//! scrcpy session per device.
//!
//! A [`StreamSlot`] belongs to a device. Its session runs while at least one
//! viewer is attached and stops when the last one leaves. Viewers of the same
//! app and display kind share the session ([`ScrcpyOptions::same_stream`]);
//! one that asks for another app (or the physical instead of a virtual
//! display) replaces it, and the others are told "Opened in another window".
//! A viewer that changed a setting (`restart=true`) restarts the session for
//! everybody ([`ScrcpyOptions::same_settings`]). The fan-out itself, the
//! keyframe handling and the audio ownership are in
//! [`crate::scrcpy::share`].

use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, info, warn};

use super::AppState;
use crate::adb::AdbDevice;
use crate::scrcpy::share::{Control, Fanout, Out, Subscription, ViewerCmd};
use crate::scrcpy::{self, ControlEvent, ScrcpyOptions, ScrcpySession};
use crate::taskwatch;
use crate::vibration;

/// How long a stopping session gets to release the device's encoder.
const STOP_WAIT: Duration = Duration::from_secs(8);
/// Pause after a session stopped, before the next one starts (the device
/// needs a moment to free the encoder and the abstract socket).
const SETTLE: Duration = Duration::from_millis(400);
/// A viewer that fell behind or joined: at most this often a keyframe is
/// requested for it.
const KEYFRAME_GAP: Duration = Duration::from_secs(2);
/// A joining viewer asks sooner (several joins at once share one reset).
const JOIN_KEYFRAME_GAP: Duration = Duration::from_millis(500);

/// The device's shared stream.
#[derive(Default)]
pub struct StreamSlot {
    fanout: Arc<Fanout>,
    /// Serialises starting, restarting and stopping the session.
    life: tokio::sync::Mutex<Option<Running>>,
    /// The running session's control socket, for the viewers.
    ctl: std::sync::Mutex<Option<Arc<Control>>>,
    /// The device's vibration watcher, while some viewer wants vibrations.
    vib: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

struct Running {
    /// What the session was started with.
    opts: ScrcpyOptions,
    stop: Option<oneshot::Sender<()>>,
    done: tokio::task::JoinHandle<()>,
}

/// What an arriving viewer does to the slot.
#[derive(Debug, PartialEq, Eq)]
enum Plan {
    /// No session: start one.
    Start,
    /// Share the running session; `take_audio` when the viewer just
    /// switched audio on and the session has it.
    Join { take_audio: bool },
    /// The viewer changed a session setting: restart for everybody.
    Restart,
    /// The viewer wants another app or display kind: it replaces the stream.
    Replace,
}

fn plan(running: Option<&ScrcpyOptions>, wanted: &ScrcpyOptions, restart: bool) -> Plan {
    match running {
        None => Plan::Start,
        Some(r) if !r.same_stream(wanted) => Plan::Replace,
        Some(r) if restart && !r.same_settings(wanted) => Plan::Restart,
        Some(_) => Plan::Join {
            take_audio: restart && wanted.wants_audio(),
        },
    }
}

/// How long to wait before restarting a watcher the device closed.
const VIBRATION_RESTART_DELAY: std::time::Duration = std::time::Duration::from_secs(3);

/// Hands a watcher update to the viewers.
fn apply_vibration(fanout: &Fanout, update: vibration::Update) {
    match update {
        vibration::Update::Event(vibration::Event::Pulse { ms }) => {
            let sent = fanout.vibrate_pulse(ms);
            debug!(sent, ms, "device ticked: forwarded to the target viewer");
        }
        vibration::Update::Event(vibration::Event::On) => {
            let sent = fanout.vibrate(true, None);
            debug!(sent, "device vibrates: forwarded to the target viewer");
        }
        vibration::Update::Event(vibration::Event::Off { ms }) => {
            let sent = fanout.vibrate(false, Some(ms));
            debug!(
                sent,
                ms, "device stopped vibrating: forwarded to the target viewer"
            );
        }
        vibration::Update::Unavailable(reason) => {
            fanout.vibration_unavailable(format!("vibration unavailable: {reason}"));
        }
    }
}

fn error_text(message: impl std::fmt::Display) -> String {
    json!({ "type": "error", "message": message.to_string() }).to_string()
}

impl StreamSlot {
    fn control(&self) -> Option<Arc<Control>> {
        self.ctl.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_control(&self, ctl: Option<Arc<Control>>) {
        *self.ctl.lock().unwrap_or_else(|e| e.into_inner()) = ctl;
    }

    /// Starts the vibration watcher when a viewer wants vibrations and none
    /// runs, stops it when nobody does. A watcher that ended on its own (the
    /// device cannot vibrate-watch) stays until nobody wants vibrations, so
    /// viewers do not restart it over and over. `start` makes the task;
    /// true when it was called.
    fn reconcile_vibration(&self, start: impl FnOnce() -> tokio::task::JoinHandle<()>) -> bool {
        let want = self.fanout.vibration_wanted();
        let mut task = self.vib.lock().unwrap_or_else(|e| e.into_inner());
        if !want {
            if let Some(handle) = task.take() {
                handle.abort();
            }
            return false;
        }
        if task.is_some() {
            return false;
        }
        self.fanout.reset_vibration_unavailable();
        *task = Some(start());
        true
    }

    fn sync_vibration(&self, state: &Arc<AppState>, id: &str) {
        self.reconcile_vibration(|| {
            let fanout = self.fanout.clone();
            let state = state.clone();
            let id = id.to_owned();
            tokio::spawn(async move {
                let dev = match state.registry.resolve(&id).await {
                    Ok(dev) => dev,
                    Err(err) => {
                        apply_vibration(&fanout, vibration::Update::Unavailable(err.to_string()));
                        return;
                    }
                };
                // The device closing the stream (adb reconnect, Wi-Fi blip) is no
                // reason to stay deaf until every viewer has left: start again.
                loop {
                    let mut watcher =
                        vibration::spawn(state.registry.adb_for(&dev).clone(), dev.serial.clone());
                    let mut ended = false;
                    while let Some(update) = watcher.rx.recv().await {
                        if update == vibration::Update::Unavailable(vibration::EXITED.to_owned()) {
                            ended = true;
                            continue;
                        }
                        apply_vibration(&fanout, update);
                    }
                    if !ended {
                        break;
                    }
                    info!(%id, "vibration watcher ended: restarting it");
                    tokio::time::sleep(VIBRATION_RESTART_DELAY).await;
                }
            })
        });
    }

    /// Stops the running session and waits until its scrcpy-server is gone.
    async fn stop(&self, life: &mut Option<Running>) {
        self.set_control(None);
        let Some(mut running) = life.take() else {
            return;
        };
        if let Some(stop) = running.stop.take() {
            let _ = stop.send(());
        }
        if tokio::time::timeout(STOP_WAIT, &mut running.done)
            .await
            .is_err()
        {
            warn!("the previous stream did not stop");
            running.done.abort();
        }
        tokio::time::sleep(SETTLE).await;
    }

    /// Adds a viewer, starting, restarting or replacing the session as
    /// needed. The error is what the viewer is told.
    async fn attach(
        &self,
        state: &Arc<AppState>,
        id: &str,
        opts: &ScrcpyOptions,
        restart: bool,
        tagged: bool,
    ) -> Result<Subscription, String> {
        let mut life = self.life.lock().await;
        if life.as_ref().is_some_and(|r| r.done.is_finished()) {
            // The session ended on its own (the device went away).
            *life = None;
            self.set_control(None);
        }
        let plan = plan(life.as_ref().map(|r| &r.opts), opts, restart);
        match plan {
            Plan::Join { take_audio } => {
                let sub = self.fanout.join(tagged, false);
                if take_audio {
                    self.fanout.take_audio(sub.id);
                }
                if sub.needs_keyframe
                    && let Some(ctl) = self.control()
                {
                    ctl.request_keyframe(JOIN_KEYFRAME_GAP);
                }
                info!(%id, viewers = self.fanout.viewers(), "viewer joined the stream");
                return Ok(sub);
            }
            Plan::Restart => {
                info!(%id, "a viewer changed the settings: restarting the shared stream");
                self.fanout.broadcast(json!({
                    "type": "restarting",
                    "reason": "settings changed by another viewer",
                }));
                self.stop(&mut life).await;
            }
            Plan::Replace => {
                info!(%id, "another app or display: replacing the stream");
                self.fanout
                    .close_all(Some(error_text("Opened in another window")));
                self.sync_vibration(state, id);
                self.stop(&mut life).await;
            }
            Plan::Start => {}
        }

        let started = start(state, id, opts).await;
        let (session, dev) = match started {
            Ok(s) => s,
            Err(message) => {
                warn!(%id, "scrcpy start failed: {message}");
                // Viewers that stayed through a restart are told as well.
                self.fanout.close_all(Some(error_text(&message)));
                self.sync_vibration(state, id);
                return Err(message);
            }
        };
        info!(%id, codec = %session.meta.codec, w = session.meta.width, h = session.meta.height, "scrcpy session active");
        self.fanout
            .begin_session(session.meta.clone(), opts.wants_audio());
        let sub = self.fanout.join(tagged, opts.wants_audio());
        let hold = if opts.stay_awake.unwrap_or(true) {
            Some(
                state
                    .keep_awake
                    .acquire(state.registry.adb_for(&dev), &dev.serial, id)
                    .await,
            )
        } else {
            None
        };
        let unmute_wanted = state
            .config
            .devices
            .get(id)
            .is_none_or(|d| d.unmute_for_audio);
        let unmute = if opts.wants_audio() && unmute_wanted {
            Some(
                state
                    .unmute
                    .acquire(state.registry.adb_for(&dev), &dev.serial, id)
                    .await,
            )
        } else {
            None
        };
        let (ctl_tx, ctl_rx) = mpsc::unbounded_channel();
        let ctl = Arc::new(Control::new(ctl_tx));
        let (stop_tx, stop_rx) = oneshot::channel();
        let done = tokio::spawn(run_session(
            Runner {
                state: state.clone(),
                id: id.to_owned(),
                dev,
                opts: opts.clone(),
                fanout: self.fanout.clone(),
                ctl: ctl.clone(),
                _keep_awake: hold,
                _unmute: unmute,
            },
            session,
            ctl_rx,
            stop_rx,
        ));
        self.set_control(Some(ctl));
        *life = Some(Running {
            opts: opts.clone(),
            stop: Some(stop_tx),
            done,
        });
        Ok(sub)
    }

    /// Removes a viewer; the last one leaving stops the session.
    async fn detach(&self, id: &str, sub: u64) {
        self.fanout.leave(sub);
        let mut life = self.life.lock().await;
        if self.fanout.viewers() == 0 && life.is_some() {
            self.stop(&mut life).await;
            info!(%id, "last viewer left: stream stopped");
        }
    }
}

/// Resolves the device and starts its scrcpy-server.
async fn start(
    state: &Arc<AppState>,
    id: &str,
    opts: &ScrcpyOptions,
) -> Result<(ScrcpySession, AdbDevice), String> {
    let dev = state
        .registry
        .resolve(id)
        .await
        .map_err(|e| e.to_string())?;
    let jar = scrcpy::find_scrcpy_server_jar(state.config.scrcpy_server_jar.as_deref())
        .map_err(|e| e.to_string())?;
    let session = scrcpy::start_session(
        state.registry.adb_for(&dev),
        &dev.serial,
        &jar,
        &state.config.scrcpy_server_version,
        opts,
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok((session, dev))
}

struct Runner {
    state: Arc<AppState>,
    id: String,
    dev: AdbDevice,
    opts: ScrcpyOptions,
    fanout: Arc<Fanout>,
    ctl: Arc<Control>,
    /// Keeps the device awake for as long as the session runs; dropping it
    /// (however the session ends) lets go.
    _keep_awake: Option<crate::keepawake::Hold>,
    /// Keeps the device unmuted while the stream carries audio.
    _unmute: Option<crate::unmute::Hold>,
}

/// Reads the session's sockets into the fan-out and writes the viewers'
/// control events to the device, until stopped or the stream ends.
async fn run_session(
    r: Runner,
    session: ScrcpySession,
    mut ctl_rx: mpsc::UnboundedReceiver<ControlEvent>,
    mut stop: oneshot::Receiver<()>,
) {
    let Runner {
        state,
        id,
        dev,
        opts,
        fanout,
        ctl,
        _keep_awake,
        _unmute,
    } = r;
    let ScrcpySession {
        meta,
        mut video,
        audio,
        control,
        is_v5,
        server_log,
        encoder,
        display_id,
    } = session;

    // Note apps that block screenshots while they are on screen.
    let secure_scan = {
        let state = state.clone();
        let (id, serial) = (id.clone(), dev.serial.clone());
        let adb = state.registry.adb_for(&dev).clone();
        tokio::spawn(async move {
            let mut wait = Duration::from_secs(3);
            loop {
                tokio::time::sleep(wait).await;
                if let Err(err) = state.apps.scan_secure(&adb, &id, &serial).await {
                    debug!(%serial, "secure window scan failed: {err:#}");
                }
                wait = Duration::from_secs(20);
            }
        })
    };
    // A remote app that finishes (the forwarded Back at its root) leaves its
    // virtual display empty: the viewers are told so.
    let (exit_tx, exit_rx) = mpsc::unbounded_channel::<ExitCmd>();
    let exit_watch = match (&opts.start_app, scrcpy::virtual_size(&opts)) {
        (Some(package), Some(_)) => {
            let adb = state.registry.adb_for(&dev).clone();
            Some(tokio::spawn(watch_app_exit(
                adb,
                dev.serial.clone(),
                package.clone(),
                display_id,
                fanout.clone(),
                exit_rx,
            )))
        }
        _ => None,
    };
    // The control socket is two-way: commands go out, and the device sends
    // its clipboard back whenever it changes (scrcpy's clipboard autosync).
    let (mut control_rd, mut control_wr) = control.into_split();
    let clipboard_task = {
        let fanout = fanout.clone();
        tokio::spawn(async move {
            loop {
                match scrcpy::read_device_message(&mut control_rd).await {
                    Ok(scrcpy::DeviceMessage::Clipboard(text)) => {
                        fanout.broadcast(json!({ "type": "clipboard", "text": text }));
                    }
                    Ok(scrcpy::DeviceMessage::Other) => {}
                    Err(err) => {
                        debug!("scrcpy device messages ended: {err}");
                        break;
                    }
                }
            }
        })
    };
    // The encoder name shows up in the server log after the handshake.
    let encoder_task = {
        let fanout = fanout.clone();
        let mut encoder = encoder;
        tokio::spawn(async move {
            while encoder.changed().await.is_ok() {
                if let Some(name) = encoder.borrow_and_update().clone() {
                    fanout.set_encoder(name);
                }
            }
        })
    };
    let mut video_task = {
        let fanout = fanout.clone();
        let ctl = ctl.clone();
        let mut current = meta;
        tokio::spawn(async move {
            loop {
                match scrcpy::read_video_packet(&mut video, is_v5).await {
                    Ok(scrcpy::VideoPacket::Media(packet)) => {
                        if fanout.publish_video(packet) {
                            ctl.request_keyframe(KEYFRAME_GAP);
                        }
                    }
                    Ok(scrcpy::VideoPacket::Resize { width, height }) => {
                        current.width = width;
                        current.height = height;
                        fanout.set_meta(current.clone());
                    }
                    Err(err) => {
                        debug!("scrcpy video stream ended: {err}");
                        break;
                    }
                }
            }
        })
    };
    // The device's sound, when asked for: the codec (or the reason there is
    // none), then packets for the audio owner. The video does not depend on it.
    let audio_task = audio.map(|mut audio| {
        let fanout = fanout.clone();
        tokio::spawn(async move {
            let start = match scrcpy::read_audio_start(&mut audio).await {
                Ok(start) => start,
                Err(err) => {
                    debug!("scrcpy audio socket ended: {err}");
                    fanout.audio_unavailable("the device sent no audio".to_owned());
                    return;
                }
            };
            if let Some(reason) = start.unavailable_reason() {
                info!(?start, "scrcpy audio unavailable");
                fanout.audio_unavailable(reason);
                return;
            }
            fanout.audio_ready();
            loop {
                match scrcpy::read_audio_frame(&mut audio, is_v5).await {
                    Ok(frame) => fanout.publish_audio(frame),
                    Err(err) => {
                        debug!("scrcpy audio stream ended: {err}");
                        break;
                    }
                }
            }
        })
    });

    // A virtual display rotates by swapping its size; the physical one
    // through the window manager (see `rotate_physical`).
    let mut virtual_size = match (opts.width, opts.height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
        _ => None,
    };
    // Viewers still waiting for a keyframe (a request got lost) ask again.
    let mut retry = tokio::time::interval(Duration::from_secs(3));
    retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut video_ended = false;
    let stopped = loop {
        let mut event = tokio::select! {
            _ = &mut stop => break true,
            _ = &mut video_task => {
                video_ended = true;
                break false;
            }
            _ = retry.tick() => {
                if fanout.any_unsynced() {
                    ctl.request_keyframe(KEYFRAME_GAP);
                }
                continue;
            }
            ev = ctl_rx.recv() => match ev {
                Some(ev) => ev,
                None => break true,
            },
        };
        if exit_watch.is_some() {
            match &event {
                // Back may finish the app (or its last screen).
                ControlEvent::Key {
                    action: 1,
                    keycode: 4,
                    ..
                }
                | ControlEvent::BackOrScreenOn { action: 1 } => {
                    let _ = exit_tx.send(ExitCmd::Check);
                }
                ControlEvent::StartApp { .. } => {
                    let _ = exit_tx.send(ExitCmd::Restarted);
                }
                _ => {}
            }
        }
        // A manual resize changes what "rotated" means.
        if let (ControlEvent::ResizeDisplay { width, height }, Some(size)) =
            (&event, virtual_size.as_mut())
        {
            *size = (u32::from(*width), u32::from(*height));
        }
        if matches!(event, ControlEvent::Rotate) {
            match virtual_size.as_mut() {
                Some(size) => {
                    *size = (size.1, size.0);
                    event = ControlEvent::ResizeDisplay {
                        width: size.0.min(u32::from(u16::MAX)) as u16,
                        height: size.1.min(u32::from(u16::MAX)) as u16,
                    };
                }
                None => {
                    let state = state.clone();
                    let dev = dev.clone();
                    tokio::spawn(async move {
                        if let Err(err) = super::rotate_physical(&state, &dev).await {
                            warn!(serial = %dev.serial, "rotating the screen failed: {err:#}");
                        }
                    });
                    continue;
                }
            }
        }
        if let Err(err) = scrcpy::send_control(&mut control_wr, &event).await {
            debug!("scrcpy control write failed: {err}");
            break false;
        }
    };

    video_task.abort();
    secure_scan.abort();
    if let Some(task) = &exit_watch {
        task.abort();
    }
    encoder_task.abort();
    clipboard_task.abort();
    if let Some(task) = &audio_task {
        task.abort();
    }
    let _ = clipboard_task.await;
    if !video_ended {
        let _ = video_task.await;
    }
    if !stopped {
        // The stream broke by itself: the viewers' sockets close and the
        // pages reconnect (which starts a new session).
        fanout.close_all(None);
    }
    // Stop scrcpy-server before the next session may start one.
    drop(control_wr);
    drop(server_log);
    info!(%id, stopped, "scrcpy session closed");
}

/// Forwards a viewer's queue to its WebSocket.
fn to_message(out: Out, tagged: bool) -> Message {
    match out {
        Out::Text(t) => Message::Text(t.into()),
        Out::Video(v) if tagged => {
            Message::Binary(scrcpy::tag_frame(scrcpy::WS_TAG_VIDEO, &v).into())
        }
        Out::Video(v) => Message::Binary(v.to_vec().into()),
        Out::Audio(a) => Message::Binary(a.to_vec().into()),
    }
}

/// What the page says about how it connects, besides the stream options.
#[derive(Debug, Default, serde::Deserialize)]
pub(super) struct ViewQuery {
    /// The page changed a stream setting (not a plain reconnect): it
    /// restarts the shared session if the settings differ.
    pub restart: Option<bool>,
    /// The page can play audio: binary messages carry a tag byte.
    pub tagged: Option<bool>,
}

pub(super) async fn handle(
    socket: WebSocket,
    state: Arc<AppState>,
    id: String,
    opts: ScrcpyOptions,
    view: ViewQuery,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let slot = state
        .streams
        .lock()
        .unwrap()
        .entry(id.clone())
        .or_default()
        .clone();
    // Asking for audio always meant tagged binary messages.
    let tagged = view.tagged.unwrap_or(false) || opts.wants_audio();
    let mut sub = match slot
        .attach(&state, &id, &opts, view.restart.unwrap_or(false), tagged)
        .await
    {
        Ok(sub) => sub,
        Err(message) => {
            let _ = ws_tx.send(Message::Text(error_text(message).into())).await;
            return;
        }
    };
    let me = sub.id;
    loop {
        tokio::select! {
            out = sub.rx.recv() => {
                let Some(out) = out else { break };
                if ws_tx.send(to_message(out, tagged)).await.is_err() {
                    break;
                }
            }
            msg = ws_rx.next() => {
                let Some(Ok(msg)) = msg else { break };
                match msg {
                    Message::Text(text) => {
                        if viewer_message(&slot, me, &text) {
                            slot.sync_vibration(&state, &id);
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        }
    }
    drop(sub);
    slot.detach(&id, me).await;
    slot.sync_vibration(&state, &id);
}

/// What the control loop tells the app-exit watcher.
enum ExitCmd {
    /// Back was sent: without the task watcher, look soon.
    Check,
    /// The app is being started again.
    Restarted,
}

/// Without the task watcher (Android before 13, a refused registration): how
/// long after a Back the app's task list is read, once.
const FALLBACK_CHECK: Duration = Duration::from_millis(800);
/// How long to wait before starting a task watcher the device closed, and how
/// many times in a row that may happen before the fallback takes over.
const TASKWATCH_RESTART_DELAY: Duration = Duration::from_secs(3);
const TASKWATCH_RESTARTS: u8 = 3;

/// Tells the viewers the app is gone (or back).
fn announce_exit(fanout: &Fanout, serial: &str, package: &str, verdict: taskwatch::Verdict) {
    match verdict {
        taskwatch::Verdict::Gone => {
            info!(%serial, %package, "remote app left its virtual display");
            fanout.set_app_exited(Some(package.to_owned()));
        }
        taskwatch::Verdict::Returned => {
            info!(%serial, %package, "remote app is back on its virtual display");
            fanout.set_app_exited(None);
        }
    }
}

/// Watches whether `package` is still on the session's virtual display and
/// tells the viewers once it is not. The device's task watcher reports every
/// change at once ([`taskwatch`]); where it cannot run, the task list is read
/// once after each Back ([`scrcpy::appexit`]).
async fn watch_app_exit(
    adb: crate::adb::AdbClient,
    serial: String,
    package: String,
    mut display_id: tokio::sync::watch::Receiver<Option<u32>>,
    fanout: Arc<Fanout>,
    mut cmds: mpsc::UnboundedReceiver<ExitCmd>,
) {
    let display = loop {
        if let Some(id) = *display_id.borrow_and_update() {
            break id;
        }
        if display_id.changed().await.is_err() {
            debug!(%serial, "no virtual display id: not watching the app");
            return;
        }
    };
    let mut tracker = taskwatch::AppTracker::new(display, &package);
    let mut restarts = 0u8;
    'watch: loop {
        let mut watcher = taskwatch::spawn(adb.clone(), serial.clone());
        let mut ended = false;
        loop {
            let deadline = tracker.deadline();
            tokio::select! {
                update = watcher.rx.recv() => {
                    let now = tokio::time::Instant::now();
                    let verdict = match update {
                        Some(taskwatch::Update::Task(ev)) => tracker.apply(&ev, now),
                        Some(taskwatch::Update::Ready) => {
                            restarts = 0;
                            tracker.ready(now)
                        }
                        Some(taskwatch::Update::Unavailable(reason)) => {
                            if reason == taskwatch::EXITED {
                                ended = true;
                                None
                            } else {
                                debug!(%serial, %reason, "no task watcher: reading the task list after Back");
                                break 'watch;
                            }
                        }
                        None => break,
                    };
                    if let Some(verdict) = verdict {
                        announce_exit(&fanout, &serial, &package, verdict);
                    }
                }
                cmd = cmds.recv() => match cmd {
                    None => return,
                    Some(ExitCmd::Restarted) => {
                        tracker.restart();
                        fanout.set_app_exited(None);
                    }
                    Some(ExitCmd::Check) => {}
                },
                () = async {
                    match deadline {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                } => {
                    if let Some(verdict) = tracker.tick(tokio::time::Instant::now()) {
                        announce_exit(&fanout, &serial, &package, verdict);
                    }
                }
            }
        }
        // The device closed the watcher (adb reconnect, Wi-Fi blip): start it
        // again, a few times, before settling for the fallback.
        if !ended {
            break;
        }
        restarts += 1;
        if restarts > TASKWATCH_RESTARTS {
            break;
        }
        info!(%serial, "task watcher ended: restarting it");
        drop(watcher);
        tokio::time::sleep(TASKWATCH_RESTART_DELAY).await;
        tracker.resync();
    }
    fallback_app_exit(&adb, &serial, &package, display, &fanout, &mut cmds).await;
}

/// The one task-list check after a Back, for devices without the task watcher.
async fn fallback_app_exit(
    adb: &crate::adb::AdbClient,
    serial: &str,
    package: &str,
    display: u32,
    fanout: &Fanout,
    cmds: &mut mpsc::UnboundedReceiver<ExitCmd>,
) {
    let mut gone = false;
    while let Some(cmd) = cmds.recv().await {
        match cmd {
            ExitCmd::Restarted => {
                gone = false;
                fanout.set_app_exited(None);
            }
            ExitCmd::Check if !gone => {
                tokio::time::sleep(FALLBACK_CHECK).await;
                let present = match adb.shell(serial, scrcpy::appexit::DUMP_CMD).await {
                    Ok(dump) => scrcpy::appexit::app_on_display(&dump, display, package),
                    Err(err) => {
                        debug!(%serial, "app task list failed: {err:#}");
                        true
                    }
                };
                if !present {
                    gone = true;
                    announce_exit(fanout, serial, package, taskwatch::Verdict::Gone);
                }
            }
            ExitCmd::Check => {}
        }
    }
}

/// A text message from a viewer: a stream command or a control event. True
/// when the viewer's vibration wish changed (the watcher may need to start
/// or stop).
fn viewer_message(slot: &StreamSlot, me: u64, text: &str) -> bool {
    if let Ok(cmd) = serde_json::from_str::<ViewerCmd>(text) {
        match cmd {
            ViewerCmd::TakeAudio => {
                slot.fanout.take_audio(me);
            }
            ViewerCmd::ResetVideo => {
                if slot.fanout.resync(me)
                    && let Some(ctl) = slot.control()
                {
                    ctl.request_keyframe(JOIN_KEYFRAME_GAP);
                }
            }
            ViewerCmd::Vibration { on } => {
                slot.fanout.set_vibration(me, on);
                return true;
            }
        }
        return false;
    }
    let Ok(event) = serde_json::from_str::<ControlEvent>(text) else {
        return false;
    };
    if let Some(ctl) = slot.control() {
        ctl.send(event);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> ScrcpyOptions {
        serde_json::from_value(json!({ "max_size": 1920 })).unwrap()
    }

    fn with(f: impl FnOnce(&mut ScrcpyOptions)) -> ScrcpyOptions {
        let mut o = opts();
        f(&mut o);
        o
    }

    #[test]
    fn the_first_viewer_starts_the_session() {
        assert_eq!(plan(None, &opts(), false), Plan::Start);
        assert_eq!(plan(None, &opts(), true), Plan::Start);
    }

    #[test]
    fn a_plain_connect_shares_the_session_whatever_its_settings() {
        let running = opts();
        let other = with(|o| o.bitrate = Some(1));
        assert_eq!(
            plan(Some(&running), &other, false),
            Plan::Join { take_audio: false }
        );
        let audio = with(|o| o.audio = Some(true));
        assert_eq!(
            plan(Some(&running), &audio, false),
            Plan::Join { take_audio: false }
        );
    }

    #[test]
    fn a_changed_setting_restarts_the_session() {
        let running = opts();
        let other = with(|o| o.bitrate = Some(1));
        assert_eq!(plan(Some(&running), &other, true), Plan::Restart);
        // The same settings need no restart.
        assert_eq!(
            plan(Some(&running), &opts(), true),
            Plan::Join { take_audio: false }
        );
    }

    #[test]
    fn switching_audio_on_in_a_session_with_audio_takes_it_over() {
        let running = with(|o| o.audio = Some(true));
        assert_eq!(
            plan(Some(&running), &running.clone(), true),
            Plan::Join { take_audio: true }
        );
    }

    #[test]
    fn switching_audio_on_without_audio_restarts() {
        let running = opts();
        let want = with(|o| o.audio = Some(true));
        assert_eq!(plan(Some(&running), &want, true), Plan::Restart);
    }

    #[test]
    fn another_app_or_display_kind_replaces_the_stream() {
        let running = opts();
        let virt = with(|o| {
            o.width = Some(1080);
            o.height = Some(2000);
        });
        assert_eq!(plan(Some(&running), &virt, false), Plan::Replace);
        let app = with(|o| o.start_app = Some("com.example.app".into()));
        assert_eq!(plan(Some(&running), &app, true), Plan::Replace);
        // Two viewers of the same app share it.
        assert_eq!(
            plan(Some(&app), &app.clone(), false),
            Plan::Join { take_audio: false }
        );
    }

    #[test]
    fn viewer_messages_are_commands_or_control_events() {
        let slot = StreamSlot::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        slot.set_control(Some(Arc::new(Control::new(tx))));
        viewer_message(&slot, 1, r#"{"type":"rotate"}"#);
        viewer_message(&slot, 1, r#"{"type":"key","action":0,"keycode":4}"#);
        viewer_message(&slot, 1, "not json");
        assert!(matches!(rx.try_recv(), Ok(ControlEvent::Rotate)));
        assert!(matches!(rx.try_recv(), Ok(ControlEvent::Key { .. })));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_viewers_reset_video_resyncs_only_that_viewer() {
        let slot = StreamSlot::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        slot.set_control(Some(Arc::new(Control::new(tx))));
        let sub = slot.fanout.join(true, false);
        viewer_message(&slot, sub.id, r#"{"type":"reset_video"}"#);
        assert!(matches!(rx.try_recv(), Ok(ControlEvent::ResetVideo)));
        // Asking again at once does not hammer the encoder.
        viewer_message(&slot, sub.id, r#"{"type":"reset_video"}"#);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn take_audio_from_a_viewer_moves_the_audio() {
        let slot = StreamSlot::default();
        let meta = scrcpy::VideoMeta {
            device_name: "d".into(),
            codec: "h264".into(),
            width: 1,
            height: 1,
        };
        slot.fanout.begin_session(meta, true);
        let a = slot.fanout.join(true, true);
        let b = slot.fanout.join(true, false);
        viewer_message(&slot, b.id, r#"{"type":"take_audio"}"#);
        assert_eq!(slot.fanout.owner(), Some(b.id));
        drop(a);
    }

    #[tokio::test(start_paused = true)]
    async fn the_session_stops_when_the_last_viewer_leaves() {
        let slot = StreamSlot::default();
        let meta = scrcpy::VideoMeta {
            device_name: "d".into(),
            codec: "h264".into(),
            width: 1,
            height: 1,
        };
        slot.fanout.begin_session(meta, false);
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let (stopped_tx, mut stopped_rx) = oneshot::channel::<()>();
        let done = tokio::spawn(async move {
            let _ = stop_rx.await;
            let _ = stopped_tx.send(());
        });
        *slot.life.lock().await = Some(Running {
            opts: opts(),
            stop: Some(stop_tx),
            done,
        });
        let (tx, _rx) = mpsc::unbounded_channel();
        slot.set_control(Some(Arc::new(Control::new(tx))));
        let a = slot.fanout.join(true, true);
        let b = slot.fanout.join(true, false);

        slot.detach("dev", a.id).await;
        assert!(slot.life.lock().await.is_some(), "one viewer is left");
        assert!(stopped_rx.try_recv().is_err());
        assert!(slot.control().is_some());

        slot.detach("dev", b.id).await;
        assert!(slot.life.lock().await.is_none(), "nobody watches: stopped");
        assert!(
            stopped_rx.try_recv().is_ok(),
            "the session task was told to stop"
        );
        assert!(slot.control().is_none());
    }

    #[tokio::test]
    async fn the_vibration_watcher_runs_while_a_viewer_wants_it() {
        let slot = StreamSlot::default();
        let started = std::cell::Cell::new(0);
        let start = || {
            started.set(started.get() + 1);
            tokio::spawn(std::future::pending::<()>())
        };
        let a = slot.fanout.join(true, false);
        let b = slot.fanout.join(true, false);
        assert!(!slot.reconcile_vibration(start), "nobody wants it");
        assert!(viewer_message(
            &slot,
            a.id,
            r#"{"type":"vibration","on":true}"#
        ));
        assert!(slot.reconcile_vibration(start));
        // A second asker shares the watcher.
        assert!(viewer_message(
            &slot,
            b.id,
            r#"{"type":"vibration","on":true}"#
        ));
        assert!(!slot.reconcile_vibration(start));
        assert_eq!(started.get(), 1);
        // One leaving keeps it; the last one stops it.
        slot.fanout.leave(a.id);
        assert!(!slot.reconcile_vibration(start));
        assert!(slot.vib.lock().unwrap().is_some());
        assert!(viewer_message(
            &slot,
            b.id,
            r#"{"type":"vibration","on":false}"#
        ));
        assert!(!slot.reconcile_vibration(start));
        assert!(slot.vib.lock().unwrap().is_none(), "stopped");
        // Asking again starts a fresh one.
        assert!(viewer_message(
            &slot,
            b.id,
            r#"{"type":"vibration","on":true}"#
        ));
        assert!(slot.reconcile_vibration(start));
        assert_eq!(started.get(), 2);
    }

    #[test]
    fn watcher_updates_reach_the_target_viewer() {
        let slot = StreamSlot::default();
        let mut sub = slot.fanout.join(true, false);
        slot.fanout.set_vibration(sub.id, true);
        apply_vibration(
            &slot.fanout,
            vibration::Update::Event(vibration::Event::Pulse { ms: 11 }),
        );
        apply_vibration(&slot.fanout, vibration::Update::Event(vibration::Event::On));
        apply_vibration(
            &slot.fanout,
            vibration::Update::Event(vibration::Event::Off { ms: 40 }),
        );
        apply_vibration(
            &slot.fanout,
            vibration::Update::Unavailable("Android 11".into()),
        );
        let mut got = Vec::new();
        while let Ok(Out::Text(t)) = sub.rx.try_recv() {
            got.push(serde_json::from_str::<serde_json::Value>(&t).unwrap());
        }
        let vib: Vec<_> = got.iter().filter(|v| v["type"] == "vibrate").collect();
        assert_eq!(vib.len(), 3);
        assert_eq!(vib[0]["pulse_ms"], 11);
        assert!(vib[0].get("on").is_none());
        assert_eq!(vib[1]["on"], true);
        assert_eq!(vib[2]["on"], false);
        assert_eq!(vib[2]["ms"], 40);
        let un = got
            .iter()
            .find(|v| v["type"] == "vibration_unavailable")
            .unwrap();
        assert_eq!(un["reason"], "vibration unavailable: Android 11");
    }

    #[test]
    fn messages_are_tagged_only_for_viewers_that_asked() {
        let frame = Arc::new(vec![9u8, 8]);
        let Message::Binary(tagged) = to_message(Out::Video(frame.clone()), true) else {
            panic!("binary")
        };
        assert_eq!(&tagged[..], &[0, 9, 8]);
        let Message::Binary(plain) = to_message(Out::Video(frame), false) else {
            panic!("binary")
        };
        assert_eq!(&plain[..], &[9, 8]);
        let audio = Arc::new(vec![1u8, 2]);
        let Message::Binary(a) = to_message(Out::Audio(audio), true) else {
            panic!("binary")
        };
        assert_eq!(&a[..], &[1, 2]);
    }
}
