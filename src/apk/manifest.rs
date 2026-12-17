//! What an APK says about itself: package, version, label, SDK range,
//! permissions, native code and launcher icon, read from its
//! `AndroidManifest.xml` and `resources.arsc` without installing or even
//! unpacking it.

use std::io::{Cursor, Read, Seek};

use anyhow::{Context, Result, bail};
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use serde::Serialize;

use super::arsc::{Arsc, Config, DENSITY_ANY};
use super::axml::{self, Element, Value};
use super::zipfile::{Entry, ZipIndex};

const MANIFEST: &str = "AndroidManifest.xml";
const MAX_MANIFEST: u64 = 32 * 1024 * 1024;
const MAX_ARSC: u64 = 192 * 1024 * 1024;
const MAX_ICON_FILE: u64 = 16 * 1024 * 1024;
/// Icons are shown small: bigger ones are scaled down to this edge.
pub const ICON_EDGE: u32 = 192;
/// How far a `@reference` chain is followed.
const MAX_REF_DEPTH: usize = 6;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ApkInfo {
    pub package: String,
    pub version_name: Option<String>,
    pub version_code: Option<u64>,
    pub label: Option<String>,
    pub min_sdk: Option<u32>,
    pub target_sdk: Option<u32>,
    /// The ABIs of the native libraries (`lib/<abi>/`), empty for pure Java.
    pub abis: Vec<String>,
    pub permissions: Vec<String>,
    /// The `split` attribute: set for a split APK, absent for a base APK.
    pub split: Option<String>,
    /// `configForSplit`: set on a configuration split (resources for one ABI,
    /// density or language); the split it configures, empty for the base.
    pub config_for_split: Option<String>,
    pub feature_split: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Inspected {
    pub info: ApkInfo,
    /// The launcher icon as a PNG (at most [`ICON_EDGE`] square).
    pub icon: Option<Vec<u8>>,
}

fn int(v: Option<&Value>) -> Option<i64> {
    v.and_then(Value::as_int)
}

/// Reads the APK in `r`; `icon` also resolves and decodes the launcher icon.
pub fn inspect<R: Read + Seek>(r: &mut R, icon: bool) -> Result<Inspected> {
    let zip = ZipIndex::read(r).context("not an APK (not a zip file)")?;
    if zip.encrypted() {
        bail!("the APK is encrypted");
    }
    let entry = zip
        .find(MANIFEST)
        .context("not an APK (no AndroidManifest.xml)")?;
    let bytes = zip.read_entry(r, entry, MAX_MANIFEST)?;
    let root = axml::parse(&bytes).context("cannot read AndroidManifest.xml")?;
    if root.name != "manifest" {
        bail!("AndroidManifest.xml has no <manifest> element");
    }
    let package = root
        .attr("package")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
        .context("the manifest has no package name")?
        .to_owned();
    // Without the table, labels and icons given as references stay unresolved.
    let arsc = match zip.find("resources.arsc") {
        Some(e) => zip
            .read_entry(r, e, MAX_ARSC)
            .map_err(anyhow::Error::from)
            .and_then(Arsc::parse)
            .ok(),
        None => None,
    };
    let ctx = Ctx {
        arsc: arsc.as_ref(),
    };

    let app = root.child("application");
    let sdk = root.child("uses-sdk");
    let mut abis: Vec<String> = Vec::new();
    for e in &zip.entries {
        if let Some(rest) = e.name.strip_prefix("lib/")
            && let Some((abi, file)) = rest.split_once('/')
            && !file.is_empty()
            && !abis.iter().any(|a| a == abi)
        {
            abis.push(abi.to_owned());
        }
    }
    let code = int(root.attr("versionCode")).map(|c| c as u32 as u64);
    let major = int(root.attr("versionCodeMajor")).map(|c| c as u32 as u64);
    let info = ApkInfo {
        package,
        version_name: root.attr("versionName").and_then(|v| ctx.string(v)),
        version_code: code.map(|c| major.map_or(c, |m| (m << 32) | c)),
        label: app
            .and_then(|a| a.attr("label"))
            .and_then(|v| ctx.string(v))
            .or_else(|| launcher_label(app, &ctx)),
        min_sdk: int(sdk.and_then(|s| s.attr("minSdkVersion"))).and_then(|v| u32::try_from(v).ok()),
        target_sdk: int(sdk.and_then(|s| s.attr("targetSdkVersion")))
            .and_then(|v| u32::try_from(v).ok()),
        abis,
        permissions: root
            .children
            .iter()
            .filter(|c| c.name == "uses-permission" || c.name == "uses-permission-sdk-23")
            .filter_map(|c| c.attr("name").and_then(Value::as_str))
            .map(str::to_owned)
            .collect(),
        split: root
            .attr("split")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        config_for_split: root
            .attr("configForSplit")
            .and_then(Value::as_str)
            .map(str::to_owned),
        feature_split: root
            .attr("isFeatureSplit")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    };
    let icon = if icon {
        app.and_then(|a| {
            a.attr("icon")
                .or_else(|| a.attr("roundIcon"))
                .or_else(|| launcher_icon(a))
        })
        .and_then(|v| ctx.icon(v, &zip, r))
    } else {
        None
    };
    Ok(Inspected { info, icon })
}

/// The label of the launcher activity, for apps without an application label.
fn launcher_label(app: Option<&Element>, ctx: &Ctx) -> Option<String> {
    launcher(app?)
        .and_then(|a| a.attr("label"))
        .and_then(|v| ctx.string(v))
}

fn launcher_icon(app: &Element) -> Option<&Value> {
    launcher(app).and_then(|a| a.attr("icon"))
}

fn launcher(app: &Element) -> Option<&Element> {
    app.children
        .iter()
        .filter(|c| c.name == "activity" || c.name == "activity-alias")
        .find(|a| {
            a.children_named("intent-filter").any(|f| {
                f.children_named("category").any(|c| {
                    c.attr("name").and_then(Value::as_str)
                        == Some("android.intent.category.LAUNCHER")
                })
            })
        })
}

struct Ctx<'a> {
    arsc: Option<&'a Arsc>,
}

/// The configuration to take for text: unqualified first, then English.
fn text_rank(c: &Config) -> (bool, u8) {
    (
        c.other,
        match c.language.as_str() {
            "" => 0,
            "en" => 1,
            _ => 2,
        },
    )
}

impl Ctx<'_> {
    fn string(&self, v: &Value) -> Option<String> {
        self.string_at(v, 0)
    }

    fn string_at(&self, v: &Value, depth: usize) -> Option<String> {
        match v {
            Value::Str(s) => Some(s.clone()),
            Value::Int(n) => Some(n.to_string()),
            Value::Ref(id) if depth < MAX_REF_DEPTH => {
                let mut c = self.arsc?.candidates(*id);
                c.sort_by_key(|(cfg, _)| text_rank(cfg));
                c.iter().find_map(|(_, v)| self.string_at(v, depth + 1))
            }
            _ => None,
        }
    }

    /// The candidate files of a drawable: `(configuration, path)`.
    fn files(&self, v: &Value, depth: usize) -> Vec<(Config, String)> {
        match v {
            Value::Str(p) => vec![(Config::default(), p.clone())],
            Value::Ref(id) if depth < MAX_REF_DEPTH => self
                .arsc
                .map(|a| {
                    a.candidates(*id)
                        .into_iter()
                        .flat_map(|(cfg, v)| {
                            self.files(&v, depth + 1)
                                .into_iter()
                                .map(move |(_, p)| (cfg.clone(), p))
                        })
                        .collect()
                })
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// A colour given directly or through `@color/...`.
    fn color(&self, v: &Value, depth: usize) -> Option<u32> {
        match v {
            Value::Color(c) => Some(*c),
            Value::Ref(id) if depth < MAX_REF_DEPTH => self
                .arsc?
                .candidates(*id)
                .iter()
                .find_map(|(_, v)| self.color(v, depth + 1)),
            _ => None,
        }
    }

    fn icon<R: Read + Seek>(&self, v: &Value, zip: &ZipIndex, r: &mut R) -> Option<Vec<u8>> {
        let files = self.files(v, 0);
        // The designed legacy raster first: highest density wins.
        if let Some(img) = best_raster(&files, zip, r) {
            return png(&fit(img, ICON_EDGE));
        }
        // Only adaptive (or vector) icons: an adaptive one is composed from its layers.
        for (_, path) in files.iter().filter(|(_, p)| p.ends_with(".xml")) {
            if let Some(img) = self.adaptive(path, zip, r) {
                return png(&fit(img, ICON_EDGE));
            }
        }
        None
    }

    fn adaptive<R: Read + Seek>(
        &self,
        path: &str,
        zip: &ZipIndex,
        r: &mut R,
    ) -> Option<DynamicImage> {
        let bytes = zip.read_entry(r, zip.find(path)?, MAX_ICON_FILE).ok()?;
        let root = axml::parse(&bytes).ok()?;
        if root.name != "adaptive-icon" {
            return None;
        }
        let layer = |name: &str| -> Option<&Value> {
            let el = root.child(name)?;
            // `<foreground android:drawable=.../>` or a wrapper (`<inset>`, `<bitmap>`) inside.
            el.attr("drawable").or_else(|| {
                el.children
                    .iter()
                    .find_map(|c| c.attr("drawable").or_else(|| c.attr("src")))
            })
        };
        let fg_v = layer("foreground")?;
        let fg = best_raster(&self.files(fg_v, 0), zip, r)?;
        let (w, h) = (fg.width(), fg.height());
        let mut canvas = RgbaImage::new(w, h);
        if let Some(bg_v) = layer("background") {
            if let Some(c) = self.color(bg_v, 0) {
                let px = Rgba([(c >> 16) as u8, (c >> 8) as u8, c as u8, (c >> 24) as u8]);
                canvas.pixels_mut().for_each(|p| *p = px);
            } else if let Some(bg) = best_raster(&self.files(bg_v, 0), zip, r) {
                let bg = bg.resize_exact(w, h, image::imageops::FilterType::Triangle);
                image::imageops::overlay(&mut canvas, &bg.to_rgba8(), 0, 0);
            }
        }
        image::imageops::overlay(&mut canvas, &fg.to_rgba8(), 0, 0);
        // The layers are 108 dp, of which the middle 72 dp are visible.
        let (cw, ch) = (w * 2 / 3, h * 2 / 3);
        Some(DynamicImage::ImageRgba8(
            image::imageops::crop_imm(&canvas, (w - cw) / 2, (h - ch) / 2, cw, ch).to_image(),
        ))
    }
}

fn is_raster(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    [".png", ".webp", ".jpg", ".jpeg"]
        .iter()
        .any(|e| p.ends_with(e))
}

/// The raster among `files` with the highest density (no extra qualifiers first).
fn best_raster<R: Read + Seek>(
    files: &[(Config, String)],
    zip: &ZipIndex,
    r: &mut R,
) -> Option<DynamicImage> {
    let mut rasters: Vec<&(Config, String)> = files
        .iter()
        .filter(|(c, p)| is_raster(p) && c.density != DENSITY_ANY)
        .collect();
    rasters.sort_by_key(|(c, _)| (c.other, std::cmp::Reverse(c.dpi())));
    rasters.iter().find_map(|(_, path)| {
        let e: &Entry = zip.find(path)?;
        let bytes = zip.read_entry(r, e, MAX_ICON_FILE).ok()?;
        image::load_from_memory(&bytes).ok()
    })
}

fn fit(img: DynamicImage, edge: u32) -> DynamicImage {
    if img.width() > edge || img.height() > edge {
        img.resize(edge, edge, image::imageops::FilterType::Triangle)
    } else {
        img
    }
}

fn png(img: &DynamicImage) -> Option<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

#[cfg(test)]
pub mod tests {
    use super::super::arsc::tests as arsc_t;
    use super::super::axml::tests::{Node, document};
    use super::super::zipfile::tests::build;
    use super::*;

    /// A tiny PNG of one colour.
    pub fn png_of(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, Rgba(rgba));
        png(&DynamicImage::ImageRgba8(img)).unwrap()
    }

    const NS: u32 = 0;

    /// An APK with a manifest, a table (label by reference, two icon
    /// densities) and native code for two ABIs. Strings of the manifest:
    /// 0 NS, 1 manifest, 2 package, 3 versionName, 4 versionCode, 5 application,
    /// 6 label, 7 icon, 8 uses-sdk, 9 minSdkVersion, 10 targetSdkVersion,
    /// 11 uses-permission, 12 name, 13 android.permission.CAMERA, 14 split.
    pub fn apk(
        package: &str,
        split: Option<&str>,
        version: (u32, &str),
        with_icon: bool,
    ) -> Vec<u8> {
        let mut strings = vec![
            axml::ANDROID_NS,
            "manifest",
            "package",
            "versionName",
            "versionCode",
            "application",
            "label",
            "icon",
            "uses-sdk",
            "minSdkVersion",
            "targetSdkVersion",
            "uses-permission",
            "name",
            "android.permission.CAMERA",
            "split",
        ];
        strings.push(package);
        strings.push(version.1);
        if let Some(s) = split {
            strings.push(s);
        }
        let pkg_idx = 15u32;
        let vname_idx = 16u32;
        let split_idx = 17u32;
        let mut attrs = vec![
            (2, u32::MAX, (0x03, pkg_idx, pkg_idx)),
            (3, NS, (0x03, vname_idx, vname_idx)),
            (4, NS, (0x10, version.0, u32::MAX)),
        ];
        if split.is_some() {
            attrs.push((14, u32::MAX, (0x03, split_idx, split_idx)));
        }
        let app = Node {
            name: 5,
            // label -> @string 0x7f010000, icon -> @mipmap 0x7f020000
            attrs: if with_icon {
                vec![
                    (6, NS, (0x01, 0x7f01_0000, u32::MAX)),
                    (7, NS, (0x01, 0x7f02_0000, u32::MAX)),
                ]
            } else {
                vec![(6, NS, (0x01, 0x7f01_0000, u32::MAX))]
            },
            children: vec![],
        };
        let root = Node {
            name: 1,
            attrs,
            children: vec![
                Node {
                    name: 8,
                    attrs: vec![
                        (9, NS, (0x10, 21, u32::MAX)),
                        (10, NS, (0x10, 34, u32::MAX)),
                    ],
                    children: vec![],
                },
                Node {
                    name: 11,
                    attrs: vec![(12, NS, (0x03, 13, 13))],
                    children: vec![],
                },
                app,
            ],
        };
        let manifest = document(&strings, &root);
        let table = arsc_t::table(
            &[
                "My App",
                "Meine App",
                "res/mipmap-mdpi/ic.png",
                "res/mipmap-xxhdpi/ic.png",
            ],
            &[
                (1, 0, 0, "", 0x03, 0),
                (1, 0, 0, "de", 0x03, 1),
                (2, 0, 160, "", 0x03, 2),
                (2, 0, 480, "", 0x03, 3),
            ],
        );
        let small = png_of(48, 48, [255, 0, 0, 255]);
        let big = png_of(144, 144, [0, 255, 0, 255]);
        build(&[
            ("AndroidManifest.xml", &manifest, true),
            ("resources.arsc", &table, false),
            ("res/mipmap-mdpi/ic.png", &small, false),
            ("res/mipmap-xxhdpi/ic.png", &big, false),
            ("lib/arm64-v8a/libx.so", b"x", false),
            ("lib/x86_64/libx.so", b"x", false),
            ("classes.dex", b"dex", true),
        ])
    }

    #[test]
    fn reads_the_manifest_and_resources() {
        let mut cur = Cursor::new(apk("com.example.app", None, (42, "1.2.3"), true));
        let got = inspect(&mut cur, true).unwrap();
        let i = &got.info;
        assert_eq!(i.package, "com.example.app");
        assert_eq!(i.version_name.as_deref(), Some("1.2.3"));
        assert_eq!(i.version_code, Some(42));
        assert_eq!(i.label.as_deref(), Some("My App"));
        assert_eq!((i.min_sdk, i.target_sdk), (Some(21), Some(34)));
        assert_eq!(i.abis, ["arm64-v8a", "x86_64"]);
        assert_eq!(i.permissions, ["android.permission.CAMERA"]);
        assert_eq!(i.split, None);
        let icon = image::load_from_memory(&got.icon.unwrap())
            .unwrap()
            .to_rgba8();
        // The xxhdpi (green) icon, not the mdpi one.
        assert_eq!(icon.get_pixel(1, 1).0, [0, 255, 0, 255]);
        assert_eq!(icon.width(), 144);
    }

    #[test]
    fn split_attribute_and_no_icon() {
        let mut cur = Cursor::new(apk(
            "com.example.app",
            Some("config.arm64_v8a"),
            (1, "1"),
            false,
        ));
        let got = inspect(&mut cur, true).unwrap();
        assert_eq!(got.info.split.as_deref(), Some("config.arm64_v8a"));
        assert!(got.icon.is_none());
    }

    #[test]
    fn not_an_apk() {
        assert!(inspect(&mut Cursor::new(b"hello".to_vec()), false).is_err());
        let z = build(&[("x.txt", b"x", false)]);
        let err = inspect(&mut Cursor::new(z), false).unwrap_err().to_string();
        assert!(err.contains("AndroidManifest"), "{err}");
        let z = build(&[("AndroidManifest.xml", b"not xml", false)]);
        assert!(inspect(&mut Cursor::new(z), false).is_err());
    }
}
