//! Icons and labels of the apps in a declaroid plan, for rows whose app is not
//! on the device (yet). Where they come from, in order:
//!
//! 1. The Nix APK bundle declaroid installs from (`~/.config/declaroid/bundle`
//!    or `$DECLAROID_BUNDLE`, a directory or a flake installable). It is
//!    realised the way declaroid does (`nix build --no-link`, a cache hit once
//!    built) and the launcher icon and label are read from the APK with our
//!    own manifest/resource parser. Results are cached by the bundle's store
//!    path, which never changes, so they need no expiry.
//! 2. Only for an app that is not in the bundle, and only when its icon is
//!    asked for: the store. Google Play's page `og:image`, the repo index of
//!    F-Droid / IzzyOnDroid (index-v2 `icon`). Cached for a while. GitHub-only
//!    apps have no such source and keep the letter placeholder.
//!
//! Every failure is silent: the caller shows a placeholder.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

use image::{DynamicImage, ImageFormat};
use serde::{Deserialize, Serialize};

use crate::apk::manifest::{ICON_EDGE, inspect};

/// A network icon is fetched again after this long.
const NET_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
/// A repo index is fetched again after this long.
const INDEX_TTL: Duration = Duration::from_secs(24 * 3600);
/// A failed bundle build is not retried for this long.
const RETRY: Duration = Duration::from_secs(120);

pub struct Icons {
    dir: PathBuf,
    bundle: tokio::sync::Mutex<BundleState>,
    http: reqwest::Client,
}

#[derive(Default)]
struct BundleState {
    path: Option<PathBuf>,
    failed_at: Option<Instant>,
}

/// What is known about one app from the bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleApp {
    pub label: Option<String>,
    pub icon: Option<Vec<u8>>,
}

/// One APK file of an app in the bundle.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleFile {
    pub path: String,
    pub name: String,
    pub bytes: u64,
}

/// What the bundle holds of one app: its files and what the base APK says.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleDetail {
    pub label: Option<String>,
    pub version_name: Option<String>,
    pub version_code: Option<u64>,
    pub files: Vec<BundleFile>,
}

pub fn global() -> &'static Icons {
    static ICONS: OnceLock<Icons> = OnceLock::new();
    ICONS.get_or_init(|| Icons::new(crate::apk::stage::user_cache_dir().join("declaroid-icons")))
}

impl Icons {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            bundle: tokio::sync::Mutex::default(),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .user_agent("adbhub")
                .build()
                .unwrap_or_default(),
        }
    }

    /// The bundle directory, realised once. `None` when there is none or it
    /// cannot be built right now.
    async fn bundle_dir(&self) -> Option<PathBuf> {
        let mut st = self.bundle.lock().await;
        if let Some(p) = &st.path {
            return Some(p.clone());
        }
        if st.failed_at.is_some_and(|t| t.elapsed() < RETRY) {
            return None;
        }
        let found = match bundle_ref() {
            Some(r) => realise(&r).await,
            None => None,
        };
        match &found {
            Some(p) => st.path = Some(p.clone()),
            None => st.failed_at = Some(Instant::now()),
        }
        found
    }

    /// Label and icon of `pkg` from the bundle; `None` when it is not in it.
    pub async fn bundle_app(&self, pkg: &str) -> Option<BundleApp> {
        let dir = self.bundle_dir().await?;
        let key = dir.file_name()?.to_string_lossy().into_owned();
        let cache = self.dir.join("bundle").join(&key);
        let png_path = cache.join(format!("{pkg}.png"));
        let label_path = cache.join(format!("{pkg}.label"));
        let none_path = cache.join(format!("{pkg}.none"));
        if none_path.exists() {
            return None;
        }
        if label_path.exists() || png_path.exists() {
            return Some(BundleApp {
                label: std::fs::read_to_string(&label_path)
                    .ok()
                    .filter(|l| !l.is_empty()),
                icon: std::fs::read(&png_path).ok(),
            });
        }
        let pkg_owned = pkg.to_owned();
        let app = tokio::task::spawn_blocking(move || read_bundle_app(&dir, &pkg_owned))
            .await
            .ok()
            .flatten();
        let _ = std::fs::create_dir_all(&cache);
        match &app {
            Some(a) => {
                let _ = std::fs::write(&label_path, a.label.clone().unwrap_or_default());
                if let Some(png) = &a.icon {
                    let _ = std::fs::write(&png_path, png);
                }
            }
            None => {
                let _ = std::fs::write(&none_path, b"");
            }
        }
        app
    }

    /// The APK files of `pkg` in the bundle (their Nix store paths) and the
    /// version the base APK declares; `None` when the app is not in it.
    pub async fn bundle_detail(&self, pkg: &str) -> Option<BundleDetail> {
        let dir = self.bundle_dir().await?;
        let pkg = pkg.to_owned();
        tokio::task::spawn_blocking(move || read_bundle_detail(&dir, &pkg))
            .await
            .ok()
            .flatten()
    }

    /// The icon of `pkg` for a row of `source`: the bundle first, then the store.
    pub async fn icon(&self, pkg: &str, source: &str) -> Option<Vec<u8>> {
        if let Some(png) = self.bundle_app(pkg).await.and_then(|a| a.icon) {
            return Some(png);
        }
        let net = self.dir.join("net");
        let cached = net.join(format!("{source}-{pkg}.png"));
        if fresh(&cached, NET_TTL)
            && let Ok(b) = std::fs::read(&cached)
        {
            return Some(b);
        }
        let png = match source {
            "gplay" => self.play_icon(pkg).await,
            "fdroid" | "izzyondroid" => self.repo_icon(source, pkg).await,
            _ => None,
        }?;
        let _ = std::fs::create_dir_all(&net);
        let _ = std::fs::write(&cached, &png);
        Some(png)
    }

    async fn get_bytes(&self, url: &str) -> Option<Vec<u8>> {
        let resp = self
            .http
            .get(url)
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        resp.bytes().await.ok().map(|b| b.to_vec())
    }

    async fn play_icon(&self, pkg: &str) -> Option<Vec<u8>> {
        let page = self
            .get_bytes(&format!(
                "https://play.google.com/store/apps/details?id={pkg}&hl=en"
            ))
            .await?;
        let url = og_image(&String::from_utf8_lossy(&page))?;
        let sized = if url.contains('=') {
            url
        } else {
            format!("{url}=w{ICON_EDGE}")
        };
        to_icon_png(&self.get_bytes(&sized).await?)
    }

    async fn repo_icon(&self, source: &str, pkg: &str) -> Option<Vec<u8>> {
        let repo = match source {
            "fdroid" => "https://f-droid.org/repo",
            _ => "https://apt.izzysoft.de/fdroid/repo",
        };
        self.repo_icon_at(repo, source, pkg).await
    }

    /// The icon of `pkg` from the F-Droid repo at `repo` (index-v2); `cache`
    /// names its cached index file.
    async fn repo_icon_at(&self, repo: &str, cache: &str, pkg: &str) -> Option<Vec<u8>> {
        let index = self.dir.join("net").join(format!("index-{cache}.json"));
        if !fresh(&index, INDEX_TTL) {
            let bytes = self.get_bytes(&format!("{repo}/index-v2.json")).await?;
            std::fs::create_dir_all(index.parent()?).ok()?;
            std::fs::write(&index, bytes).ok()?;
        }
        let file = std::fs::File::open(&index).ok()?;
        let path = tokio::task::spawn_blocking({
            let pkg = pkg.to_owned();
            move || repo_icon_path(std::io::BufReader::new(file), &pkg)
        })
        .await
        .ok()??;
        to_icon_png(&self.get_bytes(&format!("{repo}{path}")).await?)
    }

    /// The last resorts, from what the config says about the app: the icon in
    /// its own F-Droid repo (a custom `fdroid_repo:`, or the repo of the locked
    /// download URL), then the avatar of the GitHub owner. Cached like the
    /// store icons.
    pub async fn icon_from_hints(&self, pkg: &str, hints: &IconHints) -> Option<Vec<u8>> {
        let net = self.dir.join("net");
        let cached = net.join(format!("hint-{pkg}.png"));
        if fresh(&cached, NET_TTL)
            && let Ok(b) = std::fs::read(&cached)
        {
            return Some(b);
        }
        let mut png = None;
        if let Some(repo) = hints.repo_url.as_deref() {
            png = self.repo_icon_at(repo, &cache_key(repo), pkg).await;
        }
        if png.is_none()
            && let Some(owner) = hints.github_owner()
        {
            png = self
                .get_bytes(&format!("https://github.com/{owner}.png?size=128"))
                .await
                .and_then(|b| to_icon_png(&b));
        }
        let png = png?;
        let _ = std::fs::create_dir_all(&net);
        let _ = std::fs::write(&cached, &png);
        Some(png)
    }
}

/// What the config and lock say about where an app comes from, for the icon.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IconHints {
    /// `owner/name` of the GitHub repo.
    pub github_repo: Option<String>,
    /// Base URL of the F-Droid repo (without `/index-v2.json`).
    pub repo_url: Option<String>,
}

impl IconHints {
    /// The GitHub owner, when it is a plausible login.
    pub fn github_owner(&self) -> Option<&str> {
        let owner = self.github_repo.as_deref()?.split('/').next()?;
        (!owner.is_empty()
            && owner
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.'))
        .then_some(owner)
    }
}

/// A file-name-safe key of a repo URL.
fn cache_key(url: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut h);
    format!("repo-{:016x}", h.finish())
}

fn fresh(path: &Path, ttl: Duration) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age < ttl)
}

/// Where declaroid's APK bundle is: `$DECLAROID_BUNDLE`, else
/// `~/.config/declaroid/bundle` (a directory, or a file whose first line is
/// the directory or flake installable), as declaroid resolves it.
fn bundle_ref() -> Option<String> {
    if let Some(v) = std::env::var_os("DECLAROID_BUNDLE").filter(|v| !v.is_empty()) {
        return Some(v.to_string_lossy().into_owned());
    }
    let cfg = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    let p = cfg.join("declaroid/bundle");
    if p.is_dir() {
        return Some(p.to_string_lossy().into_owned());
    }
    let text = std::fs::read_to_string(&p).ok()?;
    let first = text.lines().next()?.trim();
    (!first.is_empty()).then(|| first.to_owned())
}

/// The bundle directory for `reference`: itself when a directory, else built
/// as a flake installable (a cache hit once declaroid has built it).
async fn realise(reference: &str) -> Option<PathBuf> {
    let p = Path::new(reference);
    if p.is_dir() {
        return Some(p.to_path_buf());
    }
    if !reference.contains('#') {
        return None;
    }
    let out = tokio::time::timeout(
        Duration::from_secs(180),
        tokio::process::Command::new("nix")
            .args(["build", "--no-link", "--print-out-paths", reference])
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout)
        .lines()
        .last()?
        .trim()
        .to_owned();
    let path = PathBuf::from(line);
    path.is_dir().then_some(path)
}

/// The APK files of `pkg` in a bundle: `<pkg>.apk`, or the APKs of a
/// `<pkg>/` or `<pkg>-<versionCode>/` directory (a split install).
fn bundle_apks(dir: &Path, pkg: &str) -> Vec<PathBuf> {
    let flat = dir.join(format!("{pkg}.apk"));
    if flat.is_file() {
        return vec![flat];
    }
    let mut dirs = vec![dir.join(pkg)];
    if let Ok(rd) = std::fs::read_dir(dir) {
        let prefix = format!("{pkg}-");
        dirs.extend(
            rd.flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
                .map(|e| e.path()),
        );
    }
    let mut apks = Vec::new();
    for d in dirs.into_iter().filter(|d| d.is_dir()) {
        if let Ok(rd) = std::fs::read_dir(d) {
            apks.extend(
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == "apk")),
            );
        }
    }
    apks.sort();
    apks
}

/// Reads label and launcher icon from the APKs of `pkg`; the first one that has
/// an icon wins (splits carry no application element).
fn read_bundle_app(dir: &Path, pkg: &str) -> Option<BundleApp> {
    let apks = bundle_apks(dir, pkg);
    if apks.is_empty() {
        return None;
    }
    let mut label = None;
    for apk in apks {
        let Ok(mut f) = std::fs::File::open(&apk) else {
            continue;
        };
        let Ok(found) = inspect(&mut f, true) else {
            continue;
        };
        label = label.or(found.info.label.filter(|l| !l.is_empty()));
        if found.icon.is_some() {
            return Some(BundleApp {
                label,
                icon: found.icon,
            });
        }
    }
    Some(BundleApp { label, icon: None })
}

fn read_bundle_detail(dir: &Path, pkg: &str) -> Option<BundleDetail> {
    let apks = bundle_apks(dir, pkg);
    if apks.is_empty() {
        return None;
    }
    let mut out = BundleDetail::default();
    for apk in &apks {
        out.files.push(BundleFile {
            path: apk.to_string_lossy().into_owned(),
            name: apk
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            bytes: std::fs::metadata(apk).map(|m| m.len()).unwrap_or(0),
        });
        let Ok(mut f) = std::fs::File::open(apk) else {
            continue;
        };
        let Ok(found) = inspect(&mut f, false) else {
            continue;
        };
        // A split carries no label or version of its own worth showing.
        if found.info.split.is_none() && out.version_code.is_none() {
            out.label = found.info.label.filter(|l| !l.is_empty());
            out.version_name = found.info.version_name;
            out.version_code = found.info.version_code;
        }
    }
    Some(out)
}

/// The `og:image` URL of a Play store page.
pub fn og_image(html: &str) -> Option<String> {
    let mut rest = html;
    while let Some(at) = rest.find("<meta") {
        rest = &rest[at + 5..];
        let end = rest.find('>')?;
        let tag = &rest[..end];
        if tag.contains("property=\"og:image\"") || tag.contains("name=\"og:image\"") {
            let c = tag.find("content=\"")? + 9;
            let url = &tag[c..];
            let url = &url[..url.find('"')?];
            return Some(url.replace("&amp;", "&"));
        }
    }
    None
}

#[derive(Deserialize)]
struct RepoIndex {
    #[serde(default)]
    packages: HashMap<String, RepoPackage>,
}

#[derive(Deserialize)]
struct RepoPackage {
    #[serde(default)]
    metadata: RepoMetadata,
}

#[derive(Deserialize, Default)]
struct RepoMetadata {
    #[serde(default)]
    icon: HashMap<String, RepoFile>,
}

#[derive(Deserialize)]
struct RepoFile {
    name: String,
}

/// The icon path (relative to the repo) of `pkg` in an `index-v2.json`: the
/// `en-US` one, else the first locale by name.
pub fn repo_icon_path<R: std::io::Read>(index: R, pkg: &str) -> Option<String> {
    let idx: RepoIndex = serde_json::from_reader(index).ok()?;
    let icons = &idx.packages.get(pkg)?.metadata.icon;
    icons
        .get("en-US")
        .or_else(|| icons.iter().min_by_key(|(k, _)| *k).map(|(_, v)| v))
        .map(|f| f.name.clone())
}

/// Any image, as a PNG scaled down to the icon edge.
fn to_icon_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let img = image::load_from_memory(bytes).ok()?;
    let img = if img.width() > ICON_EDGE || img.height() > ICON_EDGE {
        img.resize(ICON_EDGE, ICON_EDGE, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(img.to_rgba8())
        .write_to(&mut out, ImageFormat::Png)
        .ok()?;
    Some(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apk::manifest::tests::apk;

    #[test]
    fn og_image_is_found_and_unescaped() {
        let html = r#"<html><head><meta property="og:title" content="X"><meta property="og:image" content="https://play-lh.googleusercontent.com/abc=s256&amp;x=1"></head>"#;
        assert_eq!(
            og_image(html).as_deref(),
            Some("https://play-lh.googleusercontent.com/abc=s256&x=1")
        );
        assert_eq!(
            og_image("<html><meta name=\"description\" content=\"d\">"),
            None
        );
    }

    #[test]
    fn repo_index_icon_prefers_en_us() {
        let json = r#"{"repo":{},"packages":{
            "org.a":{"metadata":{"icon":{"de":{"name":"/org.a/de/icon.png"},"en-US":{"name":"/org.a/en-US/icon.png"}}}},
            "org.b":{"metadata":{"icon":{"fr":{"name":"/org.b/fr/icon.png"}}}},
            "org.c":{"metadata":{}}}}"#;
        let at = |p: &str| repo_icon_path(json.as_bytes(), p);
        assert_eq!(at("org.a").as_deref(), Some("/org.a/en-US/icon.png"));
        assert_eq!(at("org.b").as_deref(), Some("/org.b/fr/icon.png"));
        assert_eq!(at("org.c"), None);
        assert_eq!(at("org.none"), None);
    }

    #[test]
    fn bundle_icon_and_label_come_from_the_apk() {
        let dir = std::env::temp_dir().join(format!("adbhub-icons-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("org.split")).unwrap();
        std::fs::write(
            dir.join("org.flat.apk"),
            apk("org.flat", None, (1, "1.0"), true),
        )
        .unwrap();
        std::fs::write(
            dir.join("org.split/base.apk"),
            apk("org.split", None, (2, "2.0"), true),
        )
        .unwrap();
        std::fs::write(
            dir.join("org.split/split_config.apk"),
            apk("org.split", Some("config.x"), (2, "2.0"), false),
        )
        .unwrap();

        let flat = read_bundle_app(&dir, "org.flat").unwrap();
        assert!(flat.icon.is_some_and(|i| i.starts_with(b"\x89PNG")));
        assert!(flat.label.is_some());
        let split = read_bundle_app(&dir, "org.split").unwrap();
        assert!(split.icon.is_some());
        assert!(read_bundle_app(&dir, "org.missing").is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
