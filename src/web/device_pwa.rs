//! A whole device as an installable app (PWA / WebAPK): `/dev/<device>/`.
//!
//! Its scope is `/dev/<device>/`, which neither contains the hub (`/hub/`)
//! nor the remote apps (`/app/...`), so the three install separately and a
//! device app opens straight into that device's screen, without the hub's
//! device list.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use image::{ImageFormat, Rgba, RgbaImage};
use serde_json::{Value, json};

use super::{AppState, SERVICE_WORKER_JS, load_index_html, page};
use crate::apps::{apply_hub_badge, render_fallback_icon};
use crate::pwa_icon::{self, Fit};

const ICON_SIZE: u32 = 192;
/// The photo stays inside the centred 80% circle a maskable icon keeps.
const PHOTO_BOX: u32 = 124;
const PHOTO_TIMEOUT: Duration = Duration::from_secs(6);
const PHOTO_MAX_BYTES: usize = 4 * 1024 * 1024;
const PHOTO_TTL: Duration = Duration::from_secs(3600);
/// Versioned: a new URL makes Chrome rebuild installed icons.
pub const ICON_VERSION: u32 = 2;
const BACKGROUND: [u8; 4] = [15, 23, 42, 255];

/// Percent-encode one URL path segment (device ids hold `:`, `.` and the like).
pub fn path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The scope (and manifest id) of a device's app.
pub fn scope(device: &str) -> String {
    format!("/dev/{}/", path_segment(device))
}

/// The web app manifest of a device's app.
pub fn manifest(device: &str, label: &str, icon_version: &str) -> Value {
    let scope = scope(device);
    json!({
        "id": scope,
        "name": label,
        "short_name": label,
        "description": format!("Screen, shell and apps of {label}"),
        "start_url": format!("{scope}screen"),
        "scope": scope,
        "display": "standalone",
        "background_color": "#0f172a",
        "theme_color": "#0f172a",
        "categories": ["utilities", "developer"],
        "icons": [
            {
                "src": format!("{scope}icon.png?v={icon_version}"),
                "sizes": "192x192",
                "type": "image/png",
                "purpose": "any maskable"
            }
        ]
    })
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The SPA's `index.html` with this device's manifest, icon, worker and title.
pub fn index_html(html: &str, device: &str, label: &str, icon_version: &str) -> String {
    let scope = scope(device);
    let manifest_tag = format!(
        r#"<link rel="manifest" href="{scope}manifest.webmanifest" crossorigin="use-credentials" />"#
    );
    let icon_tag = format!(r#"<link rel="icon" href="{scope}icon.png?v={icon_version}" />"#);
    let sw_meta = format!(r#"<meta name="adbhub-sw" content="{scope}sw.js" />"#);
    html.replace(
        r#"<link rel="manifest" href="/manifest.webmanifest" />"#,
        &format!("{manifest_tag}\n    {icon_tag}\n    {sw_meta}"),
    )
    .replace(
        "<title>adbhub</title>",
        &format!("<title>{}</title>", escape_html(label)),
    )
}

/// What a device is called and shows as its picture.
async fn identity(state: &AppState, device: &str) -> (String, Option<String>) {
    let snapshot = state.registry.snapshot().await;
    match snapshot.iter().find(|d| d.id == device) {
        Some(d) => (d.label.clone(), d.image_url.clone()),
        None => (device.to_owned(), None),
    }
}

pub async fn manifest_handler(
    State(state): State<Arc<AppState>>,
    Path(device): Path<String>,
) -> impl IntoResponse {
    let (label, _) = identity(&state, &device).await;
    let version = pwa_icon::load(&state.config.cache_dir, &device, None).version(ICON_VERSION);
    (
        [(header::CONTENT_TYPE, "application/manifest+json")],
        axum::Json(manifest(&device, &label, &version)),
    )
}

pub async fn sw_handler() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/javascript")],
        SERVICE_WORKER_JS,
    )
}

pub async fn index_handler(
    State(state): State<Arc<AppState>>,
    Path(device): Path<String>,
) -> Response {
    launch_page(&state, &device).await
}

/// Every view of the app (`/dev/<device>/shell`, ...).
pub async fn rest_handler(
    State(state): State<Arc<AppState>>,
    Path((device, _rest)): Path<(String, String)>,
) -> Response {
    launch_page(&state, &device).await
}

async fn launch_page(state: &AppState, device: &str) -> Response {
    let Some(html) = load_index_html(state).await else {
        return (StatusCode::NOT_FOUND, "web UI not built").into_response();
    };
    let (label, _) = identity(state, device).await;
    let version = pwa_icon::load(&state.config.cache_dir, device, None).version(ICON_VERSION);
    page(index_html(&html, device, &label, &version))
}

type PhotoCache = Mutex<HashMap<String, (Instant, Option<Vec<u8>>)>>;

fn photo_cache() -> &'static PhotoCache {
    static CACHE: OnceLock<PhotoCache> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// The bytes of a `data:...;base64,...` URL (how the NixOS module embeds
/// device photos), None for any other URL or a payload that does not decode.
fn decode_data_url(url: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let rest = url.strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    if !meta.ends_with(";base64") {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(payload.trim())
        .ok()?;
    (bytes.len() <= PHOTO_MAX_BYTES).then_some(bytes)
}

/// The device photo's bytes: decoded from a data URL, or fetched once an hour
/// (a failure is remembered too).
async fn fetch_photo(url: &str) -> Option<Vec<u8>> {
    if url.starts_with("data:") {
        return decode_data_url(url);
    }
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    if let Some((at, bytes)) = photo_cache().lock().ok()?.get(url)
        && at.elapsed() < PHOTO_TTL
    {
        return bytes.clone();
    }
    let fetched = async {
        let client = reqwest::Client::builder()
            .timeout(PHOTO_TIMEOUT)
            .build()
            .ok()?;
        let res = client.get(url).send().await.ok()?.error_for_status().ok()?;
        let bytes = res.bytes().await.ok()?;
        (bytes.len() <= PHOTO_MAX_BYTES).then(|| bytes.to_vec())
    }
    .await;
    if let Ok(mut cache) = photo_cache().lock() {
        cache.insert(url.to_owned(), (Instant::now(), fetched.clone()));
    }
    fetched
}

/// The app icon: the picture (the device photo, or a custom one) on the hub's
/// dark background, or a generated one seeded by the device id; with the hub
/// badge unless the settings turned it off.
pub fn render_icon(picture: Option<&[u8]>, seed: &str, badge: bool, fit: Fit) -> Vec<u8> {
    let mut img = picture
        .and_then(|bytes| image::load_from_memory(bytes).ok())
        .map(|picture| {
            let mut canvas = RgbaImage::from_pixel(ICON_SIZE, ICON_SIZE, Rgba(BACKGROUND));
            let fitted = match fit {
                Fit::Contain => {
                    picture.resize(PHOTO_BOX, PHOTO_BOX, image::imageops::FilterType::Lanczos3)
                }
                Fit::Cover => picture.resize_to_fill(
                    ICON_SIZE,
                    ICON_SIZE,
                    image::imageops::FilterType::Lanczos3,
                ),
            }
            .to_rgba8();
            let x = (ICON_SIZE - fitted.width()) / 2;
            let y = (ICON_SIZE - fitted.height()) / 2;
            image::imageops::overlay(&mut canvas, &fitted, x.into(), y.into());
            canvas
        })
        .unwrap_or_else(|| render_fallback_icon(seed));
    if badge {
        apply_hub_badge(&mut img);
    }
    let mut out = Vec::new();
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .expect("encoding a PNG into memory");
    out
}

pub async fn icon_handler(
    State(state): State<Arc<AppState>>,
    Path(device): Path<String>,
) -> Response {
    let settings = pwa_icon::load(&state.config.cache_dir, &device, None);
    let custom = if settings.custom {
        pwa_icon::custom_image(&state.config.cache_dir, &device, None)
    } else {
        None
    };
    // A custom picture replaces the device photo.
    let picture = match custom {
        Some(bytes) => Some(bytes),
        None => {
            let (_, image_url) = identity(&state, &device).await;
            match image_url {
                Some(url) => fetch_photo(&url).await,
                None => None,
            }
        }
    };
    let cache = if picture.is_some() {
        "private, max-age=3600"
    } else {
        "no-store"
    };
    let png = render_icon(picture.as_deref(), &device, settings.badge, settings.fit);
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, cache),
        ],
        png,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_url_photos_decode() {
        use base64::Engine;
        let png = render_icon(None, "x", true, Fit::Contain);
        let url = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&png)
        );
        assert_eq!(decode_data_url(&url).as_deref(), Some(png.as_slice()));
        assert!(decode_data_url("data:image/png,raw").is_none());
        assert!(decode_data_url("https://example.org/a.png").is_none());
        assert!(decode_data_url("data:image/png;base64,!!!").is_none());
    }

    #[test]
    fn manifest_scope_start_url_and_icon() {
        let m = manifest("pixel 7:5555", "Pixel 7", "2.4");
        assert_eq!(m["id"], "/dev/pixel%207%3A5555/");
        assert_eq!(m["scope"], m["id"]);
        assert_eq!(m["name"], "Pixel 7");
        assert_eq!(m["display"], "standalone");
        let start = m["start_url"].as_str().unwrap();
        assert_eq!(start, "/dev/pixel%207%3A5555/screen");
        assert!(start.starts_with(m["scope"].as_str().unwrap()));
        let icon = m["icons"][0]["src"].as_str().unwrap();
        assert_eq!(icon, "/dev/pixel%207%3A5555/icon.png?v=2.4");
        assert_eq!(m["icons"][0]["sizes"], "192x192");
    }

    #[test]
    fn scope_stays_clear_of_the_hub_and_the_apps() {
        let s = scope("zf10");
        assert!(!s.starts_with("/hub") && !s.starts_with("/app/"));
        assert!(!"/hub/".starts_with(&s) && !"/app/zf10/x/".starts_with(&s));
    }

    #[test]
    fn index_names_the_device_manifest() {
        let html = r#"<title>adbhub</title><link rel="manifest" href="/manifest.webmanifest" />"#;
        let out = index_html(html, "zf10", "Z <F>10", "2.7");
        assert!(out.contains(r#"href="/dev/zf10/manifest.webmanifest""#));
        assert!(out.contains(r#"content="/dev/zf10/sw.js""#));
        assert!(out.contains("<title>Z &lt;F&gt;10</title>"));
        assert!(out.contains(r#"<link rel="icon" href="/dev/zf10/icon.png?v=2.7" />"#));
        assert!(!out.contains(r#"href="/manifest.webmanifest""#));
    }

    fn png_of(color: [u8; 4], w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(w, h, Rgba(color)))
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn icon_is_a_192_png_from_a_photo_or_generated() {
        for photo in [
            Some(png_of([255, 0, 0, 255], 300, 100)),
            None,
            Some(b"junk".to_vec()),
        ] {
            let out = render_icon(photo.as_deref(), "zf10", true, Fit::Contain);
            let img = image::load_from_memory(&out).unwrap();
            assert_eq!((img.width(), img.height()), (192, 192));
        }
        // The photo sits in the middle of the dark canvas.
        let out = image::load_from_memory(&render_icon(
            Some(&png_of([255, 0, 0, 255], 100, 100)),
            "x",
            true,
            Fit::Contain,
        ))
        .unwrap()
        .to_rgba8();
        assert_eq!(out.get_pixel(96, 96).0, [255, 0, 0, 255]);
        assert_eq!(out.get_pixel(2, 2).0, BACKGROUND);
    }

    fn decode(png: &[u8]) -> RgbaImage {
        image::load_from_memory(png).unwrap().to_rgba8()
    }

    #[test]
    fn badge_off_leaves_no_badge_pixels() {
        let red = png_of([255, 0, 0, 255], 100, 100);
        for picture in [Some(red.as_slice()), None] {
            let on = decode(&render_icon(picture, "x", true, Fit::Contain));
            let off = decode(&render_icon(picture, "x", false, Fit::Contain));
            // The badge is the only difference, and it is in the lower right.
            let diff: Vec<_> = on
                .enumerate_pixels()
                .filter(|(x, y, p)| off.get_pixel(*x, *y) != *p)
                .collect();
            assert!(!diff.is_empty());
            assert!(diff.iter().all(|(x, y, _)| *x > 96 && *y > 96));
        }
        // With a custom picture the badge goes on it, unless it is off.
        let mut plain = RgbaImage::from_pixel(192, 192, Rgba([255, 0, 0, 255]));
        let off = decode(&render_icon(Some(&red), "x", false, Fit::Cover));
        assert!(off.pixels().all(|p| p.0 == [255, 0, 0, 255]));
        apply_hub_badge(&mut plain);
        let on = decode(&render_icon(Some(&red), "x", true, Fit::Cover));
        assert_eq!(on, plain);
    }

    #[test]
    fn cover_fills_the_icon_and_contain_does_not() {
        let red = png_of([255, 0, 0, 255], 300, 100);
        let contain = decode(&render_icon(Some(&red), "x", false, Fit::Contain));
        let cover = decode(&render_icon(Some(&red), "x", false, Fit::Cover));
        assert_eq!(contain.get_pixel(2, 2).0, BACKGROUND);
        assert_eq!(cover.get_pixel(2, 2).0, [255, 0, 0, 255]);
        assert_eq!(cover.get_pixel(189, 189).0, [255, 0, 0, 255]);
    }

    #[test]
    fn a_custom_picture_replaces_the_photo_in_the_stored_settings() {
        let dir = std::env::temp_dir().join(format!("adbhub-devpwa-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let blue = pwa_icon::normalize_upload(&png_of([0, 0, 255, 255], 64, 64)).unwrap();
        let s = pwa_icon::set_image(&dir, "zf10", None, &blue).unwrap();
        let stored = pwa_icon::custom_image(&dir, "zf10", None).unwrap();
        let out = decode(&render_icon(Some(&stored), "zf10", s.badge, s.fit));
        assert_eq!(out.get_pixel(96, 96).0, [0, 0, 255, 255]);
        assert_eq!(s.version(ICON_VERSION), "2.1");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
