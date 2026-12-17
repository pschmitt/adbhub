//! Which splits of an app to install on a device, the way bundletool and
//! split installers (SAI) do: the base APK, its feature splits and, of the
//! configuration splits, the one ABI that suits the device, the nearest
//! screen density and the device's languages.

use std::collections::BTreeMap;

use serde::Serialize;

use super::manifest::ApkInfo;

/// What of a device decides which splits fit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DeviceProfile {
    pub sdk: Option<u32>,
    /// `ro.product.cpu.abilist`, most preferred first.
    pub abis: Vec<String>,
    pub density: Option<u32>,
    /// Language codes (`de`, `en`), the user's first.
    pub locales: Vec<String>,
}

impl DeviceProfile {
    /// The shell script whose output [`DeviceProfile::parse`] reads.
    pub const SCRIPT: &'static str = "echo \"@@sdk=$(getprop ro.build.version.sdk)\"; \
echo \"@@abis=$(getprop ro.product.cpu.abilist)\"; \
echo \"@@abi=$(getprop ro.product.cpu.abi)\"; \
echo \"@@abi2=$(getprop ro.product.cpu.abi2)\"; \
echo \"@@wm=$(wm density 2>/dev/null | tr '\\n' ' ')\"; \
echo \"@@lcd=$(getprop ro.sf.lcd_density)\"; \
echo \"@@loc=$(getprop persist.sys.locale)\"; \
echo \"@@loc2=$(getprop ro.product.locale)\"; \
echo \"@@lang=$(getprop persist.sys.language)\"";

    pub fn parse(out: &str) -> Self {
        let get = |key: &str| -> &str {
            out.lines()
                .find_map(|l| l.strip_prefix("@@")?.strip_prefix(key)?.strip_prefix('='))
                .unwrap_or("")
                .trim()
        };
        let mut abis: Vec<String> = get("abis")
            .split(',')
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .map(str::to_owned)
            .collect();
        if abis.is_empty() {
            for k in ["abi", "abi2"] {
                let a = get(k);
                if !a.is_empty() && !abis.iter().any(|x| x == a) {
                    abis.push(a.to_owned());
                }
            }
        }
        // "Physical density: 420 Override density: 480": the override is in effect.
        let wm = get("wm");
        let density = wm
            .split("Override density:")
            .nth(1)
            .or_else(|| wm.split("Physical density:").nth(1))
            .and_then(|r| r.split_whitespace().next())
            .and_then(|n| n.parse().ok())
            .or_else(|| get("lcd").parse().ok());
        let mut locales: Vec<String> = Vec::new();
        for k in ["loc", "loc2", "lang"] {
            for tag in get(k).split(',') {
                let lang = tag
                    .split(['-', '_'])
                    .next()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if !lang.is_empty() && !locales.contains(&lang) {
                    locales.push(lang);
                }
            }
        }
        Self {
            sdk: get("sdk").parse().ok(),
            abis,
            density,
            locales,
        }
    }
}

/// How an APK sits in a bundle: bundletool's `splits/`, `standalones/` or
/// `universal.apk`, or loose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Variant {
    #[default]
    Splits,
    Standalone,
    Universal,
}

impl Variant {
    pub fn of_path(path: &str) -> Self {
        let lower = path.to_ascii_lowercase();
        if lower.starts_with("standalones/") {
            Self::Standalone
        } else if lower.rsplit('/').next() == Some("universal.apk") {
            Self::Universal
        } else {
            Self::Splits
        }
    }
}

/// One APK of an app, as the selection sees it.
#[derive(Debug, Clone)]
pub struct Candidate {
    /// Only the tests read it: the selection answers with positions.
    #[cfg(test)]
    pub name: String,
    pub variant: Variant,
    pub info: ApkInfo,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Axis {
    Abi(&'static str),
    Density(u32),
    Lang(String),
    Other,
}

const ABIS: [&str; 8] = [
    "armeabi-v7a",
    "arm64-v8a",
    "x86_64",
    "x86",
    "armeabi",
    "mips64",
    "mips",
    "riscv64",
];

/// What a configuration split's name (`config.arm64_v8a`, `config.xxhdpi`,
/// `config.de`) configures.
fn axis(split: &str) -> Axis {
    let tail = split
        .rsplit_once("config.")
        .map_or(split, |(_, t)| t)
        .to_ascii_lowercase();
    let dashed = tail.replace('_', "-");
    if let Some(a) = ABIS.iter().find(|a| **a == tail || **a == dashed) {
        return Axis::Abi(a);
    }
    let dpi = match tail.as_str() {
        "ldpi" => Some(120),
        "mdpi" => Some(160),
        "tvdpi" => Some(213),
        "hdpi" => Some(240),
        "xhdpi" => Some(320),
        "xxhdpi" => Some(480),
        "xxxhdpi" => Some(640),
        "nodpi" | "anydpi" => Some(0),
        t => t.strip_suffix("dpi").and_then(|n| n.parse().ok()),
    };
    if let Some(d) = dpi {
        return Axis::Density(d);
    }
    let lang = tail.split(['_', '-']).next().unwrap_or_default();
    if (2..=3).contains(&lang.len()) && lang.bytes().all(|b| b.is_ascii_lowercase()) {
        return Axis::Lang(lang.to_owned());
    }
    Axis::Other
}

fn is_config_split(i: &ApkInfo) -> bool {
    i.config_for_split.is_some()
        || i.split
            .as_deref()
            .is_some_and(|s| s.starts_with("config.") || s.contains(".config."))
}

/// The split a configuration split belongs to (`None`: the base).
fn target(i: &ApkInfo) -> Option<&str> {
    match i.config_for_split.as_deref() {
        Some("") | None => {
            // Without the attribute, `feature.config.xx` names its feature.
            i.split
                .as_deref()
                .and_then(|s| s.split_once(".config.").map(|(f, _)| f))
        }
        Some(t) => Some(t),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Selection {
    /// Indices into the candidates, in install order (base first).
    pub chosen: Vec<usize>,
    pub skipped: Vec<(usize, String)>,
    /// Why the app cannot be installed on this device.
    pub problems: Vec<String>,
}

fn abi_rank(abis: &[String], dev: &DeviceProfile) -> Option<usize> {
    if abis.is_empty() || dev.abis.is_empty() {
        return Some(0);
    }
    abis.iter()
        .filter_map(|a| dev.abis.iter().position(|d| d == a))
        .min()
}

pub fn select(cands: &[Candidate], dev: &DeviceProfile) -> Selection {
    let mut sel = Selection::default();
    let bases: Vec<usize> = (0..cands.len())
        .filter(|&i| cands[i].info.split.is_none())
        .collect();
    if bases.is_empty() {
        sel.problems
            .push("there is no base APK (only split APKs were given)".into());
        return sel;
    }
    // Several bases are alternatives (splits, standalones, universal): keep the
    // splits mode if there is one, then the best match for the device.
    let mut alts = bases.clone();
    alts.retain(|&i| {
        dev.sdk
            .zip(cands[i].info.min_sdk)
            .is_none_or(|(d, m)| m <= d)
    });
    if alts.is_empty() {
        alts = bases.clone();
    }
    if let Some(v) = [Variant::Splits, Variant::Standalone, Variant::Universal]
        .into_iter()
        .find(|v| alts.iter().any(|&i| cands[i].variant == *v))
    {
        alts.retain(|&i| cands[i].variant == v);
    }
    let usable: Vec<usize> = alts
        .iter()
        .copied()
        .filter(|&i| abi_rank(&cands[i].info.abis, dev).is_some())
        .collect();
    // A lone base APK is installed even if its native code does not match: the
    // device may still run it (translation), and the plan warns.
    let best = usable
        .iter()
        .min_by_key(|&&i| abi_rank(&cands[i].info.abis, dev))
        .or_else(|| (alts.len() == 1).then(|| &alts[0]));
    let Some(&base) = best else {
        sel.problems.push(format!(
            "has native code only for {}, the device runs {}",
            cands[alts[0]].info.abis.join(", "),
            dev.abis.join(", ")
        ));
        return sel;
    };
    for &i in &bases {
        if i != base {
            sel.skipped
                .push((i, "another variant of the base APK fits better".into()));
        }
    }
    sel.chosen.push(base);

    // Feature splits go in whole; configuration splits are chosen per target.
    let mut features: Vec<&str> = Vec::new();
    for (i, c) in cands.iter().enumerate() {
        if c.info.split.is_some() && !is_config_split(&c.info) {
            sel.chosen.push(i);
            if let Some(s) = c.info.split.as_deref() {
                features.push(s);
            }
        }
    }
    let mut groups: BTreeMap<Option<&str>, Vec<(usize, Axis)>> = BTreeMap::new();
    for (i, c) in cands.iter().enumerate() {
        if c.info.split.is_some() && is_config_split(&c.info) {
            let t = target(&c.info);
            groups
                .entry(t)
                .or_default()
                .push((i, axis(c.info.split.as_deref().unwrap_or_default())));
        }
    }
    for (t, members) in groups {
        if t.is_some_and(|f| !features.contains(&f)) {
            for (i, _) in &members {
                sel.skipped
                    .push((*i, "its feature split is not installed".into()));
            }
            continue;
        }
        pick_config(&members, dev, &mut sel);
    }
    sel.chosen
        .sort_by_key(|&i| (cands[i].info.split.is_some(), i));
    // A base with native code of its own does not need an ABI split.
    sel
}

fn pick_config(members: &[(usize, Axis)], dev: &DeviceProfile, sel: &mut Selection) {
    let take = |i: usize, sel: &mut Selection| sel.chosen.push(i);
    // ABI: the device's most preferred one that exists.
    let abi: Vec<&(usize, Axis)> = members
        .iter()
        .filter(|(_, a)| matches!(a, Axis::Abi(_)))
        .collect();
    if !abi.is_empty() {
        let best = abi
            .iter()
            .filter_map(|(i, a)| match a {
                Axis::Abi(n) => dev.abis.iter().position(|d| d == n).map(|r| (r, *i)),
                _ => None,
            })
            .min();
        match best {
            Some((_, i)) => take(i, sel),
            None if dev.abis.is_empty() => take(abi[0].0, sel),
            None => sel.problems.push(format!(
                "has native code for {}, the device runs {}",
                abi.iter()
                    .filter_map(|(_, a)| match a {
                        Axis::Abi(n) => Some(*n),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
                dev.abis.join(", ")
            )),
        }
        for (i, a) in &abi {
            if !sel.chosen.contains(i) && matches!(a, Axis::Abi(_)) {
                sel.skipped
                    .push((*i, "another ABI fits the device better".into()));
            }
        }
    }
    // Density: the nearest to the device's, the larger one on a tie.
    let dens: Vec<(usize, u32)> = members
        .iter()
        .filter_map(|(i, a)| match a {
            Axis::Density(d) => Some((*i, *d)),
            _ => None,
        })
        .collect();
    if !dens.is_empty() {
        let want = f64::from(dev.density.unwrap_or(480));
        let best = dens
            .iter()
            .min_by(|a, b| {
                let da = (f64::from(a.1.max(1)) / want).ln().abs();
                let db = (f64::from(b.1.max(1)) / want).ln().abs();
                da.total_cmp(&db).then(b.1.cmp(&a.1))
            })
            .map(|d| d.0);
        for (i, _) in &dens {
            if Some(*i) == best {
                take(*i, sel);
            } else {
                sel.skipped
                    .push((*i, "another screen density fits better".into()));
            }
        }
    }
    // Languages: the device's, else English; the app works without any.
    let langs: Vec<(usize, &str)> = members
        .iter()
        .filter_map(|(i, a)| match a {
            Axis::Lang(l) => Some((*i, l.as_str())),
            _ => None,
        })
        .collect();
    if !langs.is_empty() {
        let mut want: Vec<&str> = dev.locales.iter().map(String::as_str).collect();
        if !langs.iter().any(|(_, l)| want.contains(l)) {
            want = vec!["en"];
        }
        for (i, l) in &langs {
            if want.contains(l) {
                take(*i, sel);
            } else {
                sel.skipped
                    .push((*i, "not a language of the device".into()));
            }
        }
    }
    for (i, a) in members {
        if *a == Axis::Other {
            take(*i, sel);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(
        name: &str,
        split: Option<&str>,
        cfg: Option<&str>,
        abis: &[&str],
        v: Variant,
    ) -> Candidate {
        Candidate {
            name: name.into(),
            variant: v,
            info: ApkInfo {
                package: "p.q".into(),
                split: split.map(str::to_owned),
                config_for_split: cfg.map(str::to_owned),
                abis: abis.iter().map(|s| (*s).to_owned()).collect(),
                ..Default::default()
            },
        }
    }

    fn dev() -> DeviceProfile {
        DeviceProfile {
            sdk: Some(34),
            abis: vec!["arm64-v8a".into(), "armeabi-v7a".into()],
            density: Some(420),
            locales: vec!["de".into()],
        }
    }

    fn bundle() -> Vec<Candidate> {
        let s = Variant::Splits;
        vec![
            cand("base-master.apk", None, None, &[], s),
            cand(
                "base-armeabi_v7a.apk",
                Some("config.armeabi_v7a"),
                Some(""),
                &["armeabi-v7a"],
                s,
            ),
            cand(
                "base-arm64_v8a.apk",
                Some("config.arm64_v8a"),
                Some(""),
                &["arm64-v8a"],
                s,
            ),
            cand(
                "base-x86_64.apk",
                Some("config.x86_64"),
                Some(""),
                &["x86_64"],
                s,
            ),
            cand("base-hdpi.apk", Some("config.hdpi"), Some(""), &[], s),
            cand("base-xxhdpi.apk", Some("config.xxhdpi"), Some(""), &[], s),
            cand("base-xxxhdpi.apk", Some("config.xxxhdpi"), Some(""), &[], s),
            cand("base-de.apk", Some("config.de"), Some(""), &[], s),
            cand("base-en.apk", Some("config.en"), Some(""), &[], s),
            cand("base-fr.apk", Some("config.fr"), Some(""), &[], s),
        ]
    }

    fn names(c: &[Candidate], s: &Selection) -> Vec<String> {
        s.chosen.iter().map(|&i| c[i].name.clone()).collect()
    }

    #[test]
    fn picks_abi_density_and_language() {
        let c = bundle();
        let s = select(&c, &dev());
        assert!(s.problems.is_empty(), "{:?}", s.problems);
        // 420 dpi: xxhdpi (480) is nearer than hdpi (240) and xxxhdpi (640).
        assert_eq!(
            names(&c, &s),
            [
                "base-master.apk",
                "base-arm64_v8a.apk",
                "base-xxhdpi.apk",
                "base-de.apk"
            ]
        );
    }

    #[test]
    fn falls_back_to_english_and_the_second_abi() {
        let c = bundle();
        let d = DeviceProfile {
            abis: vec!["x86".into(), "armeabi-v7a".into()],
            locales: vec!["ja".into()],
            ..dev()
        };
        let s = select(&c, &d);
        let n = names(&c, &s);
        assert!(n.contains(&"base-armeabi_v7a.apk".to_owned()));
        assert!(n.contains(&"base-en.apk".to_owned()));
        assert!(!n.contains(&"base-de.apk".to_owned()));
    }

    #[test]
    fn no_matching_abi_is_a_problem() {
        let c = bundle();
        let d = DeviceProfile {
            abis: vec!["riscv64".into()],
            ..dev()
        };
        let s = select(&c, &d);
        assert!(
            s.problems.iter().any(|p| p.contains("native code")),
            "{:?}",
            s.problems
        );
    }

    #[test]
    fn needs_a_base() {
        let c = vec![cand(
            "x.apk",
            Some("config.de"),
            Some(""),
            &[],
            Variant::Splits,
        )];
        assert!(!select(&c, &dev()).problems.is_empty());
    }

    #[test]
    fn standalone_variants_choose_by_abi() {
        let v = Variant::Standalone;
        let c = vec![
            cand("a.apk", None, None, &["x86"], v),
            cand("b.apk", None, None, &["arm64-v8a"], v),
            cand("c.apk", None, None, &["armeabi-v7a"], v),
        ];
        let s = select(&c, &dev());
        assert_eq!(names(&c, &s), ["b.apk"]);
        assert_eq!(s.skipped.len(), 2);
    }

    #[test]
    fn prefers_splits_over_standalone_and_feature_splits_come_whole() {
        let c = vec![
            cand("s.apk", None, None, &[], Variant::Standalone),
            cand("base.apk", None, None, &[], Variant::Splits),
            cand("feat.apk", Some("feat"), None, &[], Variant::Splits),
            cand(
                "feat-de.apk",
                Some("feat.config.de"),
                None,
                &[],
                Variant::Splits,
            ),
            cand(
                "feat-fr.apk",
                Some("feat.config.fr"),
                None,
                &[],
                Variant::Splits,
            ),
            cand(
                "ghost-de.apk",
                Some("ghost.config.de"),
                Some("ghost"),
                &[],
                Variant::Splits,
            ),
        ];
        let s = select(&c, &dev());
        assert_eq!(names(&c, &s), ["base.apk", "feat.apk", "feat-de.apk"]);
    }

    #[test]
    fn axis_names() {
        assert_eq!(axis("config.arm64_v8a"), Axis::Abi("arm64-v8a"));
        assert_eq!(axis("split_config.x86"), Axis::Abi("x86"));
        assert_eq!(axis("config.xxhdpi"), Axis::Density(480));
        assert_eq!(axis("config.280dpi"), Axis::Density(280));
        assert_eq!(axis("config.pt_BR"), Axis::Lang("pt".into()));
        assert_eq!(axis("config.master"), Axis::Other);
    }

    #[test]
    fn variants_of_paths() {
        assert_eq!(Variant::of_path("splits/base-master.apk"), Variant::Splits);
        assert_eq!(
            Variant::of_path("standalones/standalone-x.apk"),
            Variant::Standalone
        );
        assert_eq!(Variant::of_path("universal.apk"), Variant::Universal);
    }

    #[test]
    fn parses_the_device_profile() {
        let out = "@@sdk=34\n@@abis=arm64-v8a,armeabi-v7a,armeabi\n@@abi=arm64-v8a\n@@abi2=\n\
@@wm=Physical density: 420 Override density: 480 \n@@lcd=420\n@@loc=de-DE\n@@loc2=en-US\n@@lang=de\n";
        let p = DeviceProfile::parse(out);
        assert_eq!(p.sdk, Some(34));
        assert_eq!(p.abis, ["arm64-v8a", "armeabi-v7a", "armeabi"]);
        assert_eq!(p.density, Some(480));
        assert_eq!(p.locales, ["de", "en"]);
        let old = DeviceProfile::parse(
            "@@sdk=19\n@@abis=\n@@abi=armeabi-v7a\n@@abi2=armeabi\n@@wm=\n@@lcd=240\n",
        );
        assert_eq!(old.abis, ["armeabi-v7a", "armeabi"]);
        assert_eq!(old.density, Some(240));
    }
}
