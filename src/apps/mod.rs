use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use base64::Engine;
use image::{ImageFormat, Rgba, RgbaImage};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracing::{debug, warn};

use crate::adb::AdbClient;
use crate::scrcpy::REMOTE_SCRCPY_JAR;

const REMOTE_HELPER_APK: &str = "/data/local/tmp/adbhub-helper.apk";
const EMBEDDED_HELPER_APK: &[u8] = include_bytes!("../../helper/scrapps-helper.apk");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteApp {
    pub package: String,
    pub activity: Option<String>,
    pub label: String,
    pub has_icon: bool,
}

#[derive(Debug, Deserialize)]
struct HelperAppLine {
    package: String,
    activity: Option<String>,
    label: String,
    icon: Option<String>,
}

pub struct AppCatalog {
    cache_dir: PathBuf,
    scrcpy_jar: Option<PathBuf>,
    helper_apk: Option<PathBuf>,
}

impl AppCatalog {
    pub fn new(
        cache_dir: PathBuf,
        scrcpy_jar: Option<PathBuf>,
        helper_apk: Option<PathBuf>,
    ) -> Self {
        Self {
            cache_dir,
            scrcpy_jar,
            helper_apk,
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
        let index_path = dir.join("apps.json");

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

        let apps = if let Some(scrcpy) = &self.scrcpy_jar
            && scrcpy.exists()
        {
            let helper_bytes = match &self.helper_apk {
                Some(p) if p.exists() => tokio::fs::read(p).await.ok(),
                _ => None,
            };
            let helper_slice = helper_bytes.as_deref().unwrap_or(EMBEDDED_HELPER_APK);
            match self
                .fetch_via_helper(adb, serial, scrcpy, helper_slice, &dir)
                .await
            {
                Ok(list) if !list.is_empty() => list,
                Ok(_) => self.fetch_via_pm(adb, serial).await?,
                Err(err) => {
                    warn!(%device_id, "helper app listing failed ({err}); falling back to pm");
                    self.fetch_via_pm(adb, serial).await?
                }
            }
        } else {
            self.fetch_via_pm(adb, serial).await?
        };

        let json = serde_json::to_string_pretty(&apps)?;
        tokio::fs::write(&index_path, json).await?;
        Ok(apps)
    }

    async fn fetch_via_helper(
        &self,
        adb: &AdbClient,
        serial: &str,
        scrcpy_jar: &Path,
        helper_bytes: &[u8],
        dir: &Path,
    ) -> Result<Vec<RemoteApp>> {
        let scrcpy_bytes = tokio::fs::read(scrcpy_jar).await?;
        adb.push_bytes(serial, REMOTE_SCRCPY_JAR, &scrcpy_bytes)
            .await?;
        adb.push_bytes(serial, REMOTE_HELPER_APK, helper_bytes)
            .await?;

        let cmd = format!(
            "CLASSPATH={REMOTE_SCRCPY_JAR}:{REMOTE_HELPER_APK} app_process / dev.pschmitt.scrapps.helper.Apps 192"
        );
        let out = adb.shell(serial, &cmd).await?;
        let icons_dir = dir.join("icons");
        let mut apps = Vec::new();
        for line in out.lines() {
            let trimmed = line.trim();
            if !trimmed.starts_with('{') {
                continue;
            }
            let Ok(entry) = serde_json::from_str::<HelperAppLine>(trimmed) else {
                debug!("skipping unparseable helper line");
                continue;
            };
            let mut has_icon = false;
            if let Some(b64) = &entry.icon
                && let Ok(png) = base64::engine::general_purpose::STANDARD.decode(b64)
            {
                let icon_path = icons_dir.join(format!("{}.png", entry.package));
                if tokio::fs::write(&icon_path, &png).await.is_ok() {
                    has_icon = true;
                }
            }
            apps.push(RemoteApp {
                package: entry.package,
                activity: entry.activity,
                label: entry.label,
                has_icon,
            });
        }
        apps.sort_by_key(|a| a.label.to_lowercase());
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

    /// Return cached app info if known.
    pub async fn find_app(&self, device_id: &str, package: &str) -> Option<RemoteApp> {
        let index_path = self.device_dir(device_id).join("apps.json");
        let raw = tokio::fs::read_to_string(&index_path).await.ok()?;
        let apps: Vec<RemoteApp> = serde_json::from_str(&raw).ok()?;
        apps.into_iter().find(|a| a.package == package)
    }

    /// Return a 192x192 PNG icon for `(device_id, package)`, optionally badged for the device.
    /// Caches the final rendered PNG on disk so repeat requests avoid re-encoding.
    pub async fn get_icon_png(
        &self,
        device_id: &str,
        package: &str,
        badge: bool,
    ) -> Result<(Vec<u8>, bool)> {
        let icons_dir = self.device_dir(device_id).join("icons");
        let rendered_path = icons_dir.join(if badge {
            format!("{package}.badged.png")
        } else {
            format!("{package}.raw.png")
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
            apply_device_badge(&mut img, device_id);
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
fn render_fallback_icon(seed: &str) -> RgbaImage {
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

/// Draw a small colored circular badge in the bottom-right corner to mark the remote device.
fn apply_device_badge(img: &mut RgbaImage, device_id: &str) {
    let hash = Sha256::digest(device_id.as_bytes());
    let badge_color = Rgba([
        60u8.saturating_add(hash[0] % 175),
        120u8.saturating_add(hash[1] % 120),
        160u8.saturating_add(hash[2] % 95),
        255,
    ]);
    let cx = 152i32;
    let cy = 152i32;
    for y in 116..188i32 {
        for x in 116..188i32 {
            let dx = x - cx;
            let dy = y - cy;
            let d2 = dx * dx + dy * dy;
            if d2 <= 22 * 22 {
                img.put_pixel(x as u32, y as u32, badge_color);
            } else if d2 <= 27 * 27 {
                img.put_pixel(x as u32, y as u32, Rgba([15, 23, 42, 255]));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn renders_badged_fallback_png() {
        let mut img = render_fallback_icon("org.example.app");
        apply_device_badge(&mut img, "zf10");
        assert_eq!(img.dimensions(), (192, 192));
    }
}
