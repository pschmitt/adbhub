//! Cheap per-device facts for the dashboard: battery and screen state, and a
//! downscaled screenshot. Everything here is read-only; a screenshot is only
//! taken while the screen is on, so the dashboard never wakes a device.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::AppState;
use crate::adb::AdbDevice;
use crate::scrcpy;
use crate::screenshot::{self, Method, Mode, ScrcpyServer};

const SHELL_TIMEOUT: Duration = Duration::from_secs(6);
/// A whole capture, including a scrcpy fallback.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(40);
/// Longest side of the thumbnail.
const MAX_SIDE: u32 = 480;
/// A capture this young is served again instead of asking the device.
const CACHE_TTL: Duration = Duration::from_secs(4);

const GLANCE_SCRIPT: &str = "dumpsys battery 2>/dev/null; echo '@@power'; \
dumpsys power 2>/dev/null | grep -E 'mWakefulness=|Display Power: state='";

#[derive(Debug, Default, Serialize, PartialEq)]
pub struct Glance {
    #[serde(skip_serializing_if = "Option::is_none")]
    battery_level: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    charging: Option<bool>,
    /// Battery temperature in degrees Celsius.
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    screen_on: Option<bool>,
}

fn flag(line: &str, key: &str) -> Option<bool> {
    line.strip_prefix(key)
        .map(|v| v.trim().eq_ignore_ascii_case("true"))
}

/// Parse the output of [`GLANCE_SCRIPT`].
pub fn parse_glance(out: &str) -> Glance {
    let (battery, power) = out.split_once("@@power").unwrap_or((out, ""));
    let mut g = Glance::default();
    let mut powered = None::<bool>;
    for line in battery.lines().map(str::trim) {
        for key in [
            "AC powered:",
            "USB powered:",
            "Wireless powered:",
            "Dock powered:",
        ] {
            if let Some(on) = flag(line, key) {
                powered = Some(powered.unwrap_or(false) || on);
            }
        }
        if let Some(v) = line.strip_prefix("level:") {
            g.battery_level = v.trim().parse::<u8>().ok().filter(|l| *l <= 100);
        } else if let Some(v) = line.strip_prefix("temperature:") {
            g.temperature = v.trim().parse::<i32>().ok().map(|t| t as f32 / 10.0);
        }
    }
    g.charging = powered;
    if power.contains("mWakefulness=Awake") || power.contains("state=ON") {
        g.screen_on = Some(true);
    } else if power.contains("mWakefulness=") || power.contains("state=") {
        g.screen_on = Some(false);
    }
    g
}

async fn shell_glance(state: &AppState, dev: &AdbDevice) -> Option<Glance> {
    let out = tokio::time::timeout(
        SHELL_TIMEOUT,
        state
            .registry
            .adb_for(dev)
            .shell(&dev.serial, GLANCE_SCRIPT),
    )
    .await
    .ok()?
    .ok()?;
    Some(parse_glance(&out))
}

fn not_found(err: impl ToString) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": err.to_string() })),
    )
        .into_response()
}

/// `GET /api/devices/{id}/glance`: battery and screen state in one short
/// shell round-trip.
pub async fn device_glance(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let dev = match state.registry.resolve(&id).await {
        Ok(d) => d,
        Err(err) => return not_found(err),
    };
    match shell_glance(&state, &dev).await {
        Some(g) => Json(g).into_response(),
        None => (
            StatusCode::GATEWAY_TIMEOUT,
            Json(json!({ "error": "the device did not answer" })),
        )
            .into_response(),
    }
}

/// Scale a PNG down so its longer side is at most `max_side` pixels.
pub fn downscale_png(png: &[u8], max_side: u32) -> Result<Vec<u8>, image::ImageError> {
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png)?;
    let img = if img.width().max(img.height()) > max_side {
        img.thumbnail(max_side, max_side)
    } else {
        img
    };
    let mut out = Vec::new();
    let encoder = PngEncoder::new_with_quality(
        Cursor::new(&mut out),
        CompressionType::Fast,
        FilterType::Sub,
    );
    image::DynamicImage::ImageRgb8(img.to_rgb8()).write_with_encoder(encoder)?;
    Ok(out)
}

/// The newest capture of a device: served again for a few seconds, for the
/// same mode.
struct Cached {
    at: Instant,
    mode: Mode,
    png: Arc<Vec<u8>>,
    method: Method,
    reason: String,
}

type Slot = Arc<tokio::sync::Mutex<Option<Cached>>>;

/// One slot per device and size: its lock allows a single capture in flight,
/// and it holds the newest thumbnail for a few seconds.
fn slot(key: &str) -> Slot {
    static SLOTS: OnceLock<Mutex<HashMap<String, Slot>>> = OnceLock::new();
    SLOTS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .entry(key.to_owned())
        .or_default()
        .clone()
}

/// A header value: printable ASCII only, and short.
fn header_text(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                ' '
            }
        })
        .take(240)
        .collect()
}

fn png_response(png: &Arc<Vec<u8>>, method: Method, reason: &str, cache: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/png".to_owned()),
            (header::CACHE_CONTROL, cache.to_owned()),
            (
                header::HeaderName::from_static("x-screenshot-method"),
                method.as_str().to_owned(),
            ),
            (
                header::HeaderName::from_static("x-screenshot-reason"),
                header_text(reason),
            ),
        ],
        png.as_ref().clone(),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
pub struct ShotQuery {
    /// `auto` (default), `screencap` or `scrcpy`.
    mode: Option<String>,
    /// `1`: the full-size picture instead of a thumbnail.
    full: Option<String>,
}

/// `GET /api/devices/{id}/screenshot?mode=auto|screencap|scrcpy&full=1`: a
/// thumbnail of the screen, or with `full` the full-size PNG. The response
/// names the method used in `X-Screenshot-Method` and why in
/// `X-Screenshot-Reason`. A thumbnail answers 409 while the screen is off
/// instead of capturing a black frame.
pub async fn device_screenshot(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<ShotQuery>,
) -> Response {
    let mode = match query.mode.as_deref().map(str::parse::<Mode>) {
        None => Mode::Auto,
        Some(Ok(mode)) => mode,
        Some(Err(err)) => return fail(StatusCode::BAD_REQUEST, err),
    };
    let full = matches!(query.full.as_deref(), Some("1" | "true"));
    let dev = match state.registry.resolve(&id).await {
        Ok(d) => d,
        Err(err) => return not_found(err),
    };
    let slot = slot(&format!("{id}|{full}"));
    let mut cached = slot.lock().await;
    if let Some(c) = cached.as_ref()
        && c.mode == mode
        && c.at.elapsed() < CACHE_TTL
    {
        return png_response(&c.png, c.method, &c.reason, "private, max-age=3");
    }
    // A TV that is not known to be on is never captured, thumbnail or full: the
    // capture (scrcpy in particular) could turn it on.
    let tv = super::view_of(&state, &id)
        .await
        .is_some_and(|d| d.form_factor == "tv");
    if !full || tv {
        let awake = shell_glance(&state, &dev).await.and_then(|g| g.screen_on);
        if awake == Some(false) || (tv && awake.is_none()) {
            return (
                StatusCode::CONFLICT,
                Json(json!({ "error": "screen is off", "screen_on": false })),
            )
                .into_response();
        }
    }
    let server = scrcpy::find_scrcpy_server_jar(state.config.scrcpy_server_jar.as_deref())
        .ok()
        .map(|jar| ScrcpyServer {
            jar,
            version: state.config.scrcpy_server_version.clone(),
        });
    let adb = state.registry.adb_for(&dev);
    let shot = match tokio::time::timeout(
        CAPTURE_TIMEOUT,
        screenshot::capture(adb, &dev.serial, mode, server.as_ref()),
    )
    .await
    {
        Ok(Ok(shot)) => shot,
        Ok(Err(err)) => return fail(StatusCode::BAD_GATEWAY, format!("{err:#}")),
        Err(_) => {
            return fail(
                StatusCode::GATEWAY_TIMEOUT,
                "the screenshot timed out".into(),
            );
        }
    };
    if full {
        return png_response(&Arc::new(shot.png), shot.method, &shot.reason, "no-store");
    }
    let raw = shot.png;
    let scaled = tokio::task::spawn_blocking(move || downscale_png(&raw, MAX_SIDE)).await;
    match scaled {
        Ok(Ok(png)) => {
            let png = Arc::new(png);
            let response = png_response(&png, shot.method, &shot.reason, "private, max-age=3");
            *cached = Some(Cached {
                at: Instant::now(),
                mode,
                png,
                method: shot.method,
                reason: shot.reason,
            });
            response
        }
        Ok(Err(err)) => fail(StatusCode::BAD_GATEWAY, format!("bad screenshot: {err}")),
        Err(err) => fail(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

fn fail(status: StatusCode, msg: String) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BATTERY: &str = "Current Battery Service state:
  AC powered: false
  USB powered: true
  Wireless powered: false
  Max charging current: 500000
  status: 2
  health: 2
  present: true
  level: 87
  scale: 100
  temperature: 281
@@power
  mWakefulness=Awake
  Display Power: state=ON
";

    #[test]
    fn parses_battery_and_screen() {
        let g = parse_glance(BATTERY);
        assert_eq!(g.battery_level, Some(87));
        assert_eq!(g.charging, Some(true));
        assert_eq!(g.temperature, Some(28.1));
        assert_eq!(g.screen_on, Some(true));
    }

    #[test]
    fn detects_screen_off_and_unplugged() {
        let out = BATTERY
            .replace("USB powered: true", "USB powered: false")
            .replace("mWakefulness=Awake", "mWakefulness=Asleep")
            .replace("state=ON", "state=OFF");
        let g = parse_glance(&out);
        assert_eq!(g.charging, Some(false));
        assert_eq!(g.screen_on, Some(false));
    }

    #[test]
    fn missing_sections_stay_unknown() {
        assert_eq!(parse_glance(""), Glance::default());
        let g = parse_glance("level: 250\n@@power\n");
        assert_eq!(g.battery_level, None);
        assert_eq!(g.screen_on, None);
    }

    #[test]
    fn downscales_to_max_side() {
        let img = image::RgbaImage::from_pixel(1000, 500, image::Rgba([10, 20, 30, 255]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let out = downscale_png(&png, 480).unwrap();
        let small = image::load_from_memory(&out).unwrap();
        assert_eq!((small.width(), small.height()), (480, 240));
        // Already small enough: size is kept.
        let same = image::load_from_memory(&downscale_png(&out, 480).unwrap()).unwrap();
        assert_eq!((same.width(), same.height()), (480, 240));
    }

    #[test]
    fn rejects_garbage() {
        assert!(downscale_png(b"not a png", 480).is_err());
    }
}
