//! Cheap per-device facts for the dashboard: battery and screen state, and a
//! downscaled screenshot. Everything here is read-only; a screenshot is only
//! taken while the screen is on, so the dashboard never wakes a device.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use serde::Serialize;
use serde_json::json;
use tokio::io::AsyncReadExt;

use super::AppState;
use crate::adb::AdbDevice;

const SHELL_TIMEOUT: Duration = Duration::from_secs(6);
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest side of the thumbnail.
const MAX_SIDE: u32 = 480;
/// A capture this young is served again instead of asking the device.
const CACHE_TTL: Duration = Duration::from_secs(4);
/// Upper bound for a raw screencap (a 4K PNG is far below this).
const MAX_CAPTURE_BYTES: usize = 48 * 1024 * 1024;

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

type Slot = Arc<tokio::sync::Mutex<Option<(Instant, Arc<Vec<u8>>)>>>;

/// One slot per device: its lock allows a single capture in flight, and it
/// holds the newest thumbnail for a few seconds.
fn slot(id: &str) -> Slot {
    static SLOTS: OnceLock<Mutex<HashMap<String, Slot>>> = OnceLock::new();
    SLOTS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .entry(id.to_owned())
        .or_default()
        .clone()
}

fn png_response(png: Arc<Vec<u8>>) -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "private, max-age=3"),
        ],
        png.as_ref().clone(),
    )
        .into_response()
}

/// `GET /api/devices/{id}/screenshot`: a thumbnail of the screen. Answers
/// 409 while the screen is off instead of capturing a black frame.
pub async fn device_screenshot(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let dev = match state.registry.resolve(&id).await {
        Ok(d) => d,
        Err(err) => return not_found(err),
    };
    let slot = slot(&id);
    let mut cached = slot.lock().await;
    if let Some((at, png)) = cached.as_ref()
        && at.elapsed() < CACHE_TTL
    {
        return png_response(png.clone());
    }
    let awake = shell_glance(&state, &dev).await.and_then(|g| g.screen_on);
    if awake == Some(false) {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": "screen is off", "screen_on": false })),
        )
            .into_response();
    }
    let capture = async {
        let mut stream = state
            .registry
            .adb_for(&dev)
            .open_device_service(&dev.serial, "exec:screencap -p")
            .await
            .map_err(|e| e.to_string())?;
        let mut raw = Vec::new();
        (&mut stream)
            .take(MAX_CAPTURE_BYTES as u64)
            .read_to_end(&mut raw)
            .await
            .map_err(|e| e.to_string())?;
        Ok::<_, String>(raw)
    };
    let raw = match tokio::time::timeout(CAPTURE_TIMEOUT, capture).await {
        Ok(Ok(raw)) => raw,
        Ok(Err(err)) => return fail(StatusCode::BAD_GATEWAY, err),
        Err(_) => return fail(StatusCode::GATEWAY_TIMEOUT, "screencap timed out".into()),
    };
    let scaled = tokio::task::spawn_blocking(move || downscale_png(&raw, MAX_SIDE)).await;
    match scaled {
        Ok(Ok(png)) => {
            let png = Arc::new(png);
            *cached = Some((Instant::now(), png.clone()));
            png_response(png)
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
