use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tracing::{debug, info, warn};

use crate::adb::AdbClient;

pub const REMOTE_SCRCPY_JAR: &str = "/data/local/tmp/adbhub-scrcpy-server.jar";

#[derive(Debug, Clone, Deserialize)]
pub struct ScrcpyOptions {
    pub max_size: Option<u32>,
    pub bitrate: Option<u32>,
    pub fps: Option<u32>,
    pub stay_awake: Option<bool>,
    /// Rotate the picture by 0/90/180/270 degrees and keep it there,
    /// whatever the device's own rotation (scrcpy `capture_orientation=@N`).
    pub orientation: Option<u16>,
    pub start_app: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub dpi: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct VideoMeta {
    pub device_name: String,
    pub codec: String,
    pub width: u32,
    pub height: u32,
}

/// Control messages sent from the Web UI to the scrcpy control socket.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlEvent {
    Touch {
        /// 0 = down, 1 = up, 2 = move
        action: u8,
        pointer_id: i64,
        x: i32,
        y: i32,
        width: u16,
        height: u16,
        pressure: Option<f32>,
    },
    Key {
        /// 0 = down, 1 = up
        action: u8,
        keycode: u32,
        repeat: Option<u32>,
        metastate: Option<u32>,
    },
    Text {
        text: String,
    },
    Scroll {
        x: i32,
        y: i32,
        width: u16,
        height: u16,
        hscroll: f32,
        vscroll: f32,
    },
    BackOrScreenOn {
        action: u8,
    },
    Clipboard {
        text: String,
        paste: Option<bool>,
    },
    /// Ask for the device clipboard (it comes back as a device message);
    /// `copy_key` 1 = press COPY first, 2 = CUT, 0 = none.
    GetClipboard {
        #[serde(default)]
        copy_key: u8,
    },
    Rotate,
    /// Restart the encoder: the client gets a fresh config and keyframe
    /// (after its decoder was lost, e.g. when a backgrounded page resumes).
    ResetVideo,
    StartApp {
        package: String,
    },
    /// Turns the device's physical screen(s) off (or back on) while it
    /// stays awake.
    SetDisplayPower {
        on: bool,
    },
    ResizeDisplay {
        width: u16,
        height: u16,
    },
}

impl ControlEvent {
    /// Encode into the official scrcpy 2.x/3.x binary control protocol.
    pub fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        match self {
            ControlEvent::Key {
                action,
                keycode,
                repeat,
                metastate,
            } => {
                buf.push(0); // TYPE_INJECT_KEYCODE
                buf.push(*action);
                buf.extend_from_slice(&keycode.to_be_bytes());
                buf.extend_from_slice(&repeat.unwrap_or(0).to_be_bytes());
                buf.extend_from_slice(&metastate.unwrap_or(0).to_be_bytes());
            }
            ControlEvent::Text { text } => {
                let bytes = text.as_bytes();
                buf.push(1); // TYPE_INJECT_TEXT
                buf.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
                buf.extend_from_slice(bytes);
            }
            ControlEvent::Touch {
                action,
                pointer_id,
                x,
                y,
                width,
                height,
                pressure,
            } => {
                buf.push(2); // TYPE_INJECT_TOUCH_EVENT
                buf.push(*action);
                buf.extend_from_slice(&pointer_id.to_be_bytes());
                buf.extend_from_slice(&x.to_be_bytes());
                buf.extend_from_slice(&y.to_be_bytes());
                buf.extend_from_slice(&width.to_be_bytes());
                buf.extend_from_slice(&height.to_be_bytes());
                let p = (pressure
                    .unwrap_or(if *action == 1 { 0.0 } else { 1.0 })
                    .clamp(0.0, 1.0)
                    * 65535.0) as u16;
                buf.extend_from_slice(&p.to_be_bytes());
                buf.extend_from_slice(&0u32.to_be_bytes()); // action_button
                buf.extend_from_slice(&0u32.to_be_bytes()); // buttons
            }
            ControlEvent::Scroll {
                x,
                y,
                width,
                height,
                hscroll,
                vscroll,
            } => {
                buf.push(3); // TYPE_INJECT_SCROLL_EVENT
                buf.extend_from_slice(&x.to_be_bytes());
                buf.extend_from_slice(&y.to_be_bytes());
                buf.extend_from_slice(&width.to_be_bytes());
                buf.extend_from_slice(&height.to_be_bytes());
                let hs = (hscroll.clamp(-1.0, 1.0) * 32767.0) as i16;
                let vs = (vscroll.clamp(-1.0, 1.0) * 32767.0) as i16;
                buf.extend_from_slice(&hs.to_be_bytes());
                buf.extend_from_slice(&vs.to_be_bytes());
                buf.extend_from_slice(&0u32.to_be_bytes()); // buttons
            }
            ControlEvent::BackOrScreenOn { action } => {
                buf.push(4); // TYPE_BACK_OR_SCREEN_ON
                buf.push(*action);
            }
            ControlEvent::GetClipboard { copy_key } => {
                buf.push(8); // TYPE_GET_CLIPBOARD
                buf.push((*copy_key).min(2));
            }
            ControlEvent::Clipboard { text, paste } => {
                let bytes = text.as_bytes();
                buf.push(9); // TYPE_SET_CLIPBOARD
                buf.extend_from_slice(&0u64.to_be_bytes()); // sequence
                buf.push(u8::from(paste.unwrap_or(false)));
                buf.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
                buf.extend_from_slice(bytes);
            }
            ControlEvent::Rotate => {
                buf.push(11); // TYPE_ROTATE_DEVICE
            }
            ControlEvent::ResetVideo => {
                buf.push(17); // TYPE_RESET_VIDEO
            }
            ControlEvent::StartApp { package } => {
                let bytes = package.as_bytes();
                let len = bytes.len().min(255);
                buf.push(16); // TYPE_START_APP
                buf.push(len as u8);
                buf.extend_from_slice(&bytes[..len]);
            }
            ControlEvent::SetDisplayPower { on } => {
                buf.push(10); // TYPE_SET_DISPLAY_POWER
                buf.push(u8::from(*on));
            }
            ControlEvent::ResizeDisplay { width, height } => {
                buf.push(21); // TYPE_RESIZE_DISPLAY
                buf.extend_from_slice(&width.to_be_bytes());
                buf.extend_from_slice(&height.to_be_bytes());
            }
        }
        buf
    }
}

pub struct ScrcpySession {
    pub meta: VideoMeta,
    pub video: TcpStream,
    pub control: TcpStream,
    /// True when the server uses scrcpy 4+/5.x session packets (bit 63 = session, 62 = config, 61 = keyframe).
    pub is_v5: bool,
    /// Keeps the server's shell stream open (that keeps `app_process` alive;
    /// dropping it stops scrcpy-server) and drains its output.
    pub server_log: ServerLog,
    /// The video encoder the server picked, once it logged it (after the handshake).
    pub encoder: tokio::sync::watch::Receiver<Option<String>>,
}

/// Background reader of the scrcpy-server shell output. The task owns the
/// shell stream: dropping this guard aborts it and so stops the server.
pub struct ServerLog(tokio::task::JoinHandle<()>);

impl Drop for ServerLog {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The encoder name in a server log line (`Using video encoder: 'c2.qti.avc.encoder'`).
pub fn parse_encoder_line(line: &str) -> Option<String> {
    let rest = line.split_once("Using video encoder: '")?.1;
    let name = rest.split_once('\'')?.0.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// Reads the shell output until it ends, publishing the encoder name.
fn spawn_server_log(
    mut shell: TcpStream,
) -> (ServerLog, tokio::sync::watch::Receiver<Option<String>>) {
    let (tx, rx) = tokio::sync::watch::channel(None);
    let task = tokio::spawn(async move {
        let mut buf = vec![0u8; 4096];
        let mut line: Vec<u8> = Vec::new();
        loop {
            let n = match shell.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            for &b in &buf[..n] {
                if b == b'\n' {
                    let text = String::from_utf8_lossy(&line);
                    if let Some(name) = parse_encoder_line(&text) {
                        debug!(encoder = %name, "scrcpy-server encoder");
                        let _ = tx.send(Some(name));
                    }
                    line.clear();
                } else if line.len() < 8192 {
                    line.push(b);
                }
            }
        }
    });
    (ServerLog(task), rx)
}

pub enum VideoPacket {
    Resize { width: u32, height: u32 },
    Media(Vec<u8>),
}

/// Locate `scrcpy-server` jar from explicit config or common Nix/Linux paths.
pub fn find_scrcpy_server_jar(configured: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = configured {
        if p.exists() {
            return Ok(p.to_path_buf());
        }
        return Err(anyhow!(
            "configured scrcpy_server_jar not found: {}",
            p.display()
        ));
    }
    if let Ok(env_path) = std::env::var("SCRCPY_SERVER_PATH") {
        let p = PathBuf::from(env_path);
        if p.exists() {
            return Ok(p);
        }
    }
    for candidate in [
        "/run/current-system/sw/share/scrcpy/scrcpy-server",
        "/usr/share/scrcpy/scrcpy-server",
        "/usr/local/share/scrcpy/scrcpy-server",
    ] {
        let p = PathBuf::from(candidate);
        if p.exists() {
            return Ok(p);
        }
    }
    Err(anyhow!(
        "scrcpy-server jar not found; set scrcpy_server_jar in config or SCRCPY_SERVER_PATH"
    ))
}

/// Start a scrcpy-server session on `serial` and return the connected video + control streams.
pub async fn start_session(
    adb: &AdbClient,
    serial: &str,
    jar_path: &Path,
    server_version: &str,
    opts: &ScrcpyOptions,
) -> Result<ScrcpySession> {
    start_session_at(
        adb,
        serial,
        jar_path,
        REMOTE_SCRCPY_JAR,
        server_version,
        opts,
    )
    .await
}

/// [`start_session`] with the jar pushed to `remote_jar`: a short-lived
/// session (a screenshot) uses its own path, so it never rewrites the jar a
/// running stream executes from. The session's `scid` is random either way.
pub async fn start_session_at(
    adb: &AdbClient,
    serial: &str,
    jar_path: &Path,
    remote_jar: &str,
    server_version: &str,
    opts: &ScrcpyOptions,
) -> Result<ScrcpySession> {
    let jar_bytes = tokio::fs::read(jar_path)
        .await
        .with_context(|| format!("reading scrcpy-server jar {}", jar_path.display()))?;
    adb.push_bytes(serial, remote_jar, &jar_bytes)
        .await
        .context("pushing scrcpy-server jar")?;

    let scid: u32 = rand::random::<u32>() & 0x7FFF_FFFF;
    let scid_hex = format!("{scid:08x}");
    let socket_name = format!("localabstract:scrcpy_{scid_hex}");

    let mut args = vec![
        format!("CLASSPATH={remote_jar}"),
        "app_process".to_owned(),
        "/".to_owned(),
        "com.genymobile.scrcpy.Server".to_owned(),
        server_version.to_owned(),
        format!("scid={scid_hex}"),
        "log_level=debug".to_owned(),
        "tunnel_forward=true".to_owned(),
        "video=true".to_owned(),
        "audio=false".to_owned(),
        "control=true".to_owned(),
        "video_codec=h264".to_owned(),
        "send_device_meta=true".to_owned(),
        "send_frame_meta=true".to_owned(),
        "send_dummy_byte=true".to_owned(),
    ];

    let virtual_size = match (opts.width, opts.height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
        _ => None,
    };
    // A flex virtual display is created at no more than max_size: let it
    // have its full size.
    let max_size = match (opts.max_size, virtual_size) {
        (Some(m), Some((w, h))) => Some(m.max(w).max(h)),
        (m, _) => m,
    };
    if let Some(max_size) = max_size {
        args.push(format!("max_size={max_size}"));
    }
    if let Some(bitrate) = opts.bitrate {
        args.push(format!("video_bit_rate={bitrate}"));
    }
    if let Some(fps) = opts.fps {
        args.push(format!("max_fps={fps}"));
    }
    if let Some(deg @ (0 | 90 | 180 | 270)) = opts.orientation {
        args.push(format!("capture_orientation=@{deg}"));
    }
    if opts.stay_awake.unwrap_or(true) {
        args.push("stay_awake=true".to_owned());
        args.push("power_on=true".to_owned());
    }
    if let Some((w, h)) = virtual_size {
        let dpi = opts.dpi.unwrap_or(420);
        args.push(format!("new_display={w}x{h}/{dpi}"));
        // Without it scrcpy refuses RESIZE_DISPLAY ("Cannot resize a
        // non-flex display"): the resize options and rotating a virtual
        // screen need it.
        args.push("flex_display=true".to_owned());
        args.push("display_ime_policy=local".to_owned());
        if opts.start_app.is_some() {
            // A remote app fills its display: no status or navigation bar.
            args.push("vd_system_decorations=false".to_owned());
        }
    }

    // A virtual display follows the device's power state: while the phone
    // dozes, Android keeps it off and nothing is drawn ("Waiting for
    // picture" forever). Wake the device first; the physical screen is
    // switched off again once the stream runs (below).
    let woke = virtual_size.is_some()
        && opts.stay_awake.unwrap_or(true)
        && wake_if_asleep(adb, serial).await;

    let cmd = args.join(" ");
    info!(%serial, scid = %scid_hex, start_app = ?opts.start_app, "starting scrcpy-server");
    let mut server_shell = adb
        .open_device_service(serial, &format!("shell:{cmd}"))
        .await
        .context("launching scrcpy-server via app_process")?;

    match handshake(adb, serial, &socket_name, opts).await {
        Ok((meta, video, mut control, is_v5)) => {
            if woke {
                // Keep the phone's own screen dark: only the app's display
                // needs to be on. Harmless if the server ignores it.
                if let Err(e) =
                    send_control(&mut control, &ControlEvent::SetDisplayPower { on: false }).await
                {
                    debug!(%serial, "could not switch the screen off: {e:#}");
                }
            }
            let (server_log, encoder) = spawn_server_log(server_shell);
            Ok(ScrcpySession {
                meta,
                video,
                control,
                is_v5,
                server_log,
                encoder,
            })
        }
        Err(err) => {
            // The server's own output says why it quit (encoder busy, ...).
            let mut out = vec![0u8; 4096];
            let mut len = 0;
            while len < out.len() {
                match tokio::time::timeout(
                    Duration::from_millis(500),
                    server_shell.read(&mut out[len..]),
                )
                .await
                {
                    Ok(Ok(n)) if n > 0 => len += n,
                    _ => break,
                }
            }
            let text = String::from_utf8_lossy(&out[..len]);
            let tail: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            let tail = tail[tail.len().saturating_sub(6)..].join(" | ");
            if tail.is_empty() {
                Err(err)
            } else {
                Err(err.context(format!("scrcpy-server: {tail}")))
            }
        }
    }
}

/// Connects to a launched scrcpy-server and reads its stream header.
async fn handshake(
    adb: &AdbClient,
    serial: &str,
    socket_name: &str,
    opts: &ScrcpyOptions,
) -> Result<(VideoMeta, TcpStream, TcpStream, bool)> {
    // Retry connecting to the abstract socket until scrcpy-server binds it.
    let mut video = None;
    for attempt in 0..40 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        match adb.open_device_service(serial, socket_name).await {
            Ok(mut stream) => {
                // scrcpy sends a 1-byte dummy byte on the first accepted connection
                let mut dummy = [0u8; 1];
                if stream.read_exact(&mut dummy).await.is_ok() {
                    video = Some(stream);
                    break;
                }
            }
            Err(err) if attempt < 39 => {
                debug!(attempt, "waiting for scrcpy socket: {err}");
            }
            Err(err) => return Err(anyhow!("failed to connect to scrcpy video socket: {err}")),
        }
    }
    let mut video = video.ok_or_else(|| anyhow!("timed out waiting for scrcpy video socket"))?;

    let mut control = adb
        .open_device_service(serial, socket_name)
        .await
        .context("connecting to scrcpy control socket")?;

    if let Some(app) = &opts.start_app {
        info!(%serial, package = %app, "sending TYPE_START_APP over scrcpy control socket");
        send_control(
            &mut control,
            &ControlEvent::StartApp {
                package: app.clone(),
            },
        )
        .await
        .context("sending start_app control message")?;
    }

    // Read 64-byte device name + 4-byte codec id
    let mut name_buf = [0u8; 64];
    video.read_exact(&mut name_buf).await?;
    let device_name =
        String::from_utf8_lossy(name_buf.split(|&b| b == 0).next().unwrap_or(&name_buf))
            .into_owned();

    let mut codec_buf = [0u8; 4];
    video.read_exact(&mut codec_buf).await?;
    let codec_id = u32::from_be_bytes(codec_buf);
    let codec = match codec_id {
        0x6832_3634 => "h264".to_owned(),
        0x6832_3635 => "h265".to_owned(),
        0x0061_7631 => "av1".to_owned(),
        other => format!("0x{other:08x}"),
    };

    // scrcpy 4+/5.x follows codec_id with a 12-byte Session packet (bit 63 set:
    // [flags: 4B][width: 4B][height: 4B]). Older scrcpy 2.x/3.x sent 8 bytes
    // [width: 4B][height: 4B] directly.
    let mut first4 = [0u8; 4];
    video.read_exact(&mut first4).await?;
    let (width, height, is_v5) = if (first4[0] & 0x80) != 0 {
        let mut dims = [0u8; 8];
        video.read_exact(&mut dims).await?;
        let w = u32::from_be_bytes(dims[0..4].try_into().unwrap());
        let h = u32::from_be_bytes(dims[4..8].try_into().unwrap());
        (w, h, true)
    } else {
        let mut h_buf = [0u8; 4];
        video.read_exact(&mut h_buf).await?;
        let w = u32::from_be_bytes(first4);
        let h = u32::from_be_bytes(h_buf);
        (w, h, false)
    };

    Ok((
        VideoMeta {
            device_name,
            codec,
            width,
            height,
        },
        video,
        control,
        is_v5,
    ))
}

/// Read one scrcpy video packet. In scrcpy 5.x, normalizes media header flags
/// so the WebSocket wire format is always:
/// - bit 63 = CONFIG_PACKET
/// - bit 62 = KEY_FRAME
/// - bits 0..61 = PTS
pub async fn read_video_packet(video: &mut TcpStream, is_v5: bool) -> Result<VideoPacket> {
    let mut hdr = [0u8; 12];
    video.read_exact(&mut hdr).await?;

    if is_v5 && (hdr[0] & 0x80) != 0 {
        let width = u32::from_be_bytes(hdr[4..8].try_into().unwrap());
        let height = u32::from_be_bytes(hdr[8..12].try_into().unwrap());
        return Ok(VideoPacket::Resize { width, height });
    }

    let size = u32::from_be_bytes(hdr[8..12].try_into().unwrap()) as usize;
    if size > 16 * 1024 * 1024 {
        return Err(anyhow!("scrcpy video packet too large: {size}"));
    }

    // Normalize scrcpy 5.x flags (bit 62=config, bit 61=keyframe) -> bit 63=config, bit 62=keyframe
    if is_v5 {
        let raw_pts_flags = u64::from_be_bytes(hdr[0..8].try_into().unwrap());
        let is_config = (raw_pts_flags & (1u64 << 62)) != 0;
        let is_key = (raw_pts_flags & (1u64 << 61)) != 0;
        let pts = raw_pts_flags & ((1u64 << 61) - 1);
        let mut norm = pts;
        if is_config {
            norm |= 1u64 << 63;
        }
        if is_key {
            norm |= 1u64 << 62;
        }
        hdr[0..8].copy_from_slice(&norm.to_be_bytes());
    }

    let mut frame = vec![0u8; 12 + size];
    frame[..12].copy_from_slice(&hdr);
    video.read_exact(&mut frame[12..]).await?;
    Ok(VideoPacket::Media(frame))
}

pub async fn send_control<W: AsyncWriteExt + Unpin>(
    control: &mut W,
    event: &ControlEvent,
) -> Result<()> {
    let data = event.encode();
    control.write_all(&data).await?;
    control.flush().await?;
    Ok(())
}

/// Wakes `serial` when it is asleep or dozing; true if it had to.
async fn wake_if_asleep(adb: &AdbClient, serial: &str) -> bool {
    let asleep = match adb
        .shell(serial, "dumpsys power | grep -m1 'mWakefulness='")
        .await
    {
        Ok(out) => !out.contains("Awake"),
        Err(_) => return false,
    };
    if asleep {
        info!(%serial, "device asleep: waking it for a virtual display");
        if let Err(e) = adb.shell(serial, "input keyevent KEYCODE_WAKEUP").await {
            warn!(%serial, "could not wake the device: {e:#}");
            return false;
        }
    }
    asleep
}

/// A message scrcpy-server sends back on the control socket.
#[derive(Debug, PartialEq)]
pub enum DeviceMessage {
    /// The device clipboard changed (or answered a GET_CLIPBOARD).
    Clipboard(String),
    /// Anything else (clipboard acks, UHID output): skipped.
    Other,
}

/// Reads one device message from the control socket.
pub async fn read_device_message<R: AsyncReadExt + Unpin>(r: &mut R) -> Result<DeviceMessage> {
    match r.read_u8().await? {
        0 => {
            // DEVICE_MSG_TYPE_CLIPBOARD: u32 length + UTF-8 text.
            let len = r.read_u32().await? as usize;
            if len > 16 * 1024 * 1024 {
                return Err(anyhow!("clipboard message too large ({len} bytes)"));
            }
            let mut buf = vec![0u8; len];
            r.read_exact(&mut buf).await?;
            Ok(DeviceMessage::Clipboard(
                String::from_utf8_lossy(&buf).into_owned(),
            ))
        }
        1 => {
            // DEVICE_MSG_TYPE_ACK_CLIPBOARD: u64 sequence.
            r.read_u64().await?;
            Ok(DeviceMessage::Other)
        }
        2 => {
            // DEVICE_MSG_TYPE_UHID_OUTPUT: u16 id, u16 size, data.
            r.read_u16().await?;
            let size = r.read_u16().await? as usize;
            let mut buf = vec![0u8; size];
            r.read_exact(&mut buf).await?;
            Ok(DeviceMessage::Other)
        }
        other => Err(anyhow!("unknown device message type {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_encoder_line() {
        assert_eq!(
            parse_encoder_line("[server] DEBUG: Using video encoder: 'c2.qti.avc.encoder'"),
            Some("c2.qti.avc.encoder".to_owned())
        );
        assert_eq!(
            parse_encoder_line("DEBUG: Using video encoder: 'OMX.qcom.video.encoder.avc'\r"),
            Some("OMX.qcom.video.encoder.avc".to_owned())
        );
        assert_eq!(parse_encoder_line("INFO: Device: [Google] Pixel"), None);
        assert_eq!(parse_encoder_line("Using video encoder: ''"), None);
    }

    #[test]
    fn encodes_touch_control_event() {
        let ev = ControlEvent::Touch {
            action: 0,
            pointer_id: 1,
            x: 100,
            y: 200,
            width: 1080,
            height: 2340,
            pressure: Some(1.0),
        };
        let bytes = ev.encode();
        assert_eq!(bytes[0], 2);
        assert_eq!(bytes.len(), 32);
    }

    #[tokio::test]
    async fn reads_device_clipboard_messages() {
        let mut data: Vec<u8> = vec![1, 0, 0, 0, 0, 0, 0, 0, 7]; // ack, skipped
        data.push(0);
        data.extend_from_slice(&5u32.to_be_bytes());
        data.extend_from_slice("héllo".as_bytes()[..5].as_ref());
        let mut r = &data[..];
        assert_eq!(
            read_device_message(&mut r).await.unwrap(),
            DeviceMessage::Other
        );
        // 5 bytes of "héllo" = "hél" + "l" (é is two bytes).
        assert_eq!(
            read_device_message(&mut r).await.unwrap(),
            DeviceMessage::Clipboard("héll".into())
        );
    }

    #[test]
    fn encodes_get_clipboard() {
        assert_eq!(
            ControlEvent::GetClipboard { copy_key: 1 }.encode(),
            vec![8, 1]
        );
    }
}
