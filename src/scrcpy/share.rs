//! Several viewers of one scrcpy session.
//!
//! A device runs one scrcpy-server (older devices cannot run two encoders).
//! [`Fanout`] sits between that session's sockets and the viewers' WebSockets:
//! the session publishes video and audio packets, every viewer has its own
//! bounded queue, and the fan-out decides what each viewer gets:
//!
//! - **Video**: a viewer is "synced" once it got a keyframe; before that (a
//!   late joiner, or a viewer that fell behind and lost packets) it only
//!   receives the codec config and keyframes, so its decoder never sees a
//!   delta frame it cannot decode. A slow viewer is never waited for: a full
//!   queue drops the packet and the viewer waits for the next keyframe, which
//!   the caller asks the device for ([`Control::request_keyframe`]).
//! - **Audio**: only the *audio owner* gets audio packets (no bandwidth is
//!   spent on the others). The latest Opus config is cached for a new owner.
//! - **Text**: stream metadata, the viewer count and ownership changes go to
//!   everybody, ahead of the media.
//!
//! The type is I/O free (a viewer is an `mpsc` receiver), which keeps it
//! testable without a device.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use tokio::sync::mpsc;

use super::{ControlEvent, VideoMeta};

/// Messages a viewer's queue holds.
pub const QUEUE: usize = 256;

/// A viewer's identity inside a [`Fanout`].
pub type SubId = u64;

/// What a viewer's WebSocket is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Out {
    /// A JSON text message.
    Text(String),
    /// A video frame (12-byte header and payload, untagged).
    Video(Arc<Vec<u8>>),
    /// An audio frame as [`super::read_audio_frame`] makes it (tag byte first).
    Audio(Arc<Vec<u8>>),
}

/// What the session was started with, as far as audio is concerned.
#[derive(Debug, Clone, PartialEq, Eq)]
enum AudioState {
    /// The session runs without audio.
    Off,
    /// Audio was asked for; the codec message has not arrived yet.
    Starting,
    /// Opus packets flow.
    Ready,
    /// The device sends none (the reason is shown to the viewers).
    Unavailable(String),
}

struct Sub {
    tx: mpsc::Sender<Out>,
    /// The viewer wants the tag byte (it can play audio).
    tagged: bool,
    /// Got a keyframe since the last gap: delta frames may be sent.
    synced: bool,
    /// Got the current codec config.
    has_config: bool,
    /// The viewer asked for the device's vibrations (when: a counter, the
    /// most recent ask wins among viewers).
    vib: Option<u64>,
    /// What the viewer was last told about being the vibration target.
    vib_target: bool,
}

struct Inner {
    capacity: usize,
    next_id: SubId,
    subs: BTreeMap<SubId, Sub>,
    meta: Option<VideoMeta>,
    encoder: Option<String>,
    video_config: Option<Arc<Vec<u8>>>,
    audio: AudioState,
    audio_config: Option<Arc<Vec<u8>>>,
    owner: Option<SubId>,
    vib_seq: u64,
    /// Why the device's vibrations cannot be forwarded (told to every
    /// viewer that asks for them).
    vib_unavailable: Option<String>,
    /// The remote app that left its virtual display (told to every viewer,
    /// also to one that joins later).
    app_exited: Option<String>,
}

/// The viewers of one device's stream.
pub struct Fanout {
    inner: Mutex<Inner>,
}

impl Default for Fanout {
    fn default() -> Self {
        Self::with_capacity(QUEUE)
    }
}

/// A viewer: its id and the queue to forward to its WebSocket.
pub struct Subscription {
    pub id: SubId,
    pub rx: mpsc::Receiver<Out>,
    /// The viewer joined a running stream: ask the device for a keyframe.
    pub needs_keyframe: bool,
}

/// What [`Fanout::take_audio`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Take {
    /// The viewer now owns the audio.
    Taken,
    /// It owned it already.
    Already,
    /// The session has no audio to take.
    NoAudio,
}

fn json_text(v: serde_json::Value) -> Out {
    Out::Text(v.to_string())
}

fn flags(frame: &[u8]) -> u64 {
    frame
        .get(..8)
        .map(|b| u64::from_be_bytes(b.try_into().unwrap()))
        .unwrap_or(0)
}

/// The config flag (bit 63) of a normalized packet header.
fn is_config(frame: &[u8]) -> bool {
    flags(frame) & (1 << 63) != 0
}

/// The keyframe flag (bit 62) of a normalized video packet header.
fn is_keyframe(frame: &[u8]) -> bool {
    flags(frame) & (1 << 62) != 0
}

impl Inner {
    /// Queues a text message; a viewer whose queue is full is dropped (its
    /// WebSocket closes), media never fills the queue that far.
    fn text(&mut self, id: SubId, msg: Out) {
        let gone = match self.subs.get(&id) {
            Some(sub) => sub.tx.try_send(msg).is_err(),
            None => false,
        };
        if gone {
            self.remove(id);
        }
    }

    fn text_all(&mut self, msg: Out) {
        let ids: Vec<SubId> = self.subs.keys().copied().collect();
        for id in ids {
            self.text(id, msg.clone());
        }
    }

    fn remove(&mut self, id: SubId) {
        self.subs.remove(&id);
        if self.owner == Some(id) {
            self.owner = None;
        }
    }

    /// Room left for media: the last slots are kept for text.
    fn media_room(&self, sub: &Sub) -> bool {
        sub.tx.capacity() > (self.capacity / 8).max(1)
    }

    fn audio_active(&self) -> bool {
        matches!(self.audio, AudioState::Starting | AudioState::Ready)
    }

    fn audio_status(&self, id: SubId) -> Out {
        json_text(json!({
            "type": "audio_owner",
            "session_audio": self.audio_active(),
            "owner": self.owner == Some(id),
        }))
    }

    fn viewers_msg(&self) -> Out {
        json_text(json!({ "type": "viewers", "count": self.subs.len() }))
    }

    /// Tells a viewer it owns the audio: ownership, the codec, the config.
    fn grant_audio(&mut self, id: SubId) {
        let status = self.audio_status(id);
        self.text(id, status);
        if self.audio == AudioState::Ready {
            self.text(id, audio_codec_msg());
            if let Some(cfg) = self.audio_config.clone() {
                self.try_media(id, Out::Audio(cfg));
            }
        }
    }

    fn try_media(&mut self, id: SubId, msg: Out) -> bool {
        match self.subs.get(&id) {
            Some(sub) if self.media_room(sub) => sub.tx.try_send(msg).is_ok(),
            _ => false,
        }
    }

    /// The viewer that gets the device's vibrations: the audio owner when
    /// it asked for them, else the viewer that asked most recently.
    fn vibration_target(&self) -> Option<SubId> {
        if let Some(owner) = self.owner
            && self.subs.get(&owner).is_some_and(|s| s.vib.is_some())
        {
            return Some(owner);
        }
        self.subs
            .iter()
            .filter_map(|(id, s)| s.vib.map(|when| (when, *id)))
            .max()
            .map(|(_, id)| id)
    }

    /// Tells the viewers that asked for vibrations whether they are the
    /// target now (only when that changed).
    fn refresh_vibration(&mut self) {
        let target = self.vibration_target();
        let ids: Vec<SubId> = self.subs.keys().copied().collect();
        for id in ids {
            let is = target == Some(id);
            let changed = match self.subs.get_mut(&id) {
                Some(sub) if sub.vib.is_some() && sub.vib_target != is => {
                    sub.vib_target = is;
                    true
                }
                _ => false,
            };
            if changed {
                self.text(
                    id,
                    json_text(json!({ "type": "vibration_target", "target": is })),
                );
            }
        }
    }

    fn broadcast_audio_status(&mut self) {
        let ids: Vec<SubId> = self.subs.keys().copied().collect();
        for id in ids {
            let status = self.audio_status(id);
            self.text(id, status);
        }
    }
}

fn audio_codec_msg() -> Out {
    json_text(json!({
        "type": "audio",
        "codec": "opus",
        "sample_rate": 48000,
        "channels": 2,
    }))
}

impl Fanout {
    pub fn with_capacity(capacity: usize) -> Self {
        Fanout {
            inner: Mutex::new(Inner {
                capacity,
                next_id: 1,
                subs: BTreeMap::new(),
                meta: None,
                encoder: None,
                video_config: None,
                audio: AudioState::Off,
                audio_config: None,
                owner: None,
                vib_seq: 0,
                vib_unavailable: None,
                app_exited: None,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A new session starts (or the running one restarts with other
    /// settings): the caches are dropped, the viewers that stay wait for the
    /// new session's config and keyframe, and nobody owns the audio.
    pub fn begin_session(&self, meta: VideoMeta, audio: bool) {
        let mut g = self.lock();
        g.meta = Some(meta.clone());
        g.encoder = None;
        g.app_exited = None;
        g.video_config = None;
        g.audio_config = None;
        g.owner = None;
        g.audio = if audio {
            AudioState::Starting
        } else {
            AudioState::Off
        };
        for sub in g.subs.values_mut() {
            sub.synced = false;
            sub.has_config = false;
        }
        if !g.subs.is_empty() {
            g.text_all(json_text(json!({ "type": "meta", "meta": meta })));
            g.broadcast_audio_status();
        }
        g.refresh_vibration();
    }

    /// Adds a viewer. It gets the stream metadata, the audio state and, when
    /// the stream already runs, the cached codec config; video follows with
    /// the next keyframe. `claim_audio` makes it the audio owner (when the
    /// session has audio); a plain joiner never takes audio away.
    pub fn join(&self, tagged: bool, claim_audio: bool) -> Subscription {
        let mut g = self.lock();
        let (tx, rx) = mpsc::channel(g.capacity);
        let id = g.next_id;
        g.next_id += 1;
        let cached = g.video_config.clone();
        g.subs.insert(
            id,
            Sub {
                tx,
                tagged,
                synced: false,
                has_config: cached.is_some(),
                vib: None,
                vib_target: false,
            },
        );
        if let Some(meta) = g.meta.clone() {
            g.text(id, json_text(json!({ "type": "meta", "meta": meta })));
        }
        if let Some(name) = g.encoder.clone() {
            g.text(id, json_text(json!({ "type": "encoder", "encoder": name })));
        }
        if let Some(package) = g.app_exited.clone() {
            g.text(
                id,
                json_text(json!({ "type": "app_exited", "package": package })),
            );
        }
        if claim_audio && tagged && g.audio_active() && g.owner.is_none() {
            g.owner = Some(id);
        }
        let status = g.audio_status(id);
        g.text(id, status);
        if let AudioState::Unavailable(reason) = g.audio.clone() {
            g.text(
                id,
                json_text(json!({ "type": "audio_unavailable", "reason": reason })),
            );
        }
        if g.owner == Some(id) && g.audio == AudioState::Ready {
            g.grant_audio(id);
        }
        let needs_keyframe = cached.is_some();
        if let Some(cfg) = cached {
            g.try_media(id, Out::Video(cfg));
        }
        let viewers = g.viewers_msg();
        g.text_all(viewers);
        g.refresh_vibration();
        Subscription {
            id,
            rx,
            needs_keyframe,
        }
    }

    /// Removes a viewer; returns how many are left. An owner leaving leaves
    /// the audio without owner (the others get the "take over" button).
    pub fn leave(&self, id: SubId) -> usize {
        let mut g = self.lock();
        let was_owner = g.owner == Some(id);
        if g.subs.contains_key(&id) {
            g.remove(id);
            let viewers = g.viewers_msg();
            g.text_all(viewers);
            if was_owner {
                g.broadcast_audio_status();
            }
            g.refresh_vibration();
        }
        g.subs.len()
    }

    pub fn viewers(&self) -> usize {
        self.lock().subs.len()
    }

    /// A viewer asks for (or stops asking for) the device's vibrations. They
    /// go to one viewer at a time, see [`Inner::vibration_target`].
    pub fn set_vibration(&self, id: SubId, on: bool) {
        let mut g = self.lock();
        g.vib_seq += 1;
        let when = g.vib_seq;
        let reason = g.vib_unavailable.clone();
        let Some(sub) = g.subs.get_mut(&id) else {
            return;
        };
        sub.vib = on.then_some(when);
        if !on {
            sub.vib_target = false;
        } else if let Some(reason) = reason {
            g.text(
                id,
                json_text(json!({ "type": "vibration_unavailable", "reason": reason })),
            );
        }
        g.refresh_vibration();
    }

    /// Some viewer wants the device's vibrations.
    pub fn vibration_wanted(&self) -> bool {
        self.lock().subs.values().any(|s| s.vib.is_some())
    }

    /// A new vibration watcher starts: the last failure is forgotten.
    pub fn reset_vibration_unavailable(&self) {
        self.lock().vib_unavailable = None;
    }

    /// The device's vibrations cannot be forwarded: the viewers that asked
    /// for them are told, once per watcher.
    pub fn vibration_unavailable(&self, reason: String) {
        let mut g = self.lock();
        if g.vib_unavailable.is_some() {
            return;
        }
        g.vib_unavailable = Some(reason.clone());
        let ids: Vec<SubId> = g
            .subs
            .iter()
            .filter(|(_, s)| s.vib.is_some())
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            g.text(
                id,
                json_text(json!({ "type": "vibration_unavailable", "reason": reason })),
            );
        }
    }

    /// The device started (`on`) or stopped vibrating; the target viewer
    /// hears of it at once. `ms` is how long a stopped vibration lasted.
    /// False when nobody is the target.
    pub fn vibrate(&self, on: bool, ms: Option<u64>) -> bool {
        let mut g = self.lock();
        let Some(target) = g.vibration_target() else {
            return false;
        };
        let mut msg = json!({ "type": "vibrate", "on": on });
        if let Some(ms) = ms {
            msg["ms"] = json!(ms);
        }
        g.text(target, json_text(msg));
        true
    }

    /// A short device vibration that is over (it lasted `ms`): the target
    /// viewer plays it as one pulse. False when nobody is the target.
    pub fn vibrate_pulse(&self, ms: u64) -> bool {
        let mut g = self.lock();
        let Some(target) = g.vibration_target() else {
            return false;
        };
        g.text(
            target,
            json_text(json!({ "type": "vibrate", "pulse_ms": ms })),
        );
        true
    }

    /// The viewer that owns the audio.
    #[cfg(test)]
    pub fn owner(&self) -> Option<SubId> {
        self.lock().owner
    }

    /// Makes `id` the audio owner; the previous one is told.
    pub fn take_audio(&self, id: SubId) -> Take {
        let mut g = self.lock();
        // An untagged viewer cannot tell audio frames from video.
        if !g.audio_active() || !g.subs.get(&id).is_some_and(|s| s.tagged) {
            return Take::NoAudio;
        }
        if g.owner == Some(id) {
            return Take::Already;
        }
        let previous = g.owner.replace(id);
        if let Some(prev) = previous {
            let status = g.audio_status(prev);
            g.text(prev, status);
        }
        g.grant_audio(id);
        g.refresh_vibration();
        Take::Taken
    }

    /// Whether the session carries audio (on or about to be).
    #[cfg(test)]
    pub fn has_audio(&self) -> bool {
        self.lock().audio_active()
    }

    /// The video size changed (a rotation or resize).
    /// The device's stream description. scrcpy 5 repeats it with every
    /// keyframe request (`RESET_VIDEO`); viewers only hear about a change,
    /// since each `meta` makes a page rebuild its decoder.
    pub fn set_meta(&self, meta: VideoMeta) {
        let mut g = self.lock();
        if g.meta.as_ref() == Some(&meta) {
            return;
        }
        g.meta = Some(meta.clone());
        g.text_all(json_text(json!({ "type": "meta", "meta": meta })));
    }

    pub fn set_encoder(&self, name: String) {
        let mut g = self.lock();
        g.text_all(json_text(json!({ "type": "encoder", "encoder": name })));
        g.encoder = Some(name);
    }

    /// The remote app left its virtual display (`Some`) or is being started
    /// again (`None`): everybody is told, a later joiner too.
    pub fn set_app_exited(&self, package: Option<String>) {
        let mut g = self.lock();
        let msg = match &package {
            Some(package) => json!({ "type": "app_exited", "package": package }),
            None => json!({ "type": "app_started" }),
        };
        g.app_exited = package;
        g.text_all(json_text(msg));
    }

    /// A text message for everybody (the device clipboard).
    pub fn broadcast(&self, msg: serde_json::Value) {
        self.lock().text_all(json_text(msg));
    }

    /// The device sends no audio: every viewer learns why.
    pub fn audio_unavailable(&self, reason: String) {
        let mut g = self.lock();
        if g.audio == AudioState::Off {
            return;
        }
        g.audio = AudioState::Unavailable(reason.clone());
        g.text_all(json_text(
            json!({ "type": "audio_unavailable", "reason": reason }),
        ));
        g.broadcast_audio_status();
    }

    /// The audio codec arrived: the owner (if any) can start playing.
    pub fn audio_ready(&self) {
        let mut g = self.lock();
        if g.audio != AudioState::Starting {
            return;
        }
        g.audio = AudioState::Ready;
        if let Some(owner) = g.owner {
            g.grant_audio(owner);
        }
    }

    /// A viewer lost its decoder (or asks for a fresh picture): it waits for
    /// the next config and keyframe again. True if the device must be asked.
    pub fn resync(&self, id: SubId) -> bool {
        let mut g = self.lock();
        let cached = g.video_config.clone();
        let Some(sub) = g.subs.get_mut(&id) else {
            return false;
        };
        sub.synced = false;
        sub.has_config = cached.is_some();
        if let Some(cfg) = cached {
            g.try_media(id, Out::Video(cfg));
        }
        true
    }

    /// Some viewer still waits for a keyframe.
    pub fn any_unsynced(&self) -> bool {
        let g = self.lock();
        g.video_config.is_some() && g.subs.values().any(|s| !s.synced)
    }

    /// Hands a video packet (normalized header, see `read_video_packet`) to
    /// the viewers. True when some viewer fell behind and needs a keyframe.
    pub fn publish_video(&self, frame: Vec<u8>) -> bool {
        let config = is_config(&frame);
        let key = is_keyframe(&frame);
        let frame = Arc::new(frame);
        let mut g = self.lock();
        let ids: Vec<SubId> = g.subs.keys().copied().collect();
        let mut behind = false;
        if config {
            let changed = g
                .video_config
                .as_ref()
                .is_none_or(|old| old.get(12..) != frame.get(12..));
            g.video_config = Some(frame.clone());
            for id in ids {
                let send = {
                    let Some(sub) = g.subs.get_mut(&id) else {
                        continue;
                    };
                    if changed {
                        // A new config means a new decoder: its keyframe follows.
                        sub.synced = false;
                    }
                    let send = changed || !sub.has_config;
                    sub.has_config = true;
                    send
                };
                if send && !g.try_media(id, Out::Video(frame.clone())) {
                    if let Some(sub) = g.subs.get_mut(&id) {
                        sub.synced = false;
                        sub.has_config = false;
                    }
                    behind = true;
                }
            }
            return behind;
        }
        for id in ids {
            let wants = match g.subs.get(&id) {
                Some(sub) => key || sub.synced,
                None => false,
            };
            if !wants {
                continue;
            }
            let sent = g.try_media(id, Out::Video(frame.clone()));
            if let Some(sub) = g.subs.get_mut(&id) {
                if sent {
                    if key {
                        sub.synced = true;
                    }
                } else if sub.synced || key {
                    // Fell behind: wait for the next keyframe.
                    sub.synced = false;
                    behind = true;
                }
            }
        }
        behind
    }

    /// Hands an audio packet (tag byte first) to the owner only.
    pub fn publish_audio(&self, frame: Vec<u8>) {
        let config = frame.get(1..).is_some_and(is_config);
        let frame = Arc::new(frame);
        let mut g = self.lock();
        if config {
            g.audio_config = Some(frame.clone());
        }
        if let Some(owner) = g.owner {
            g.try_media(owner, Out::Audio(frame));
        }
    }

    /// Ends the stream for everybody: an optional last message, then the
    /// queues close and every WebSocket with them.
    pub fn close_all(&self, last: Option<String>) {
        let mut g = self.lock();
        if let Some(msg) = last {
            g.text_all(Out::Text(msg));
        }
        g.subs.clear();
        g.owner = None;
    }
}

/// The control socket of the running session, shared by the viewers.
pub struct Control {
    tx: mpsc::UnboundedSender<ControlEvent>,
    last_reset: Mutex<Option<Instant>>,
}

impl Control {
    pub fn new(tx: mpsc::UnboundedSender<ControlEvent>) -> Self {
        Control {
            tx,
            last_reset: Mutex::new(None),
        }
    }

    /// Queues a control event; false when the session is gone.
    pub fn send(&self, event: ControlEvent) -> bool {
        self.tx.send(event).is_ok()
    }

    /// Asks the encoder for a fresh config and keyframe, at most once per
    /// `min_gap` (several viewers joining at once share one reset).
    pub fn request_keyframe(&self, min_gap: Duration) -> bool {
        let mut last = self.last_reset.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if last.is_some_and(|t| now.duration_since(t) < min_gap) {
            return false;
        }
        *last = Some(now);
        self.send(ControlEvent::ResetVideo)
    }
}

/// What a viewer may say besides control events.
#[derive(Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ViewerCmd {
    /// Become the audio owner.
    TakeAudio,
    /// The viewer lost its picture: it needs a config and a keyframe.
    ResetVideo,
    /// The viewer wants (or no longer wants) the device's vibrations.
    Vibration { on: bool },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta() -> VideoMeta {
        VideoMeta {
            device_name: "dev".into(),
            codec: "h264".into(),
            width: 100,
            height: 200,
        }
    }

    fn frame(flags: u64, payload: &[u8]) -> Vec<u8> {
        let mut v = flags.to_be_bytes().to_vec();
        v.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        v.extend_from_slice(payload);
        v
    }

    const CONFIG: u64 = 1 << 63;
    const KEY: u64 = 1 << 62;

    fn config(p: &[u8]) -> Vec<u8> {
        frame(CONFIG, p)
    }
    fn key(pts: u64) -> Vec<u8> {
        frame(KEY | pts, b"K")
    }
    fn delta(pts: u64) -> Vec<u8> {
        frame(pts, b"D")
    }
    fn audio(config: bool, p: &[u8]) -> Vec<u8> {
        let mut v = vec![1u8];
        v.extend(frame(if config { CONFIG } else { 5 }, p));
        v
    }

    fn drain(sub: &mut Subscription) -> Vec<Out> {
        let mut out = Vec::new();
        while let Ok(m) = sub.rx.try_recv() {
            out.push(m);
        }
        out
    }

    fn texts(msgs: &[Out]) -> Vec<serde_json::Value> {
        msgs.iter()
            .filter_map(|m| match m {
                Out::Text(t) => serde_json::from_str(t).ok(),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn an_exited_app_is_told_to_everybody_and_to_a_later_joiner() {
        let f = Fanout::default();
        let mut a = f.join(false, false);
        drain(&mut a);
        f.set_app_exited(Some("com.example.app".into()));
        let got = texts(&drain(&mut a));
        assert!(
            got.iter()
                .any(|v| v["type"] == "app_exited" && v["package"] == "com.example.app")
        );
        let mut b = f.join(false, false);
        let got = texts(&drain(&mut b));
        assert!(got.iter().any(|v| v["type"] == "app_exited"));
        f.set_app_exited(None);
        assert!(
            texts(&drain(&mut a))
                .iter()
                .any(|v| v["type"] == "app_started")
        );
        let mut c = f.join(false, false);
        assert!(
            !texts(&drain(&mut c))
                .iter()
                .any(|v| v["type"] == "app_exited")
        );
    }

    fn videos(msgs: &[Out]) -> Vec<Vec<u8>> {
        msgs.iter()
            .filter_map(|m| match m {
                Out::Video(v) => Some(v.to_vec()),
                _ => None,
            })
            .collect()
    }

    fn types(msgs: &[Out]) -> Vec<String> {
        texts(msgs)
            .iter()
            .map(|v| v["type"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn first_viewer_gets_meta_then_the_stream() {
        let f = Fanout::default();
        f.begin_session(meta(), false);
        let mut a = f.join(true, true);
        assert!(!a.needs_keyframe, "nothing cached yet, the stream starts");
        assert!(!f.publish_video(config(b"sps")));
        f.publish_video(key(0));
        f.publish_video(delta(1));
        let got = drain(&mut a);
        assert_eq!(types(&got)[0], "meta");
        assert_eq!(videos(&got), vec![config(b"sps"), key(0), delta(1)]);
    }

    #[test]
    fn an_unchanged_meta_is_not_repeated() {
        // scrcpy 5 sends the stream description again after every RESET_VIDEO;
        // a repeated meta made pages rebuild their decoder and stay black.
        let f = Fanout::default();
        f.begin_session(meta(), false);
        let mut a = f.join(true, false);
        drain(&mut a);
        f.set_meta(meta());
        assert!(types(&drain(&mut a)).iter().all(|t| t != "meta"));
        let rotated = VideoMeta {
            width: 200,
            height: 100,
            ..meta()
        };
        f.set_meta(rotated);
        assert_eq!(types(&drain(&mut a)), vec!["meta"]);
    }

    #[test]
    fn late_joiner_gets_config_then_waits_for_a_keyframe() {
        let f = Fanout::default();
        f.begin_session(meta(), false);
        let mut a = f.join(true, true);
        f.publish_video(config(b"sps"));
        f.publish_video(key(0));
        drain(&mut a);

        let mut b = f.join(true, false);
        assert!(
            b.needs_keyframe,
            "joined a running stream: ask for a keyframe"
        );
        assert!(f.any_unsynced());
        // A delta frame is of no use to it.
        f.publish_video(delta(1));
        let got = drain(&mut b);
        assert_eq!(videos(&got), vec![config(b"sps")]);
        assert_eq!(types(&got)[0], "meta");
        // The reset's config (unchanged: not sent again) and keyframe.
        f.publish_video(config(b"sps"));
        f.publish_video(key(2));
        f.publish_video(delta(3));
        assert_eq!(videos(&drain(&mut b)), vec![key(2), delta(3)]);
        assert!(!f.any_unsynced());
        // The first viewer is not disturbed by the unchanged config.
        let a_got = videos(&drain(&mut a));
        assert_eq!(a_got, vec![delta(1), key(2), delta(3)]);
    }

    #[test]
    fn a_changed_config_reaches_everybody_and_waits_for_a_keyframe() {
        let f = Fanout::default();
        f.begin_session(meta(), false);
        let mut a = f.join(true, true);
        f.publish_video(config(b"one"));
        f.publish_video(key(0));
        drain(&mut a);
        f.publish_video(config(b"two"));
        f.publish_video(delta(1)); // not decodable with the new config
        f.publish_video(key(2));
        assert_eq!(videos(&drain(&mut a)), vec![config(b"two"), key(2)]);
    }

    #[test]
    fn a_slow_viewer_does_not_stall_the_others() {
        let f = Fanout::with_capacity(8);
        f.begin_session(meta(), false);
        let mut fast = f.join(true, true);
        let mut slow = f.join(true, false);
        f.publish_video(config(b"sps"));
        f.publish_video(key(0));
        drain(&mut fast);
        // `slow` never reads. Its queue fills; publishing never blocks and
        // the fast viewer keeps every packet.
        let mut behind = false;
        for pts in 1..40 {
            behind |= f.publish_video(delta(pts));
            assert_eq!(videos(&drain(&mut fast)), vec![delta(pts)]);
        }
        assert!(behind, "the fan-out reports the viewer that fell behind");
        // The slow viewer dropped packets and now waits for a keyframe:
        // deltas are skipped, the next keyframe resumes it.
        let backlog = drain(&mut slow).len();
        assert!(backlog <= 8);
        f.publish_video(delta(100));
        assert!(drain(&mut slow).is_empty());
        f.publish_video(key(101));
        f.publish_video(delta(102));
        assert_eq!(videos(&drain(&mut slow)), vec![key(101), delta(102)]);
        assert_eq!(f.viewers(), 2, "being slow does not evict the viewer");
    }

    #[test]
    fn text_still_fits_when_media_filled_the_queue() {
        let f = Fanout::with_capacity(8);
        f.begin_session(meta(), false);
        let mut slow = f.join(true, false);
        f.publish_video(config(b"x"));
        for pts in 0..20 {
            f.publish_video(key(pts));
        }
        f.broadcast(json!({ "type": "clipboard", "text": "hi" }));
        let got = drain(&mut slow);
        assert!(types(&got).contains(&"clipboard".to_owned()));
    }

    #[test]
    fn audio_goes_to_the_owner_only() {
        let f = Fanout::default();
        f.begin_session(meta(), true);
        let mut a = f.join(true, true);
        let mut b = f.join(true, false);
        assert_eq!(f.owner(), Some(a.id));
        f.audio_ready();
        f.publish_audio(audio(true, b"OpusHead"));
        f.publish_audio(audio(false, b"pkt"));
        let a_got = drain(&mut a);
        let b_got = drain(&mut b);
        let a_audio = a_got.iter().filter(|m| matches!(m, Out::Audio(_))).count();
        let b_audio = b_got.iter().filter(|m| matches!(m, Out::Audio(_))).count();
        assert_eq!(a_audio, 2);
        assert_eq!(b_audio, 0, "no audio bandwidth for a non-owner");
        assert!(types(&a_got).contains(&"audio".to_owned()));
        assert!(!types(&b_got).contains(&"audio".to_owned()));
        // b is told the session has audio that it does not own.
        let status = texts(&b_got)
            .into_iter()
            .rfind(|v| v["type"] == "audio_owner")
            .unwrap();
        assert_eq!(status["session_audio"], true);
        assert_eq!(status["owner"], false);
    }

    #[test]
    fn a_joiner_does_not_steal_the_audio() {
        let f = Fanout::default();
        f.begin_session(meta(), true);
        let a = f.join(true, true);
        f.audio_ready();
        let _b = f.join(true, false);
        assert_eq!(f.owner(), Some(a.id));
        // Even one that asks to claim it does not, while somebody owns it.
        let _c = f.join(true, true);
        assert_eq!(f.owner(), Some(a.id));
    }

    #[test]
    fn taking_the_audio_over_moves_it_and_tells_both() {
        let f = Fanout::default();
        f.begin_session(meta(), true);
        let mut a = f.join(true, true);
        let mut b = f.join(true, false);
        f.audio_ready();
        f.publish_audio(audio(true, b"OpusHead"));
        drain(&mut a);
        drain(&mut b);

        assert_eq!(f.take_audio(b.id), Take::Taken);
        assert_eq!(f.owner(), Some(b.id));
        assert_eq!(f.take_audio(b.id), Take::Already);

        let a_got = drain(&mut a);
        let a_status = texts(&a_got).pop().unwrap();
        assert_eq!(a_status["type"], "audio_owner");
        assert_eq!(a_status["owner"], false);
        // The new owner gets the status, the codec and the cached OpusHead.
        let b_got = drain(&mut b);
        assert_eq!(types(&b_got), vec!["audio_owner", "audio"]);
        let head = b_got
            .iter()
            .find_map(|m| match m {
                Out::Audio(a) => Some(a.to_vec()),
                _ => None,
            })
            .expect("cached OpusHead");
        assert_eq!(head, audio(true, b"OpusHead"));
        // From now on only b hears.
        f.publish_audio(audio(false, b"pkt"));
        assert!(drain(&mut a).is_empty());
        assert_eq!(drain(&mut b).len(), 1);
    }

    #[test]
    fn a_viewer_that_cannot_play_audio_never_owns_it() {
        let f = Fanout::default();
        f.begin_session(meta(), true);
        let plain = f.join(false, true);
        assert_eq!(f.owner(), None);
        assert_eq!(f.take_audio(plain.id), Take::NoAudio);
    }

    #[test]
    fn taking_audio_needs_a_session_with_audio() {
        let f = Fanout::default();
        f.begin_session(meta(), false);
        let a = f.join(true, true);
        assert_eq!(f.take_audio(a.id), Take::NoAudio);
        assert_eq!(f.owner(), None);
    }

    #[test]
    fn the_owner_leaving_leaves_no_owner() {
        let f = Fanout::default();
        f.begin_session(meta(), true);
        let a = f.join(true, true);
        let mut b = f.join(true, false);
        f.audio_ready();
        drain(&mut b);
        assert_eq!(f.leave(a.id), 1);
        assert_eq!(f.owner(), None);
        let got = texts(&drain(&mut b));
        assert!(
            got.iter()
                .any(|v| v["type"] == "viewers" && v["count"] == 1)
        );
        let status = got.iter().rfind(|v| v["type"] == "audio_owner").unwrap();
        assert_eq!(status["owner"], false);
        assert_eq!(status["session_audio"], true);
        // Audio is dropped, not queued, while nobody owns it.
        f.publish_audio(audio(false, b"pkt"));
        assert!(drain(&mut b).is_empty());
        // The remaining viewer can take it.
        assert_eq!(f.take_audio(b.id), Take::Taken);
    }

    #[test]
    fn last_viewer_leaving_reports_zero() {
        let f = Fanout::default();
        f.begin_session(meta(), false);
        let a = f.join(true, true);
        let b = f.join(true, false);
        assert_eq!(f.viewers(), 2);
        assert_eq!(f.leave(a.id), 1);
        assert_eq!(f.leave(b.id), 0, "the caller stops the session at zero");
        assert_eq!(f.leave(b.id), 0, "leaving twice is harmless");
    }

    #[test]
    fn viewer_count_is_announced() {
        let f = Fanout::default();
        f.begin_session(meta(), false);
        let mut a = f.join(true, true);
        let _b = f.join(true, false);
        let counts: Vec<u64> = texts(&drain(&mut a))
            .iter()
            .filter(|v| v["type"] == "viewers")
            .map(|v| v["count"].as_u64().unwrap())
            .collect();
        assert_eq!(counts, vec![1, 2]);
    }

    #[test]
    fn restarting_keeps_the_viewers_and_clears_audio_ownership() {
        let f = Fanout::default();
        f.begin_session(meta(), true);
        let mut a = f.join(true, true);
        let mut b = f.join(true, false);
        f.audio_ready();
        f.publish_video(config(b"old"));
        f.publish_video(key(0));
        drain(&mut a);
        drain(&mut b);

        let mut m = meta();
        m.width = 300;
        f.begin_session(m, false);
        assert_eq!(f.owner(), None);
        assert!(!f.has_audio());
        for sub in [&mut a, &mut b] {
            let got = texts(&drain(sub));
            assert_eq!(got[0]["type"], "meta");
            assert_eq!(got[0]["meta"]["width"], 300);
            let status = got.iter().rfind(|v| v["type"] == "audio_owner").unwrap();
            assert_eq!(status["session_audio"], false);
        }
        // They wait for the new session's config and keyframe.
        f.publish_video(delta(1));
        assert!(drain(&mut a).is_empty());
        f.publish_video(config(b"new"));
        f.publish_video(key(2));
        assert_eq!(videos(&drain(&mut b)), vec![config(b"new"), key(2)]);
    }

    #[test]
    fn unavailable_audio_is_told_to_everybody_including_joiners() {
        let f = Fanout::default();
        f.begin_session(meta(), true);
        let mut a = f.join(true, true);
        f.audio_unavailable("no capture".into());
        let got = texts(&drain(&mut a));
        assert!(
            got.iter()
                .any(|v| v["type"] == "audio_unavailable" && v["reason"] == "no capture")
        );
        let mut b = f.join(true, false);
        assert!(
            texts(&drain(&mut b))
                .iter()
                .any(|v| v["type"] == "audio_unavailable")
        );
        // Nothing to take.
        assert_eq!(f.take_audio(b.id), Take::NoAudio);
    }

    #[test]
    fn resync_gives_the_cached_config_and_waits_for_a_keyframe() {
        let f = Fanout::default();
        f.begin_session(meta(), false);
        let mut a = f.join(true, true);
        f.publish_video(config(b"sps"));
        f.publish_video(key(0));
        drain(&mut a);
        assert!(f.resync(a.id));
        f.publish_video(delta(1));
        f.publish_video(key(2));
        assert_eq!(videos(&drain(&mut a)), vec![config(b"sps"), key(2)]);
        assert!(!f.resync(999));
    }

    #[test]
    fn close_all_closes_every_queue_after_the_last_message() {
        let f = Fanout::default();
        f.begin_session(meta(), false);
        let mut a = f.join(true, true);
        drain(&mut a);
        f.close_all(Some(json!({ "type": "error", "message": "x" }).to_string()));
        assert_eq!(f.viewers(), 0);
        assert!(matches!(a.rx.try_recv(), Ok(Out::Text(_))));
        assert!(matches!(
            a.rx.try_recv(),
            Err(mpsc::error::TryRecvError::Disconnected)
        ));
    }

    #[tokio::test]
    async fn keyframe_requests_are_rate_limited() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let c = Control::new(tx);
        assert!(c.request_keyframe(Duration::from_secs(60)));
        assert!(!c.request_keyframe(Duration::from_secs(60)));
        assert!(matches!(rx.recv().await, Some(ControlEvent::ResetVideo)));
        assert!(rx.try_recv().is_err());
        assert!(c.request_keyframe(Duration::ZERO));
        drop(rx);
        assert!(!c.send(ControlEvent::Rotate), "a gone session reports it");
    }

    fn vib_msgs(rx: &mut Subscription) -> Vec<serde_json::Value> {
        texts(&drain(rx))
            .into_iter()
            .filter(|v| v["type"].as_str().is_some_and(|t| t.starts_with("vib")))
            .collect()
    }

    #[test]
    fn vibration_goes_to_the_audio_owner_that_asked() {
        let f = Fanout::default();
        f.begin_session(meta(), true);
        let mut a = f.join(true, true);
        let mut b = f.join(true, false);
        assert_eq!(f.owner(), Some(a.id));
        // b asks first, then the owner: the owner gets it.
        f.set_vibration(b.id, true);
        f.set_vibration(a.id, true);
        assert!(f.vibration_wanted());
        assert!(f.vibrate(true, None));
        let got_a = vib_msgs(&mut a);
        let got_b = vib_msgs(&mut b);
        assert!(
            got_a
                .iter()
                .any(|v| v["type"] == "vibrate" && v["on"] == true)
        );
        assert!(!got_b.iter().any(|v| v["type"] == "vibrate"));
        let last_b = got_b.iter().rfind(|v| v["type"] == "vibration_target");
        assert_eq!(last_b.unwrap()["target"], false);
        let last = got_a.iter().rfind(|v| v["type"] == "vibration_target");
        assert_eq!(last.unwrap()["target"], true);
    }

    #[test]
    fn a_pulse_reaches_only_the_target() {
        let f = Fanout::default();
        f.begin_session(meta(), true);
        let mut a = f.join(true, false);
        let mut b = f.join(true, false);
        f.set_vibration(a.id, true);
        assert!(f.vibrate_pulse(12));
        let got = vib_msgs(&mut a);
        let pulse = got.iter().find(|v| v["type"] == "vibrate").unwrap();
        assert_eq!(pulse["pulse_ms"], 12);
        assert!(!vib_msgs(&mut b).iter().any(|v| v["type"] == "vibrate"));
    }

    #[test]
    fn without_an_asking_owner_the_latest_asker_gets_it() {
        let f = Fanout::default();
        f.begin_session(meta(), true);
        let mut owner = f.join(true, true);
        let mut b = f.join(true, false);
        let mut c = f.join(true, false);
        f.set_vibration(b.id, true);
        f.set_vibration(c.id, true);
        f.vibrate(false, Some(120));
        assert!(vib_msgs(&mut owner).is_empty());
        assert!(!vib_msgs(&mut b).iter().any(|v| v["type"] == "vibrate"));
        let got = vib_msgs(&mut c);
        let v = got.iter().find(|v| v["type"] == "vibrate").unwrap();
        assert_eq!(v["on"], false);
        assert_eq!(v["ms"], 120);
    }

    #[test]
    fn the_target_is_told_when_it_changes() {
        let f = Fanout::default();
        f.begin_session(meta(), true);
        let a = f.join(true, true);
        let mut b = f.join(true, false);
        f.set_vibration(b.id, true);
        let msgs = vib_msgs(&mut b);
        assert_eq!(msgs.last().unwrap()["target"], true);
        // The owner asks too: b loses the target.
        f.set_vibration(a.id, true);
        assert_eq!(vib_msgs(&mut b).last().unwrap()["target"], false);
        // b takes the audio over and is the target again.
        f.audio_ready();
        f.take_audio(b.id);
        assert_eq!(vib_msgs(&mut b).last().unwrap()["target"], true);
        // The target leaving hands it back.
        assert_eq!(f.leave(b.id), 1);
        assert!(f.vibrate(true, None));
    }

    #[test]
    fn nobody_asking_means_nobody_is_told() {
        let f = Fanout::default();
        f.begin_session(meta(), false);
        let mut a = f.join(true, false);
        assert!(!f.vibration_wanted());
        assert!(!f.vibrate(true, None));
        f.set_vibration(a.id, true);
        f.set_vibration(a.id, false);
        assert!(!f.vibration_wanted());
        assert!(!f.vibrate(true, None));
        assert!(
            !vib_msgs(&mut a).iter().any(|v| v["type"] == "vibrate"),
            "nothing vibrated"
        );
    }

    #[test]
    fn unavailable_is_said_once_to_the_askers() {
        let f = Fanout::default();
        f.begin_session(meta(), false);
        let mut a = f.join(true, false);
        let mut b = f.join(true, false);
        f.set_vibration(a.id, true);
        drain(&mut a);
        f.vibration_unavailable("Android 11".into());
        f.vibration_unavailable("again".into());
        let got = vib_msgs(&mut a);
        let n = got
            .iter()
            .filter(|v| v["type"] == "vibration_unavailable")
            .count();
        assert_eq!(n, 1);
        assert_eq!(got[0]["reason"], "Android 11");
        assert!(vib_msgs(&mut b).is_empty(), "b never asked");
        // A viewer that asks later hears it as well.
        f.set_vibration(b.id, true);
        assert!(
            vib_msgs(&mut b)
                .iter()
                .any(|v| v["type"] == "vibration_unavailable")
        );
        // A new watcher forgets it.
        f.reset_vibration_unavailable();
        f.vibration_unavailable("other".into());
        let again = vib_msgs(&mut a);
        let n = again
            .iter()
            .filter(|v| v["type"] == "vibration_unavailable")
            .count();
        assert_eq!(n, 1);
    }

    #[test]
    fn vibration_commands_parse() {
        assert_eq!(
            serde_json::from_str::<ViewerCmd>(r#"{"type":"vibration","on":true}"#).unwrap(),
            ViewerCmd::Vibration { on: true }
        );
    }

    #[test]
    fn viewer_commands_parse() {
        assert_eq!(
            serde_json::from_str::<ViewerCmd>(r#"{"type":"take_audio"}"#).unwrap(),
            ViewerCmd::TakeAudio
        );
        assert_eq!(
            serde_json::from_str::<ViewerCmd>(r#"{"type":"reset_video"}"#).unwrap(),
            ViewerCmd::ResetVideo
        );
        assert!(serde_json::from_str::<ViewerCmd>(r#"{"type":"rotate"}"#).is_err());
    }
}
