pub mod admin;
pub mod install;
pub mod installed;
pub mod inventory;
pub mod jobs;
pub mod list;
pub mod refresh;
pub mod secure;
pub mod session;
pub mod system;

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use base64::Engine;
use image::{ImageFormat, Rgba, RgbaImage};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use tracing::{debug, info, warn};

use crate::adb::AdbClient;
use crate::helper;
use crate::scrcpy::REMOTE_SCRCPY_JAR;

/// The per-device app list. Versioned: a new name makes every device list
/// its apps (and icons) again after the helper renders them differently.
const CATALOG_FILE: &str = "apps.v3.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteApp {
    pub package: String,
    pub activity: Option<String>,
    pub label: String,
    pub has_icon: bool,
    /// Blocks screenshots, so it streams black (see `secure`).
    #[serde(default)]
    pub secure: bool,
    /// Preinstalled (`pm list packages -s`); see `system`.
    #[serde(default)]
    pub system: bool,
    /// A plain uninstall can work: false for system apps on a device without
    /// root. Old caches lack the field, hence the default.
    #[serde(default = "default_true")]
    pub uninstallable: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct HelperAppLine {
    package: String,
    activity: Option<String>,
    label: String,
    icon: Option<String>,
    #[serde(rename = "iconError")]
    icon_error: Option<String>,
}

pub struct AppCatalog {
    cache_dir: PathBuf,
    scrcpy_jar: Option<PathBuf>,
    /// serial -> (screenshot module installed, checked at)
    module_cache: std::sync::Mutex<std::collections::HashMap<String, (bool, std::time::Instant)>>,
    /// serial -> (system packages, adbd runs as root, checked at)
    system_cache: std::sync::Mutex<
        std::collections::HashMap<String, (system::SystemInfo, std::time::Instant)>,
    >,
    /// Tells the viewers that a device's list changed (see `refresh`).
    events: tokio::sync::broadcast::Sender<refresh::AppsEvent>,
    /// device -> how often its list changed.
    generations: std::sync::Mutex<std::collections::HashMap<String, u64>>,
    /// device -> serializes refreshes of its list.
    locks:
        std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>>,
    /// device -> when a list read was last started because an icon was missing.
    heals: std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
    /// Admin actions running (or recently finished) in the background.
    pub jobs: jobs::AppJobs,
}

/// Least time between two reads of a device's list started by a missing icon
/// when the device has no list at all yet.
pub const HEAL_FIRST_READ: Duration = Duration::from_secs(60);
/// Same, when the list exists but lacks the package asked for.
pub const HEAL_UNKNOWN_PACKAGE: Duration = Duration::from_secs(600);

impl AppCatalog {
    pub fn new(cache_dir: PathBuf, scrcpy_jar: Option<PathBuf>) -> Self {
        Self {
            cache_dir,
            scrcpy_jar,
            module_cache: Default::default(),
            system_cache: Default::default(),
            events: tokio::sync::broadcast::channel(64).0,
            generations: Default::default(),
            locks: Default::default(),
            heals: Default::default(),
            jobs: jobs::AppJobs::new(),
        }
    }

    fn device_dir(&self, device_id: &str) -> PathBuf {
        let safe: String = device_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.cache_dir.join("apps").join(safe)
    }

    pub async fn list_apps(
        &self,
        adb: &AdbClient,
        device_id: &str,
        serial: &str,
        refresh: bool,
    ) -> Result<Vec<RemoteApp>> {
        let dir = self.device_dir(device_id);
        let index_path = dir.join(CATALOG_FILE);

        if !refresh
            && index_path.exists()
            && let Ok(raw) = tokio::fs::read_to_string(&index_path).await
            && let Ok(apps) = serde_json::from_str::<Vec<RemoteApp>>(&raw)
        {
            return Ok(apps);
        }

        if refresh {
            let _ = tokio::fs::remove_dir_all(dir.join("icons")).await;
        }
        tokio::fs::create_dir_all(dir.join("icons")).await?;

        let apps = self.fetch(adb, device_id, serial, &dir).await?;

        let json = serde_json::to_string_pretty(&apps)?;
        tokio::fs::write(&index_path, json).await?;
        Ok(apps)
    }

    /// Lists the apps, best source first: the installed helper's service
    /// (icons on every device), then `app_process` (icons only on rooted
    /// devices), then `pm` (labels guessed from package names, no icons).
    async fn fetch(
        &self,
        adb: &AdbClient,
        device_id: &str,
        serial: &str,
        dir: &Path,
    ) -> Result<Vec<RemoteApp>> {
        match self.fetch_via_service(adb, serial, dir).await {
            Ok(list) if !list.is_empty() => return Ok(list),
            Ok(_) => warn!(%device_id, "helper service returned no apps"),
            Err(err) => warn!(%device_id, "helper service app listing failed ({err:#})"),
        }
        if let Some(scrcpy) = &self.scrcpy_jar
            && scrcpy.exists()
        {
            match self.fetch_via_app_process(adb, serial, scrcpy, dir).await {
                Ok(list) if !list.is_empty() => return Ok(list),
                Ok(_) => {}
                Err(err) => {
                    warn!(%device_id, "app_process app listing failed ({err:#}); falling back to pm");
                }
            }
        }
        self.fetch_via_pm(adb, serial).await
    }

    /// Reads the list from the helper's `adbhub-apps` socket. The helper is
    /// installed and granted first; its service may need a moment to start.
    async fn fetch_via_service(
        &self,
        adb: &AdbClient,
        serial: &str,
        dir: &Path,
    ) -> Result<Vec<RemoteApp>> {
        helper::ensure_installed(adb, serial).await?;
        let mut last = None;
        for attempt in 0..8 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(750)).await;
            }
            match read_apps_socket(adb, serial).await {
                Ok(out) => {
                    let (apps, with_icon) = parse_helper_output(&out, &dir.join("icons")).await;
                    info!(%serial, apps = apps.len(), with_icon, "listed apps via the helper service");
                    return Ok(apps);
                }
                Err(err) => last = Some(err),
            }
        }
        Err(last.expect("at least one attempt"))
    }

    async fn fetch_via_app_process(
        &self,
        adb: &AdbClient,
        serial: &str,
        scrcpy_jar: &Path,
        dir: &Path,
    ) -> Result<Vec<RemoteApp>> {
        let scrcpy_bytes = tokio::fs::read(scrcpy_jar).await?;
        adb.push_bytes(serial, REMOTE_SCRCPY_JAR, &scrcpy_bytes)
            .await?;
        adb.push_bytes(serial, helper::REMOTE_APK, helper::HELPER_APK)
            .await?;

        let cmd = format!(
            "CLASSPATH={REMOTE_SCRCPY_JAR}:{} app_process / {} 192",
            helper::REMOTE_APK,
            helper::APPS_CLASS
        );
        let out = adb.shell(serial, &cmd).await?;
        let (apps, with_icon) = parse_helper_output(&out, &dir.join("icons")).await;
        if !apps.is_empty() && with_icon == 0 {
            warn!(%serial, "app_process listing produced no icons");
        }
        Ok(apps)
    }

    async fn fetch_via_pm(&self, adb: &AdbClient, serial: &str) -> Result<Vec<RemoteApp>> {
        let out = adb
            .shell(
                serial,
                "cmd package query-activities -a android.intent.action.MAIN -c android.intent.category.LAUNCHER --brief 2>/dev/null || pm list packages -3",
            )
            .await?;
        Ok(parse_pm_activities(&out))
    }

    /// Drop the cached app list of a device so the next listing refetches it.
    pub async fn invalidate(&self, device_id: &str) {
        let _ = tokio::fs::remove_file(self.device_dir(device_id).join(CATALOG_FILE)).await;
    }

    /// Whether an icon request that got the generated fallback should start a
    /// read of the device's list, and how long to wait before the next one:
    /// the list was never read, or it does not know the package. A package the
    /// list knows without an icon needs no read (reading would not give one).
    pub async fn heal_interval(&self, device_id: &str, package: &str) -> Option<Duration> {
        match self.read_catalog(device_id).await {
            None => Some(HEAL_FIRST_READ),
            Some(apps) if !apps.iter().any(|a| a.package == package) => Some(HEAL_UNKNOWN_PACKAGE),
            Some(_) => None,
        }
    }

    /// Records a list read for `device_id` at `now` unless one started less
    /// than `min` ago. True: the caller reads.
    pub fn claim_heal(&self, device_id: &str, now: std::time::Instant, min: Duration) -> bool {
        let mut heals = self.heals.lock().expect("heal map");
        if let Some(last) = heals.get(device_id)
            && now.saturating_duration_since(*last) < min
        {
            return false;
        }
        heals.insert(device_id.to_owned(), now);
        true
    }

    /// Return cached app info if known.
    pub async fn find_app(&self, device_id: &str, package: &str) -> Option<RemoteApp> {
        let index_path = self.device_dir(device_id).join(CATALOG_FILE);
        let raw = tokio::fs::read_to_string(&index_path).await.ok()?;
        let apps: Vec<RemoteApp> = serde_json::from_str(&raw).ok()?;
        apps.into_iter().find(|a| a.package == package)
    }

    /// Return a 192x192 PNG icon for `(device_id, package)`, optionally with
    /// the adbhub badge (installed remote apps, so they are told apart from
    /// the phone's own apps).
    /// Caches the final rendered PNG on disk so repeat requests avoid re-encoding.
    pub async fn get_icon_png(
        &self,
        device_id: &str,
        package: &str,
        badge: bool,
    ) -> Result<(Vec<u8>, bool)> {
        let icons_dir = self.device_dir(device_id).join("icons");
        let rendered_path = icons_dir.join(if badge {
            format!("{package}.hub3.png")
        } else {
            format!("{package}.raw3.png")
        });
        if rendered_path.exists()
            && let Ok(bytes) = tokio::fs::read(&rendered_path).await
        {
            return Ok((bytes, true));
        }

        let icon_path = icons_dir.join(format!("{package}.png"));

        // A generated fallback is never stored: the real icon may arrive with
        // the next listing, and a stored fallback would hide it for good.
        let real = icon_path.exists();
        let mut img = if real {
            let bytes = tokio::fs::read(&icon_path).await?;
            image::load_from_memory(&bytes)
                .context("decoding cached app icon")?
                .resize_exact(192, 192, image::imageops::FilterType::Lanczos3)
                .to_rgba8()
        } else {
            render_fallback_icon(package)
        };

        if badge {
            apply_hub_badge(&mut img);
        }

        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)?;
        if real {
            let _ = tokio::fs::create_dir_all(&icons_dir).await;
            let _ = tokio::fs::write(&rendered_path, &out).await;
        }
        Ok((out, real))
    }
}

async fn read_apps_socket(adb: &AdbClient, serial: &str) -> Result<String> {
    let mut stream = adb.open_device_service(serial, helper::APPS_SOCKET).await?;
    let mut out = String::new();
    tokio::time::timeout(Duration::from_secs(60), stream.read_to_string(&mut out))
        .await
        .context("timed out reading the app list")??;
    Ok(out)
}

/// Parses the helper's JSON lines, stores the icons under `icons_dir` and
/// returns the apps (sorted by label) with the number that got an icon.
async fn parse_helper_output(out: &str, icons_dir: &Path) -> (Vec<RemoteApp>, usize) {
    let mut apps = Vec::new();
    let mut with_icon = 0;
    for line in out.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<HelperAppLine>(trimmed) else {
            debug!("skipping unparseable helper line");
            continue;
        };
        if let Some(err) = &entry.icon_error {
            debug!(package = %entry.package, "no icon: {err}");
        }
        let mut has_icon = false;
        if let Some(b64) = &entry.icon
            && let Ok(png) = base64::engine::general_purpose::STANDARD.decode(b64)
            && tokio::fs::write(icons_dir.join(format!("{}.png", entry.package)), &png)
                .await
                .is_ok()
        {
            has_icon = true;
            with_icon += 1;
        }
        apps.push(RemoteApp {
            package: entry.package,
            activity: entry.activity,
            label: entry.label,
            has_icon,
            secure: false,
            system: false,
            uninstallable: true,
        });
    }
    apps.sort_by_key(|a| a.label.to_lowercase());
    (apps, with_icon)
}

pub fn parse_pm_activities(raw: &str) -> Vec<RemoteApp> {
    let mut map: BTreeMap<String, Option<String>> = BTreeMap::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(pkg) = trimmed.strip_prefix("package:") {
            map.entry(pkg.trim().to_owned()).or_insert(None);
            continue;
        }
        if let Some((pkg, act)) = trimmed.split_once('/')
            && pkg.contains('.')
            && !pkg.contains(' ')
            && !act.contains(' ')
        {
            map.entry(pkg.to_owned()).or_insert(Some(act.to_owned()));
        }
    }
    let mut apps: Vec<RemoteApp> = map
        .into_iter()
        .map(|(package, activity)| RemoteApp {
            label: friendly_label_from_package(&package),
            package,
            activity,
            has_icon: false,
            secure: false,
            system: false,
            uninstallable: true,
        })
        .collect();
    apps.sort_by_key(|a| a.label.to_lowercase());
    apps
}

pub fn friendly_label_from_package(pkg: &str) -> String {
    let tail = pkg
        .rsplit('.')
        .find(|seg| !matches!(*seg, "android" | "app" | "apps" | "mobile" | "client"))
        .unwrap_or(pkg);
    let mut chars = tail.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => pkg.to_owned(),
    }
}

/// Deterministic rounded-square gradient icon when no real PNG icon is cached yet.
pub(crate) fn render_fallback_icon(seed: &str) -> RgbaImage {
    let hash = Sha256::digest(seed.as_bytes());
    let c1 = [
        40u8.saturating_add(hash[0] % 160),
        50u8.saturating_add(hash[1] % 160),
        60u8.saturating_add(hash[2] % 160),
    ];
    let c2 = [
        20u8.saturating_add(hash[3] % 140),
        40u8.saturating_add(hash[4] % 140),
        70u8.saturating_add(hash[5] % 140),
    ];

    let size = 192u32;
    let mut img = RgbaImage::new(size, size);
    for y in 0..size {
        for x in 0..size {
            let t = ((x + y) as f32) / ((2 * size) as f32);
            let r = (c1[0] as f32 * (1.0 - t) + c2[0] as f32 * t) as u8;
            let g = (c1[1] as f32 * (1.0 - t) + c2[1] as f32 * t) as u8;
            let b = (c1[2] as f32 * (1.0 - t) + c2[2] as f32 * t) as u8;
            img.put_pixel(x, y, Rgba([r, g, b, 255]));
        }
    }

    // Center white geometric ring to distinguish generated icons cleanly
    let cx = 96i32;
    let cy = 96i32;
    for y in 0..size as i32 {
        for x in 0..size as i32 {
            let dx = x - cx;
            let dy = y - cy;
            let d2 = dx * dx + dy * dy;
            if (1200..=2200).contains(&d2) {
                img.put_pixel(x as u32, y as u32, Rgba([255, 255, 255, 235]));
            }
        }
    }
    img
}

/// The adbhub logo, drawn small in the bottom-right corner.
pub(crate) fn apply_hub_badge(img: &mut RgbaImage) {
    // A round badge like Android's work-profile one: a dark disc with a white
    // ring and the adbhub logo. The icon is maskable, so launchers crop it to
    // their shape; only the centred circle of 80% is safe. The badge sits at
    // the lower right but inside that circle.
    static BADGE: &[u8] = include_bytes!("../../assets/badge.png");
    let Ok(logo) = image::load_from_memory(BADGE) else {
        return;
    };
    let size = img.width() as f32;
    let r = size * 0.14;
    let c = size * 0.67;
    let ring = (size * 0.02).max(2.0);
    let logo_px = (r * 2.0 * 0.66).round() as u32;
    let logo = logo
        .resize_exact(logo_px, logo_px, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    let logo_origin = c - logo_px as f32 / 2.0;

    let lo = (c - r - 1.0).max(0.0) as u32;
    let hi = ((c + r + 1.0) as u32).min(img.width());
    for y in lo..hi {
        for x in lo..hi {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let dist = (px - c).hypot(py - c);
            let cover = (r - dist + 0.5).clamp(0.0, 1.0);
            if cover == 0.0 {
                continue;
            }
            // Inside the ring: dark disc with the logo over it.
            let mut inner = [15.0, 23.0, 42.0];
            let (lx, ly) = (px - logo_origin, py - logo_origin);
            if lx >= 0.0 && ly >= 0.0 && (lx as u32) < logo_px && (ly as u32) < logo_px {
                let l = logo.get_pixel(lx as u32, ly as u32);
                let a = f32::from(l[3]) / 255.0;
                for (i, ch) in inner.iter_mut().enumerate() {
                    *ch = *ch * (1.0 - a) + f32::from(l[i]) * a;
                }
            }
            let t = (r - ring - dist + 0.5).clamp(0.0, 1.0);
            let dst = img.get_pixel_mut(x, y);
            for (i, ch) in inner.iter().enumerate() {
                let col = 255.0 * (1.0 - t) + ch * t;
                dst[i] = (f32::from(dst[i]) * (1.0 - cover) + col * cover).round() as u8;
            }
            dst[3] = (f32::from(dst[3]) * (1.0 - cover) + 255.0 * cover).round() as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog(name: &str) -> AppCatalog {
        let dir = std::env::temp_dir().join(format!("adbhub-apps-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        AppCatalog::new(dir, None)
    }

    /// A fake adb server whose device answers only the `pm` listing, with one app.
    async fn pm_only_adb() -> AdbClient {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        async fn message(s: &mut tokio::net::TcpStream) -> Option<String> {
            let mut len = [0u8; 4];
            s.read_exact(&mut len).await.ok()?;
            let len = usize::from_str_radix(std::str::from_utf8(&len).ok()?, 16).ok()?;
            let mut buf = vec![0u8; len];
            s.read_exact(&mut buf).await.ok()?;
            String::from_utf8(buf).ok()
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                tokio::spawn(async move {
                    message(&mut s).await?;
                    s.write_all(b"OKAY").await.ok()?;
                    let service = message(&mut s).await?;
                    let answer: &[u8] = if service.contains("query-activities") {
                        b"OKAYorg.a/.Main\n"
                    } else {
                        b"FAIL0002no"
                    };
                    s.write_all(answer).await.ok()
                });
            }
        });
        AdbClient::new(addr)
    }

    #[tokio::test]
    async fn a_dropped_list_is_read_again_by_the_background_refresh() {
        let c = catalog("dropped");
        let adb = pm_only_adb().await;
        c.list_apps(&adb, "tv", "serial", false).await.unwrap();
        c.invalidate("tv").await;
        assert!(c.is_known("tv") && c.read_catalog("tv").await.is_none());

        // Nobody opens the device's apps: the refresh alone brings the list back.
        assert!(c.refresh_all(&adb, "tv", "serial").await.unwrap().is_none());
        let apps = c.read_catalog("tv").await.expect("the list was read");
        assert_eq!(apps[0].package, "org.a");
        assert_eq!(c.generation("tv"), 1);
    }

    #[test]
    fn heal_reads_are_deduplicated_per_device() {
        let c = catalog("dedupe");
        let t0 = std::time::Instant::now();
        let min = Duration::from_secs(60);
        assert!(c.claim_heal("tv", t0, min));
        assert!(!c.claim_heal("tv", t0 + Duration::from_secs(59), min));
        // Another device is independent.
        assert!(c.claim_heal("phone", t0 + Duration::from_secs(1), min));
        // A refused claim does not extend the window.
        assert!(c.claim_heal("tv", t0 + Duration::from_secs(61), min));
        assert!(!c.claim_heal("tv", t0 + Duration::from_secs(100), min));
    }

    #[tokio::test]
    async fn heal_is_wanted_for_an_unread_list_or_an_unknown_package() {
        let c = catalog("wanted");
        assert_eq!(c.heal_interval("tv", "org.a").await, Some(HEAL_FIRST_READ));
        let app = |p: &str, has_icon| RemoteApp {
            package: p.to_owned(),
            activity: None,
            label: p.to_owned(),
            has_icon,
            secure: false,
            system: false,
            uninstallable: true,
        };
        tokio::fs::create_dir_all(c.device_dir("tv")).await.unwrap();
        c.write_catalog("tv", &[app("org.a", false)]).await.unwrap();
        // Known without an icon: reading again would not help.
        assert_eq!(c.heal_interval("tv", "org.a").await, None);
        assert_eq!(
            c.heal_interval("tv", "org.b").await,
            Some(HEAL_UNKNOWN_PACKAGE)
        );
        let _ = std::fs::remove_dir_all(c.device_dir("tv").parent().unwrap());
    }

    #[test]
    fn parses_pm_query_activities_output() {
        let raw = "\
priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=true
  org.thoughtcrime.securesms/.RoutingActivity
  com.android.settings/.Settings
";
        let apps = parse_pm_activities(raw);
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].package, "org.thoughtcrime.securesms");
        assert_eq!(apps[0].label, "Securesms");
    }

    #[test]
    fn badge_stays_inside_the_maskable_safe_zone() {
        let mut img = RgbaImage::from_pixel(192, 192, image::Rgba([255, 0, 0, 255]));
        apply_hub_badge(&mut img);
        let safe = 192.0 * 0.4;
        for (x, y, p) in img.enumerate_pixels() {
            if p.0 != [255, 0, 0, 255] {
                let d = (x as f32 + 0.5 - 96.0).hypot(y as f32 + 0.5 - 96.0);
                assert!(d <= safe, "badge pixel ({x},{y}) outside the safe zone");
            }
        }
        // The ring is white, the disc dark.
        let c = (192.0 * 0.67) as u32;
        assert_eq!(
            img.get_pixel(c, c - (192.0 * 0.13) as u32).0,
            [255, 255, 255, 255]
        );
    }

    #[tokio::test]
    async fn parses_helper_lines_with_and_without_icons() {
        let dir = std::env::temp_dir().join(format!("adbhub-test-{}", std::process::id()));
        tokio::fs::create_dir_all(&dir).await.unwrap();
        let out = "\
{\"package\":\"b.app\",\"activity\":\".Main\",\"label\":\"Beta\",\"icon\":\"iVBORw0KGgo=\"}
{\"package\":\"a.app\",\"activity\":\".Main\",\"label\":\"Alpha\",\"iconError\":\"boom\"}
junk
";
        let (apps, with_icon) = parse_helper_output(out, &dir).await;
        let _ = tokio::fs::remove_dir_all(&dir).await;
        assert_eq!(with_icon, 1);
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].label, "Alpha");
        assert!(!apps[0].has_icon);
        assert!(apps[1].has_icon);
    }

    #[test]
    fn renders_badged_fallback_png() {
        let mut img = render_fallback_icon("org.example.app");
        apply_hub_badge(&mut img);
        assert_eq!(img.dimensions(), (192, 192));
    }
}
