//! Icon settings of the apps a device or a single remote app installs as: the
//! adbhub badge on or off, a user-provided picture instead of the device
//! photo (or the app's own icon) and how it is fitted.
//!
//! One small JSON file per target in `<cache>/pwa-icons/` (the uploaded
//! picture, re-encoded to a bounded PNG, sits beside it). `rev` counts the
//! changes: it is part of the icon URL's version, so browsers and installed
//! apps fetch the new icon.

use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The largest upload the hub takes.
pub const MAX_UPLOAD: usize = 2 * 1024 * 1024;
/// A stored picture is scaled down to fit this square.
const MAX_SIDE: u32 = 512;
/// What the decoder may allocate (a small file can unpack to a huge image).
const MAX_ALLOC: u64 = 128 * 1024 * 1024;
const MAX_DECODED_SIDE: u32 = 8192;

static LOCK: Mutex<()> = Mutex::new(());

/// How a picture sits in the icon.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Fit {
    /// Whole picture inside the launcher's safe area, on the dark background.
    #[default]
    Contain,
    /// The picture fills the whole icon; its edges are cropped.
    Cover,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The adbhub badge on the icon (whichever picture it shows).
    pub badge: bool,
    pub fit: Fit,
    /// A custom picture is stored.
    pub custom: bool,
    /// Counts the changes; part of the icon URL's version.
    pub rev: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            badge: true,
            fit: Fit::Contain,
            custom: false,
            rev: 0,
        }
    }
}

impl Settings {
    /// The icon URL's `v=` value: `base` while nothing was ever changed, so
    /// untouched apps keep their URL, then `base.rev`.
    pub fn version(&self, base: u32) -> String {
        if self.rev == 0 {
            base.to_string()
        } else {
            format!("{base}.{}", self.rev)
        }
    }
}

/// A partial change of the settings.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Patch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub badge: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fit: Option<Fit>,
}

/// What the API tells about the settings (`version` is the icon URL's `v=`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct View {
    pub badge: bool,
    pub fit: Fit,
    pub custom: bool,
    pub version: String,
}

impl Settings {
    pub fn view(&self, base: u32) -> View {
        View {
            badge: self.badge,
            fit: self.fit,
            custom: self.custom,
            version: self.version(base),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum UploadError {
    #[error("the image is larger than {} MB", MAX_UPLOAD / 1024 / 1024)]
    TooLarge,
    #[error("SVG icons are not supported: upload a PNG, JPEG, WebP or GIF image")]
    Svg,
    #[error("not a usable image (PNG, JPEG, WebP or GIF): {0}")]
    Invalid(String),
}

/// File name stem of a target: readable part plus a hash of the exact ids.
fn stem(device: &str, pkg: Option<&str>) -> String {
    let id = match pkg {
        Some(pkg) => format!("{device}\0{pkg}"),
        None => device.to_owned(),
    };
    let safe: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(48)
        .collect();
    let hash = Sha256::digest(id.as_bytes());
    let tag: String = hash.iter().take(6).map(|b| format!("{b:02x}")).collect();
    let kind = if pkg.is_some() { "app" } else { "dev" };
    format!("{kind}-{safe}-{tag}")
}

fn dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join("pwa-icons")
}

fn settings_path(cache_dir: &Path, device: &str, pkg: Option<&str>) -> PathBuf {
    dir(cache_dir).join(format!("{}.json", stem(device, pkg)))
}

fn image_path(cache_dir: &Path, device: &str, pkg: Option<&str>) -> PathBuf {
    dir(cache_dir).join(format!("{}.png", stem(device, pkg)))
}

fn ensure_dir(path: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(path)
}

/// Atomic write (temp file, then rename), readable by the hub only.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        ensure_dir(parent)?;
    }
    let tmp = path.with_extension("tmp");
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

fn load_unlocked(cache_dir: &Path, device: &str, pkg: Option<&str>) -> Settings {
    let mut s: Settings = std::fs::read(settings_path(cache_dir, device, pkg))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    // The picture is the truth: a record without its file shows the default.
    s.custom = s.custom && image_path(cache_dir, device, pkg).is_file();
    s
}

fn store(cache_dir: &Path, device: &str, pkg: Option<&str>, s: &Settings) -> std::io::Result<()> {
    let json = serde_json::to_vec_pretty(s).map_err(std::io::Error::other)?;
    write_atomic(&settings_path(cache_dir, device, pkg), &json)
}

pub fn load(cache_dir: &Path, device: &str, pkg: Option<&str>) -> Settings {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_unlocked(cache_dir, device, pkg)
}

/// Apply `patch`; the revision moves only when something changed.
pub fn update(
    cache_dir: &Path,
    device: &str,
    pkg: Option<&str>,
    patch: Patch,
) -> std::io::Result<Settings> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = load_unlocked(cache_dir, device, pkg);
    let before = s.clone();
    if let Some(badge) = patch.badge {
        s.badge = badge;
    }
    if let Some(fit) = patch.fit {
        s.fit = fit;
    }
    if s != before {
        s.rev += 1;
        store(cache_dir, device, pkg, &s)?;
    }
    Ok(s)
}

/// Store the (already normalized) custom picture.
pub fn set_image(
    cache_dir: &Path,
    device: &str,
    pkg: Option<&str>,
    png: &[u8],
) -> std::io::Result<Settings> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = load_unlocked(cache_dir, device, pkg);
    write_atomic(&image_path(cache_dir, device, pkg), png)?;
    s.custom = true;
    s.rev += 1;
    store(cache_dir, device, pkg, &s)?;
    Ok(s)
}

/// Back to the device photo (or the app's own icon).
pub fn clear_image(cache_dir: &Path, device: &str, pkg: Option<&str>) -> std::io::Result<Settings> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = load_unlocked(cache_dir, device, pkg);
    match std::fs::remove_file(image_path(cache_dir, device, pkg)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    if s.custom {
        s.custom = false;
        s.rev += 1;
        store(cache_dir, device, pkg, &s)?;
    }
    Ok(s)
}

/// The stored custom picture (PNG), if there is one.
pub fn custom_image(cache_dir: &Path, device: &str, pkg: Option<&str>) -> Option<Vec<u8>> {
    std::fs::read(image_path(cache_dir, device, pkg)).ok()
}

/// Check an upload decodes and re-encode it as a PNG of at most
/// [`MAX_SIDE`] pixels, so the hub never serves what a client sent.
pub fn normalize_upload(bytes: &[u8]) -> Result<Vec<u8>, UploadError> {
    if bytes.len() > MAX_UPLOAD {
        return Err(UploadError::TooLarge);
    }
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]).to_ascii_lowercase();
    if head.contains("<svg") || (head.contains("<?xml") && head.contains("svg")) {
        return Err(UploadError::Svg);
    }
    let invalid = |e: image::ImageError| UploadError::Invalid(e.to_string());
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| UploadError::Invalid(e.to_string()))?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DECODED_SIDE);
    limits.max_image_height = Some(MAX_DECODED_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let mut img = reader.decode().map_err(invalid)?;
    if img.width() > MAX_SIDE || img.height() > MAX_SIDE {
        img = img.resize(MAX_SIDE, MAX_SIDE, image::imageops::FilterType::Lanczos3);
    }
    let mut out = Vec::new();
    DynamicImage::ImageRgba8(img.to_rgba8())
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .map_err(invalid)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("adbhub-pwaicon-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    fn png(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(w, h, image::Rgba(px)))
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn defaults_show_the_badge_and_keep_the_url() {
        let dir = tmp("defaults");
        let s = load(&dir, "p11", None);
        assert!(s.badge && !s.custom);
        assert_eq!(s.fit, Fit::Contain);
        assert_eq!(s.version(2), "2");
    }

    #[test]
    fn settings_persist_and_the_version_follows_them() {
        let dir = tmp("persist");
        let s = update(
            &dir,
            "p11",
            None,
            Patch {
                badge: Some(false),
                fit: None,
            },
        )
        .unwrap();
        assert!(!s.badge);
        assert_eq!(s.version(2), "2.1");
        // The same change again is no change.
        let s = update(
            &dir,
            "p11",
            None,
            Patch {
                badge: Some(false),
                fit: None,
            },
        )
        .unwrap();
        assert_eq!(s.version(2), "2.1");
        let s = update(
            &dir,
            "p11",
            None,
            Patch {
                badge: None,
                fit: Some(Fit::Cover),
            },
        )
        .unwrap();
        assert_eq!(s.version(2), "2.2");
        // A new load (a restart) sees the same, apps and devices apart.
        assert_eq!(load(&dir, "p11", None), s);
        assert!(load(&dir, "p11", Some("a.b")).badge);
        assert!(load(&dir, "other", None).badge);
        // Private to the hub.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&super::dir(&dir)), 0o700);
            assert_eq!(mode(&settings_path(&dir, "p11", None)), 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_custom_image_is_stored_and_reset() {
        let dir = tmp("image");
        let up = normalize_upload(&png(10, 10, [1, 2, 3, 255])).unwrap();
        let s = set_image(&dir, "p11", Some("a.b"), &up).unwrap();
        assert!(s.custom);
        assert_eq!(s.version(3), "3.1");
        assert_eq!(custom_image(&dir, "p11", Some("a.b")).unwrap(), up);
        assert!(custom_image(&dir, "p11", None).is_none());
        let s = clear_image(&dir, "p11", Some("a.b")).unwrap();
        assert!(!s.custom);
        assert_eq!(s.version(3), "3.2");
        assert!(custom_image(&dir, "p11", Some("a.b")).is_none());
        // Clearing again changes nothing.
        assert_eq!(clear_image(&dir, "p11", Some("a.b")).unwrap().rev, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_record_without_its_picture_is_not_custom() {
        let dir = tmp("orphan");
        set_image(&dir, "p11", None, &png(4, 4, [0, 0, 0, 255])).unwrap();
        std::fs::remove_file(image_path(&dir, "p11", None)).unwrap();
        assert!(!load(&dir, "p11", None).custom);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn uploads_are_validated_and_reencoded() {
        // A big picture is scaled down, whatever the format it came in.
        let mut jpeg = Vec::new();
        DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            1200,
            600,
            image::Rgb([9, 9, 9]),
        ))
        .write_to(&mut Cursor::new(&mut jpeg), ImageFormat::Jpeg)
        .unwrap();
        let out = normalize_upload(&jpeg).unwrap();
        let img = image::load_from_memory_with_format(&out, ImageFormat::Png).unwrap();
        assert_eq!((img.width(), img.height()), (512, 256));
        // Small ones keep their size.
        let out = normalize_upload(&png(40, 30, [1, 1, 1, 255])).unwrap();
        assert_eq!(image::load_from_memory(&out).unwrap().width(), 40);
        // Rejected: garbage, SVG, too large.
        assert!(matches!(
            normalize_upload(b"not an image"),
            Err(UploadError::Invalid(_))
        ));
        assert!(matches!(
            normalize_upload(br#"<svg xmlns="http://www.w3.org/2000/svg"/>"#),
            Err(UploadError::Svg)
        ));
        assert!(matches!(
            normalize_upload(&vec![0u8; MAX_UPLOAD + 1]),
            Err(UploadError::TooLarge)
        ));
    }
}
