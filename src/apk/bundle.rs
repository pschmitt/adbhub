//! Reading what a file or a set of files holds to install: one APK, a split
//! bundle (`.apks` from bundletool, `.xapk`, `.apkm`; all are zip files of
//! APKs) or several loose split APKs of one app.
//!
//! APKs inside a bundle are never loaded into memory: a stored entry is read
//! in place, a deflated one is unpacked to a scratch file once (a zip needs
//! random access to be read, and `pm` needs the APK's exact size up front).

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::manifest::{ApkInfo, inspect};
use super::select::{Candidate, DeviceProfile, Selection, Variant, select};
use super::zipfile::{Entry, SubReader, ZipIndex};

/// Where the bytes of one file to send to the device are.
#[derive(Debug, Clone)]
pub enum Source {
    /// A whole file.
    File(PathBuf),
    /// A byte range of a file: a stored zip entry, read in place.
    Range { path: PathBuf, start: u64, len: u64 },
    /// A compressed zip entry, inflated while it is read.
    Entry {
        zip: PathBuf,
        index: Arc<ZipIndex>,
        entry: Entry,
    },
}

impl Source {
    pub fn open(&self) -> io::Result<Box<dyn Read + Send>> {
        match self {
            Self::File(p) => Ok(Box::new(File::open(p)?)),
            Self::Range { path, start, len } => {
                Ok(Box::new(SubReader::new(File::open(path)?, *start, *len)?))
            }
            Self::Entry { zip, index, entry } => index.open(File::open(zip)?, entry),
        }
    }
}

/// One APK of an app.
#[derive(Debug, Clone)]
pub struct Part {
    /// Its name in the bundle (or the file name).
    pub name: String,
    pub size: u64,
    pub source: Source,
    pub variant: Variant,
    pub info: ApkInfo,
}

/// An expansion file (OBB) that goes to `/sdcard/Android/obb/<package>/`.
#[derive(Debug, Clone)]
pub struct Obb {
    /// The absolute path on the device.
    pub dest: String,
    pub size: u64,
    pub source: Source,
}

/// What a package was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// One APK.
    Apk,
    /// Several loose APKs (a base and its splits).
    Splits,
    Apks,
    Xapk,
    Apkm,
    /// Some other zip of APKs.
    Bundle,
}

/// One installable app.
#[derive(Debug, Clone)]
pub struct Package {
    pub info: ApkInfo,
    pub icon: Option<Vec<u8>>,
    pub kind: Kind,
    pub parts: Vec<Part>,
    pub obbs: Vec<Obb>,
    /// Things in the bundle that are not installed (and why).
    pub notes: Vec<String>,
}

/// The parts to install on one device, and what to tell the user about them.
#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    /// Indices into [`Package::parts`], base first.
    pub chosen: Vec<usize>,
    pub skipped: Vec<(usize, String)>,
    pub problems: Vec<String>,
    pub warnings: Vec<String>,
    /// Bytes of the chosen APKs.
    pub bytes: u64,
}

impl Package {
    pub fn plan(&self, dev: &DeviceProfile) -> Plan {
        let cands: Vec<Candidate> = self
            .parts
            .iter()
            .map(|p| Candidate {
                #[cfg(test)]
                name: p.name.clone(),
                variant: p.variant,
                info: p.info.clone(),
            })
            .collect();
        let Selection {
            chosen,
            skipped,
            problems,
        } = select(&cands, dev);
        let mut warnings = Vec::new();
        if let (Some(min), Some(sdk)) = (self.info.min_sdk, dev.sdk)
            && min > sdk
        {
            warnings.push(format!(
                "needs Android API {min} or newer, the device runs API {sdk}"
            ));
        }
        // A single APK with native code that the device cannot run.
        if chosen.len() == 1
            && !self.info.abis.is_empty()
            && !dev.abis.is_empty()
            && !self.info.abis.iter().any(|a| dev.abis.contains(a))
        {
            warnings.push(format!(
                "has native code for {} only, the device runs {}",
                self.info.abis.join(", "),
                dev.abis.join(", ")
            ));
        }
        let bytes = chosen.iter().map(|&i| self.parts[i].size).sum();
        Plan {
            chosen,
            skipped,
            problems,
            warnings,
            bytes,
        }
    }
}

const MAX_NESTED_MANIFEST_SCAN: usize = 512;

fn display_kind(name: &str) -> Kind {
    let n = name.to_ascii_lowercase();
    if n.ends_with(".apks") {
        Kind::Apks
    } else if n.ends_with(".xapk") {
        Kind::Xapk
    } else if n.ends_with(".apkm") {
        Kind::Apkm
    } else {
        Kind::Bundle
    }
}

/// Entries of a bundle that hold APKs the device cannot or should not get.
fn ignored_apk(name: &str) -> Option<&'static str> {
    let l = name.to_ascii_lowercase();
    if l.starts_with("instant/") {
        Some("an instant-app variant")
    } else if l.starts_with("asset-slices/") {
        Some("an asset pack (only Play can install those)")
    } else {
        None
    }
}

/// Reads one APK, a bundle or a loose file at `path` (called `name` by the
/// user); unpacked scratch files go to `scratch`. This blocks: run it on a
/// blocking thread.
pub fn load(path: &Path, name: &str, scratch: &Path) -> Result<Vec<Package>> {
    let size = std::fs::metadata(path)?.len();
    let mut f = File::open(path).with_context(|| format!("opening {name}"))?;
    let index = match ZipIndex::read(&mut f) {
        Ok(i) => i,
        Err(e) => {
            if name.to_ascii_lowercase().ends_with(".apkm") {
                bail!(
                    "{name} is not a readable zip file ({e}); newer .apkm bundles can be encrypted: export it as .apk files with the APKMirror Installer"
                );
            }
            bail!("{name} is not an APK or a bundle ({e})");
        }
    };
    if index.encrypted() {
        bail!(
            "{name} is encrypted{}: unlock or export it as .apk files first",
            if name.to_ascii_lowercase().ends_with(".apkm") {
                " (newer .apkm bundles are)"
            } else {
                ""
            }
        );
    }
    if index.find("AndroidManifest.xml").is_some() {
        let got = inspect(&mut f, true).with_context(|| format!("reading {name}"))?;
        let part = Part {
            name: name.to_owned(),
            size,
            source: Source::File(path.to_owned()),
            variant: Variant::Splits,
            info: got.info.clone(),
        };
        return Ok(vec![Package {
            info: got.info,
            icon: got.icon,
            kind: Kind::Apk,
            parts: vec![part],
            obbs: Vec::new(),
            notes: Vec::new(),
        }]);
    }
    load_bundle(path, name, scratch, f, index)
}

fn load_bundle(
    path: &Path,
    name: &str,
    scratch: &Path,
    mut f: File,
    index: ZipIndex,
) -> Result<Vec<Package>> {
    let kind = display_kind(name);
    let index = Arc::new(index);
    let mut notes = Vec::new();
    let mut parts: Vec<Part> = Vec::new();
    let mut obb_entries: Vec<&Entry> = Vec::new();
    let apk_entries: Vec<&Entry> = index
        .entries
        .iter()
        .filter(|e| !e.is_dir() && e.name.to_ascii_lowercase().ends_with(".apk"))
        .collect();
    if apk_entries.is_empty() {
        bail!("{name} contains no APK files");
    }
    if apk_entries.len() > MAX_NESTED_MANIFEST_SCAN {
        bail!("{name} contains too many APK files ({})", apk_entries.len());
    }
    std::fs::create_dir_all(scratch)?;
    for (n, e) in apk_entries.iter().enumerate() {
        if let Some(why) = ignored_apk(&e.name) {
            notes.push(format!("{} is {why}: not installed", e.name));
            continue;
        }
        // A stored APK is read in place, a compressed one unpacked first.
        let (source, info) = match index.stored_range(&mut f, e)? {
            Some((start, len)) => {
                let mut sub = SubReader::new(File::open(path)?, start, len)?;
                let got = inspect(&mut sub, false)
                    .with_context(|| format!("reading {} in {name}", e.name))?;
                (
                    Source::Range {
                        path: path.to_owned(),
                        start,
                        len,
                    },
                    got.info,
                )
            }
            None => {
                let out = scratch.join(format!("{n}.apk"));
                let mut src = index.open(File::open(path)?, e)?;
                let mut dst = File::create(&out)?;
                io::copy(&mut src, &mut dst)
                    .with_context(|| format!("unpacking {} from {name}", e.name))?;
                let got = inspect(&mut File::open(&out)?, false)
                    .with_context(|| format!("reading {} in {name}", e.name))?;
                (Source::File(out), got.info)
            }
        };
        parts.push(Part {
            name: e.name.clone(),
            size: e.size,
            source,
            variant: Variant::of_path(&e.name),
            info,
        });
    }
    for e in &index.entries {
        if !e.is_dir() && e.name.to_ascii_lowercase().ends_with(".obb") {
            obb_entries.push(e);
        } else if !e.is_dir()
            && (e.name.starts_with("Android/data/") || e.name.starts_with("Android/media/"))
        {
            notes.push(format!("{} is app data: not copied", e.name));
        }
    }
    if parts.is_empty() {
        bail!("{name} contains no installable APK files");
    }
    let manifest_json = index
        .find("manifest.json")
        .and_then(|e| index.read_entry(&mut f, e, 4 * 1024 * 1024).ok())
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    let mut by_pkg: Vec<Package> = Vec::new();
    for part in parts {
        match by_pkg
            .iter_mut()
            .find(|p| p.info.package == part.info.package)
        {
            Some(p) => p.parts.push(part),
            None => by_pkg.push(Package {
                info: part.info.clone(),
                icon: None,
                kind,
                parts: vec![part],
                obbs: Vec::new(),
                notes: Vec::new(),
            }),
        }
    }
    for e in obb_entries {
        let source = match index.stored_range(&mut f, e)? {
            Some((start, len)) => Source::Range {
                path: path.to_owned(),
                start,
                len,
            },
            None => Source::Entry {
                zip: path.to_owned(),
                index: index.clone(),
                entry: e.clone(),
            },
        };
        let file = e.name.rsplit('/').next().unwrap_or(&e.name);
        let owner = obb_owner(&e.name, manifest_json.as_ref(), &by_pkg);
        let dest = match expansion_path(&e.name, manifest_json.as_ref()) {
            Some(p) => p,
            None => format!("/sdcard/Android/obb/{owner}/{file}"),
        };
        if let Some(p) = by_pkg.iter_mut().find(|p| p.info.package == owner) {
            p.obbs.push(Obb {
                dest,
                size: e.size,
                source,
            });
        }
    }
    for p in &mut by_pkg {
        p.notes.clone_from(&notes);
        p.pick_primary(path)?;
    }
    Ok(by_pkg)
}

/// A device path that stays under `/sdcard/Android/obb/` (no `..`, no odd bytes).
fn safe_obb_path(rel: &str) -> Option<String> {
    let rel = rel.trim_start_matches('/');
    let ok = rel.starts_with("Android/obb/")
        && !rel
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == "..")
        && rel
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/+".contains(&b));
    ok.then(|| format!("/sdcard/{rel}"))
}

fn expansion_path(entry: &str, manifest: Option<&serde_json::Value>) -> Option<String> {
    // The entry itself already sits at its device path.
    if let Some(p) = safe_obb_path(entry) {
        return Some(p);
    }
    let exps = manifest?.get("expansions")?.as_array()?;
    exps.iter().find_map(|x| {
        (x.get("file")?.as_str()? == entry)
            .then(|| safe_obb_path(x.get("install_path")?.as_str()?))
            .flatten()
    })
}

fn obb_owner(entry: &str, manifest: Option<&serde_json::Value>, pkgs: &[Package]) -> String {
    let from_path = entry
        .strip_prefix("Android/obb/")
        .and_then(|r| r.split('/').next());
    let from_manifest = manifest
        .and_then(|m| m.get("package_name"))
        .and_then(|v| v.as_str());
    from_path
        .or(from_manifest)
        .filter(|p| pkgs.iter().any(|k| k.info.package == *p))
        .map(str::to_owned)
        .or_else(|| pkgs.first().map(|p| p.info.package.clone()))
        .unwrap_or_default()
}

impl Package {
    /// Takes the app's name, version and icon from its main base APK.
    fn pick_primary(&mut self, path: &Path) -> Result<()> {
        let base = self
            .parts
            .iter()
            .filter(|p| p.info.split.is_none())
            .min_by_key(|p| p.variant)
            .or_else(|| self.parts.first());
        let Some(base) = base else { return Ok(()) };
        self.info = base.info.clone();
        self.icon = match &base.source {
            Source::File(p) => File::open(p)
                .ok()
                .and_then(|mut f| inspect(&mut f, true).ok())
                .and_then(|g| g.icon),
            Source::Range { start, len, .. } => SubReader::new(File::open(path)?, *start, *len)
                .ok()
                .and_then(|mut s| inspect(&mut s, true).ok())
                .and_then(|g| g.icon),
            Source::Entry { .. } => None,
        };
        Ok(())
    }
}

/// Merges the packages of several files (a base and its splits dropped
/// together) by package name.
pub fn merge(all: Vec<Package>) -> Vec<Package> {
    let mut out: Vec<Package> = Vec::new();
    for mut p in all {
        match out.iter_mut().find(|o| o.info.package == p.info.package) {
            Some(o) => {
                o.parts.append(&mut p.parts);
                o.obbs.append(&mut p.obbs);
                o.notes.append(&mut p.notes);
                if o.kind == Kind::Apk && p.kind == Kind::Apk {
                    o.kind = Kind::Splits;
                }
                // The base APK names the app.
                if o.info.split.is_some() && p.info.split.is_none() {
                    o.info = p.info;
                    o.icon = p.icon;
                }
            }
            None => out.push(p),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::manifest::tests::apk;
    use super::super::zipfile::tests::build;
    use super::*;

    struct Dir(PathBuf);
    impl Dir {
        fn new(tag: &str) -> Self {
            let d =
                std::env::temp_dir().join(format!("adbhub-bundle-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Self(d)
        }
        fn file(&self, name: &str, data: &[u8]) -> PathBuf {
            let p = self.0.join(name);
            std::fs::write(&p, data).unwrap();
            p
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn read_all(s: &Source) -> Vec<u8> {
        let mut v = Vec::new();
        s.open().unwrap().read_to_end(&mut v).unwrap();
        v
    }

    #[test]
    fn a_plain_apk() {
        let d = Dir::new("plain");
        let p = d.file("a.apk", &apk("com.x.app", None, (7, "0.7"), true));
        let pk = load(&p, "a.apk", &d.0.join("s")).unwrap();
        assert_eq!(pk.len(), 1);
        assert_eq!(pk[0].info.package, "com.x.app");
        assert_eq!(pk[0].kind, Kind::Apk);
        assert!(pk[0].icon.is_some());
        let plan = pk[0].plan(&DeviceProfile {
            sdk: Some(10),
            abis: vec!["riscv64".into()],
            ..Default::default()
        });
        // min SDK 21 on API 10, native code for arm64/x86_64 on riscv64.
        assert_eq!(plan.warnings.len(), 2, "{:?}", plan.warnings);
    }

    #[test]
    fn an_apks_bundle_with_stored_and_compressed_splits() {
        let d = Dir::new("apks");
        let base = apk("com.x.app", None, (5, "5.0"), true);
        let abi = apk("com.x.app", Some("config.arm64_v8a"), (5, "5.0"), false);
        let de = apk("com.x.app", Some("config.de"), (5, "5.0"), false);
        let fr = apk("com.x.app", Some("config.fr"), (5, "5.0"), false);
        let z = build(&[
            ("toc.pb", b"toc", false),
            ("splits/base-master.apk", &base, false),
            ("splits/base-arm64_v8a.apk", &abi, true),
            ("splits/base-de.apk", &de, false),
            ("splits/base-fr.apk", &fr, true),
            ("instant/inst.apk", &base, false),
        ]);
        let p = d.file("app.apks", &z);
        let pk = load(&p, "app.apks", &d.0.join("s")).unwrap();
        assert_eq!(pk.len(), 1);
        let k = &pk[0];
        assert_eq!(k.kind, Kind::Apks);
        assert_eq!(k.parts.len(), 4);
        assert!(k.icon.is_some());
        assert!(k.notes.iter().any(|n| n.contains("instant")));
        let plan = k.plan(&DeviceProfile {
            sdk: Some(34),
            abis: vec!["arm64-v8a".into()],
            density: Some(420),
            locales: vec!["de".into()],
        });
        assert!(plan.problems.is_empty(), "{:?}", plan.problems);
        let names: Vec<_> = plan
            .chosen
            .iter()
            .map(|&i| k.parts[i].name.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "splits/base-master.apk",
                "splits/base-arm64_v8a.apk",
                "splits/base-de.apk"
            ]
        );
        // The compressed split streams back as the original APK.
        assert_eq!(read_all(&k.parts[1].source), abi);
        assert_eq!(read_all(&k.parts[0].source), base);
        assert_eq!(k.parts[1].size, abi.len() as u64);
    }

    #[test]
    fn an_xapk_with_an_obb() {
        let d = Dir::new("xapk");
        let base = apk("com.game.x", None, (1, "1"), false);
        let z = build(&[
            ("manifest.json", br#"{"package_name":"com.game.x","expansions":[{"file":"main.1.com.game.x.obb","install_path":"Android/obb/com.game.x/main.1.com.game.x.obb"}]}"#, false),
            ("com.game.x.apk", &base, true),
            ("main.1.com.game.x.obb", b"OBBDATA", true),
            ("Android/obb/com.game.x/patch.2.com.game.x.obb", b"PATCH", false),
        ]);
        let p = d.file("g.xapk", &z);
        let pk = load(&p, "g.xapk", &d.0.join("s")).unwrap();
        let k = &pk[0];
        assert_eq!(k.kind, Kind::Xapk);
        assert_eq!(k.obbs.len(), 2);
        let main = k
            .obbs
            .iter()
            .find(|o| o.dest.ends_with("main.1.com.game.x.obb"))
            .unwrap();
        assert_eq!(
            main.dest,
            "/sdcard/Android/obb/com.game.x/main.1.com.game.x.obb"
        );
        assert_eq!(read_all(&main.source), b"OBBDATA");
        let patch = k.obbs.iter().find(|o| o.dest.contains("patch")).unwrap();
        assert_eq!(read_all(&patch.source), b"PATCH");
    }

    #[test]
    fn obb_paths_cannot_escape() {
        assert_eq!(
            safe_obb_path("Android/obb/a.b/x.obb").as_deref(),
            Some("/sdcard/Android/obb/a.b/x.obb")
        );
        assert_eq!(safe_obb_path("Android/obb/../../x"), None);
        assert_eq!(safe_obb_path("Android/obb/a b/x"), None);
        assert_eq!(safe_obb_path("sdcard/x"), None);
    }

    #[test]
    fn loose_splits_merge_by_package() {
        let d = Dir::new("loose");
        let a = load(
            &d.file("base.apk", &apk("com.x.app", None, (1, "1"), true)),
            "base.apk",
            &d.0.join("a"),
        )
        .unwrap();
        let b = load(
            &d.file(
                "de.apk",
                &apk("com.x.app", Some("config.de"), (1, "1"), false),
            ),
            "de.apk",
            &d.0.join("b"),
        )
        .unwrap();
        let c = load(
            &d.file("o.apk", &apk("org.other.app", None, (1, "1"), false)),
            "o.apk",
            &d.0.join("c"),
        )
        .unwrap();
        // The split arrives first: the base still names the app.
        let m = merge([b, a, c].concat());
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].info.package, "com.x.app");
        assert_eq!(m[0].info.split, None);
        assert_eq!(m[0].kind, Kind::Splits);
        assert_eq!(m[0].parts.len(), 2);
        assert!(m[0].icon.is_some());
    }

    #[test]
    fn encrypted_and_empty_bundles_are_explained() {
        let d = Dir::new("enc");
        let z = crate::apk::zipfile::tests::build_flags(&[("a.apk", b"x", false)], 1);
        let err = load(&d.file("e.apkm", &z), "e.apkm", &d.0.join("s"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("encrypted") && err.contains(".apkm"), "{err}");
        let err = load(
            &d.file("bad.apkm", b"garbage data here, not a zip file....."),
            "bad.apkm",
            &d.0.join("s"),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("encrypted"), "{err}");
        let z = build(&[("readme.txt", b"hi", false)]);
        let err = load(&d.file("n.zip", &z), "n.zip", &d.0.join("s"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("no APK"), "{err}");
    }
}
