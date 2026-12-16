//! Smart screenshots. `screencap` is fast but returns a black frame for a
//! window with FLAG_SECURE (banking apps, password managers). scrcpy's
//! display mirroring is not subject to that, so the capture falls back to
//! one frame of a short scrcpy session: the first H.264 keyframe, decoded in
//! process (no ffmpeg).
//!
//! `Auto` mirrors the `adb::screenshot` helper this comes from: grab via scrcpy
//! when a secure window is on screen, else `screencap`, and retry via scrcpy
//! when that comes back black.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use image::codecs::png::PngEncoder;
use image::{ImageEncoder, ImageFormat};
use openh264::decoder::Decoder;
use openh264::formats::YUVSource;
use tokio::io::AsyncReadExt;

use crate::adb::AdbClient;
use crate::apps::secure::secure_window_visible;
use crate::scrcpy::{self, ScrcpyOptions, VideoPacket};

/// How the screenshot is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum Mode {
    /// `screencap`, via scrcpy when a secure window is on screen or the
    /// capture is black.
    #[default]
    Auto,
    Screencap,
    Scrcpy,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Auto => "auto",
            Mode::Screencap => "screencap",
            Mode::Scrcpy => "scrcpy",
        }
    }
}

impl std::str::FromStr for Mode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "auto" => Ok(Mode::Auto),
            "screencap" => Ok(Mode::Screencap),
            "scrcpy" => Ok(Mode::Scrcpy),
            other => Err(format!(
                "unknown screenshot mode '{other}' (auto, screencap or scrcpy)"
            )),
        }
    }
}

/// What actually produced the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Screencap,
    Scrcpy,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Screencap => "screencap",
            Method::Scrcpy => "scrcpy",
        }
    }
}

/// A finished screenshot.
#[derive(Debug, Clone)]
pub struct Shot {
    pub png: Vec<u8>,
    pub method: Method,
    /// Why this method (shown to the user).
    pub reason: String,
}

impl Shot {
    /// "via scrcpy (secure window on screen)".
    pub fn describe(&self) -> String {
        format!("via {} ({})", self.method.as_str(), self.reason)
    }
}

/// The scrcpy-server to run on the device: its jar and the version string the
/// jar was built as (the server refuses any other).
#[derive(Debug, Clone)]
pub struct ScrcpyServer {
    pub jar: PathBuf,
    pub version: String,
}

const MAX_CAPTURE_BYTES: usize = 48 * 1024 * 1024;
const SCREENCAP_TIMEOUT: Duration = Duration::from_secs(12);
const DUMPSYS_TIMEOUT: Duration = Duration::from_secs(6);
/// Pushing the jar and starting the server up to the stream header.
const SCRCPY_START_TIMEOUT: Duration = Duration::from_secs(8);
/// From the stream header to the first decodable keyframe.
const SCRCPY_FRAME_TIMEOUT: Duration = Duration::from_secs(5);
/// Packets read before giving up on finding a keyframe.
const MAX_PACKETS: usize = 120;
/// The jar of a screenshot session: apart from the one a stream runs from.
const REMOTE_SHOT_JAR: &str = "/data/local/tmp/adbhub-scrcpy-shot.jar";
/// A frame whose brightest sampled pixel is at most this dark counts as black.
const BLACK_LUMA: u8 = 16;

/// The method to try first, and why. `secure` is only looked at in `Auto`.
pub fn first_method(mode: Mode, secure_visible: bool) -> (Method, &'static str) {
    match mode {
        Mode::Screencap => (Method::Screencap, "requested"),
        Mode::Scrcpy => (Method::Scrcpy, "requested"),
        Mode::Auto if secure_visible => (Method::Scrcpy, "secure window on screen"),
        Mode::Auto => (Method::Screencap, "no secure window on screen"),
    }
}

/// Brightest sampled luma (0-255) of tightly packed RGB pixels.
pub fn max_luma(rgb: &[u8]) -> u8 {
    let pixels = rgb.len() / 3;
    // About 40k samples are plenty to tell a black frame from a picture.
    let step = (pixels / 40_000).max(1);
    rgb.as_chunks::<3>()
        .0
        .iter()
        .step_by(step)
        .map(|p| {
            ((299 * u32::from(p[0]) + 587 * u32::from(p[1]) + 114 * u32::from(p[2])) / 1000) as u8
        })
        .max()
        .unwrap_or(0)
}

pub fn is_black(rgb: &[u8]) -> bool {
    max_luma(rgb) <= BLACK_LUMA
}

/// Encode tightly packed RGB pixels as PNG.
pub fn encode_png(width: u32, height: u32, rgb: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    PngEncoder::new(Cursor::new(&mut out))
        .write_image(rgb, width, height, image::ExtendedColorType::Rgb8)
        .context("encoding the PNG")?;
    Ok(out)
}

/// Whether the PNG is a black frame (an undecodable one counts as not black:
/// it is returned as it is).
fn png_is_black(png: &[u8]) -> bool {
    image::load_from_memory_with_format(png, ImageFormat::Png)
        .map(|img| is_black(img.to_rgb8().as_raw()))
        .unwrap_or(false)
}

/// Decode the first picture out of scrcpy's H.264 packets (the config packet
/// with SPS/PPS first, then frames) as `(width, height, rgb)`.
pub fn decode_h264(packets: &[Vec<u8>]) -> Result<(u32, u32, Vec<u8>)> {
    let mut decoder = Decoder::new().context("starting the H.264 decoder")?;
    for packet in packets {
        // The config packet only primes the decoder; a bad packet is skipped.
        let Ok(Some(yuv)) = decoder.decode(packet) else {
            continue;
        };
        let (w, h) = yuv.dimensions();
        let mut rgb = vec![0u8; w * h * 3];
        yuv.write_rgb8(&mut rgb);
        return Ok((w as u32, h as u32, rgb));
    }
    if let Ok(frames) = decoder.flush_remaining()
        && let Some(yuv) = frames.first()
    {
        let (w, h) = yuv.dimensions();
        let mut rgb = vec![0u8; w * h * 3];
        yuv.write_rgb8(&mut rgb);
        return Ok((w as u32, h as u32, rgb));
    }
    bail!("the video stream held no decodable frame")
}

/// One frame of the device screen through scrcpy-server, as PNG.
pub async fn grab_scrcpy(adb: &AdbClient, serial: &str, server: &ScrcpyServer) -> Result<Vec<u8>> {
    let opts = ScrcpyOptions {
        max_size: None,
        bitrate: Some(16_000_000),
        fps: Some(5),
        stay_awake: Some(false),
        orientation: None,
        start_app: None,
        width: None,
        height: None,
        dpi: None,
        audio: None,
        vd_touch_feedback: None,
    };
    let mut session = tokio::time::timeout(
        SCRCPY_START_TIMEOUT,
        scrcpy::start_session_at(
            adb,
            serial,
            &server.jar,
            REMOTE_SHOT_JAR,
            &server.version,
            &opts,
        ),
    )
    .await
    .context("scrcpy-server did not start in time")??;
    let is_v5 = session.is_v5;
    let packets = tokio::time::timeout(SCRCPY_FRAME_TIMEOUT, async {
        let mut packets: Vec<Vec<u8>> = Vec::new();
        for _ in 0..MAX_PACKETS {
            let VideoPacket::Media(frame) =
                scrcpy::read_video_packet(&mut session.video, is_v5).await?
            else {
                continue;
            };
            // 8 bytes of flags and pts, 4 of size, then the NAL units.
            let flags = u64::from_be_bytes(frame[0..8].try_into().expect("12-byte header"));
            let is_config = flags & (1 << 63) != 0;
            let is_key = flags & (1 << 62) != 0;
            packets.push(frame[12..].to_vec());
            if is_key && !is_config {
                return Ok(packets);
            }
        }
        Err(anyhow!("no keyframe in the first {MAX_PACKETS} packets"))
    })
    .await
    .context("scrcpy sent no picture in time")??;
    // Dropping the session stops the server on the device.
    drop(session);
    tokio::task::spawn_blocking(move || {
        let (w, h, rgb) = decode_h264(&packets)?;
        encode_png(w, h, &rgb)
    })
    .await
    .context("decoder task failed")?
}

/// `screencap -p` as PNG bytes.
pub async fn grab_screencap(adb: &AdbClient, serial: &str) -> Result<Vec<u8>> {
    let capture = async {
        let mut stream = adb.open_device_service(serial, "exec:screencap -p").await?;
        let mut raw = Vec::new();
        (&mut stream)
            .take(MAX_CAPTURE_BYTES as u64)
            .read_to_end(&mut raw)
            .await?;
        Ok::<_, anyhow::Error>(raw)
    };
    let raw = tokio::time::timeout(SCREENCAP_TIMEOUT, capture)
        .await
        .context("screencap timed out")??;
    anyhow::ensure!(
        raw.starts_with(b"\x89PNG"),
        "screencap did not return a PNG ({} bytes)",
        raw.len()
    );
    Ok(raw)
}

async fn secure_on_screen(adb: &AdbClient, serial: &str) -> bool {
    match tokio::time::timeout(DUMPSYS_TIMEOUT, adb.shell(serial, "dumpsys window windows")).await {
        Ok(Ok(dump)) => secure_window_visible(&dump),
        _ => false,
    }
}

/// Take a screenshot of `serial` on `adb`'s server. Without `server`, scrcpy
/// is unavailable: `Scrcpy` fails and `Auto` stays with `screencap`.
pub async fn capture(
    adb: &AdbClient,
    serial: &str,
    mode: Mode,
    server: Option<&ScrcpyServer>,
) -> Result<Shot> {
    let secure = mode == Mode::Auto && secure_on_screen(adb, serial).await;
    let (first, reason) = first_method(mode, secure);
    let via_scrcpy = |why: String| async move {
        let server = server.ok_or_else(|| anyhow!("scrcpy-server is not available"))?;
        let png = grab_scrcpy(adb, serial, server).await?;
        Ok::<_, anyhow::Error>(Shot {
            png,
            method: Method::Scrcpy,
            reason: why,
        })
    };

    if first == Method::Scrcpy {
        return match via_scrcpy(reason.to_owned()).await {
            Ok(shot) => Ok(shot),
            Err(err) if mode == Mode::Auto => {
                // Better a (probably black) screencap than nothing.
                let png = grab_screencap(adb, serial).await?;
                Ok(Shot {
                    png,
                    method: Method::Screencap,
                    reason: format!("{reason}, but scrcpy failed: {err:#}; may be black"),
                })
            }
            Err(err) => Err(err),
        };
    }

    let png = grab_screencap(adb, serial).await?;
    if mode != Mode::Auto {
        return Ok(Shot {
            png,
            method: Method::Screencap,
            reason: reason.to_owned(),
        });
    }
    let probe = png.clone();
    let black = tokio::task::spawn_blocking(move || png_is_black(&probe))
        .await
        .unwrap_or(false);
    if !black {
        return Ok(Shot {
            png,
            method: Method::Screencap,
            reason: reason.to_owned(),
        });
    }
    match via_scrcpy("screencap returned a black frame".to_owned()).await {
        Ok(shot) => Ok(shot),
        Err(err) => Ok(Shot {
            png,
            method: Method::Screencap,
            reason: format!("black frame, and scrcpy failed: {err:#}"),
        }),
    }
}

// ---- finding scrcpy-server on a client host -------------------------------------------

/// The first `name` executable on `PATH`.
fn which(name: &str) -> Option<PathBuf> {
    if name.contains('/') {
        return Some(PathBuf::from(name));
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

/// The version in `scrcpy --version` output (`scrcpy 3.1 <https://...>`).
pub fn parse_scrcpy_version(out: &str) -> Option<String> {
    let line = out.lines().next()?;
    let v = line.strip_prefix("scrcpy ")?.split_whitespace().next()?;
    v.chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit())
        .then(|| v.to_owned())
}

/// The scrcpy-server that belongs to the `scrcpy` binary (name or path) on
/// this host: its version from `--version`, its jar from `SCRCPY_SERVER_PATH`
/// or `<prefix>/share/scrcpy/scrcpy-server` of the binary.
pub async fn local_server(scrcpy_bin: &str) -> Result<ScrcpyServer> {
    let out = tokio::process::Command::new(scrcpy_bin)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .with_context(|| format!("running {scrcpy_bin} --version"))?;
    let version = parse_scrcpy_version(&String::from_utf8_lossy(&out.stdout))
        .context("cannot read the scrcpy version")?;
    let jar = std::env::var_os("SCRCPY_SERVER_PATH")
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .or_else(|| {
            let bin = std::fs::canonicalize(which(scrcpy_bin)?).ok()?;
            let jar = bin.parent()?.parent()?.join("share/scrcpy/scrcpy-server");
            jar.exists().then_some(jar)
        })
        .or_else(|| scrcpy::find_scrcpy_server_jar(None).ok())
        .context("scrcpy-server jar not found (set SCRCPY_SERVER_PATH)")?;
    Ok(ScrcpyServer { jar, version })
}

// ---- saving ----------------------------------------------------------------------------

/// The value of `key` in `~/.config/user-dirs.dirs` style text.
pub fn parse_user_dir(text: &str, key: &str, home: &Path) -> Option<PathBuf> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| l.strip_prefix(key).is_some_and(|r| r.starts_with('=')))?;
    let value = line.split_once('=')?.1.trim().trim_matches('"');
    let expanded = match value.strip_prefix("$HOME") {
        Some(rest) => format!("{}{rest}", home.display()),
        None => value.to_owned(),
    };
    (!expanded.is_empty()).then(|| PathBuf::from(expanded))
}

/// `$XDG_PICTURES_DIR/adbhub` (else the `user-dirs.dirs` value, else
/// `~/Pictures/adbhub`).
pub fn pictures_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let base = std::env::var_os("XDG_PICTURES_DIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| {
            let config = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".config"));
            let text = std::fs::read_to_string(config.join("user-dirs.dirs")).ok()?;
            parse_user_dir(&text, "XDG_PICTURES_DIR", &home)
        })
        .unwrap_or_else(|| home.join("Pictures"));
    base.join("adbhub")
}

/// `device` as a file name part: anything but letters, digits and `-_.` becomes `_`.
pub fn safe_name(device: &str) -> String {
    device
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// `<device>-<YYYYmmdd-HHMMSS>.png` (local time), without path separators.
pub fn file_name(device: &str) -> String {
    format!(
        "{}-{}.png",
        safe_name(device),
        chrono::Local::now().format("%Y%m%d-%H%M%S")
    )
}

/// Write `png` into [`pictures_dir`] and return the path.
pub async fn save_to_pictures(device: &str, png: &[u8]) -> Result<PathBuf> {
    let dir = pictures_dir();
    tokio::fs::create_dir_all(&dir)
        .await
        .with_context(|| format!("creating {}", dir.display()))?;
    let path = dir.join(file_name(device));
    tokio::fs::write(&path, png)
        .await
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

/// Write a stored last picture (`jpeg`, taken at `at`) into [`pictures_dir`].
pub async fn save_jpeg_to_pictures(device: &str, at: u64, jpeg: &[u8]) -> Result<PathBuf> {
    let dir = pictures_dir();
    tokio::fs::create_dir_all(&dir)
        .await
        .with_context(|| format!("creating {}", dir.display()))?;
    let path = dir.join(crate::lastshot::file_name(device, at));
    tokio::fs::write(&path, jpeg)
        .await
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openh264::encoder::Encoder;
    use openh264::formats::{RgbSliceU8, YUVBuffer};

    #[test]
    fn auto_picks_scrcpy_only_for_a_secure_window() {
        assert_eq!(
            first_method(Mode::Auto, true),
            (Method::Scrcpy, "secure window on screen")
        );
        assert_eq!(first_method(Mode::Auto, false).0, Method::Screencap);
        // Forced modes ignore what is on screen.
        assert_eq!(first_method(Mode::Scrcpy, false).0, Method::Scrcpy);
        assert_eq!(first_method(Mode::Screencap, true).0, Method::Screencap);
    }

    #[test]
    fn mode_parses_and_prints() {
        for m in [Mode::Auto, Mode::Screencap, Mode::Scrcpy] {
            assert_eq!(m.as_str().parse::<Mode>(), Ok(m));
        }
        assert!("nope".parse::<Mode>().is_err());
    }

    #[test]
    fn detects_black_frames() {
        assert!(is_black(&vec![0u8; 3 * 1000]));
        assert!(is_black(&[10, 12, 9].repeat(500)));
        assert!(!is_black(&[200, 200, 200].repeat(500)));
        // One bright pixel in the middle of black is enough.
        let mut px = vec![0u8; 3 * 100];
        px[150..153].copy_from_slice(&[255, 255, 255]);
        assert!(!is_black(&px));
        assert!(is_black(&[]));
    }

    #[test]
    fn png_black_check_reads_real_pngs() {
        let black = encode_png(4, 4, &[0u8; 48]).unwrap();
        assert!(png_is_black(&black));
        let grey = encode_png(4, 4, &[128u8; 48]).unwrap();
        assert!(!png_is_black(&grey));
        assert!(!png_is_black(b"not a png"));
    }

    #[test]
    fn encoded_png_decodes_back() {
        let rgb: Vec<u8> = (0..4 * 2).flat_map(|i| [i * 30, 0, 255 - i * 30]).collect();
        let png = encode_png(4, 2, &rgb).unwrap();
        let img = image::load_from_memory(&png).unwrap().to_rgb8();
        assert_eq!((img.width(), img.height()), (4, 2));
        assert_eq!(img.as_raw(), &rgb);
    }

    #[test]
    fn h264_roundtrip_gives_a_png() {
        // A solid red 64x64 frame through the encoder and back.
        let (w, h) = (64usize, 64usize);
        let rgb: Vec<u8> = (0..w * h).flat_map(|_| [220u8, 20, 20]).collect();
        let yuv = YUVBuffer::from_rgb8_source(RgbSliceU8::new(&rgb, (w, h)));
        let mut enc = Encoder::new().unwrap();
        let stream = enc.encode(&yuv).unwrap().to_vec();
        let (dw, dh, out) = decode_h264(&[stream]).unwrap();
        assert_eq!((dw, dh), (64, 64));
        assert!(
            out[0] > 150 && out[1] < 90 && out[2] < 90,
            "{:?}",
            &out[..3]
        );
        assert!(!is_black(&out));
        let png = encode_png(dw, dh, &out).unwrap();
        assert!(png.starts_with(b"\x89PNG"));
    }

    #[test]
    fn decoding_garbage_fails_cleanly() {
        assert!(decode_h264(&[vec![1, 2, 3, 4, 5]]).is_err());
        assert!(decode_h264(&[]).is_err());
    }

    #[test]
    fn reads_the_scrcpy_version() {
        assert_eq!(
            parse_scrcpy_version("scrcpy 3.1 <https://github.com/Genymobile/scrcpy>\n").as_deref(),
            Some("3.1")
        );
        assert_eq!(
            parse_scrcpy_version("scrcpy 5.0.1\n   dependencies:").as_deref(),
            Some("5.0.1")
        );
        assert_eq!(parse_scrcpy_version("garbage"), None);
    }

    #[test]
    fn reads_user_dirs() {
        let text =
            "# comment\nXDG_DESKTOP_DIR=\"$HOME/Desktop\"\nXDG_PICTURES_DIR=\"$HOME/Bilder\"\n";
        let home = Path::new("/home/u");
        assert_eq!(
            parse_user_dir(text, "XDG_PICTURES_DIR", home),
            Some(PathBuf::from("/home/u/Bilder"))
        );
        assert_eq!(parse_user_dir(text, "XDG_VIDEOS_DIR", home), None);
    }

    #[test]
    fn file_names_are_safe() {
        let n = file_name("my phone/../x");
        assert!(
            n.starts_with("my_phone_.._x-") && n.ends_with(".png"),
            "{n}"
        );
        assert!(!n.contains('/'));
    }
}
