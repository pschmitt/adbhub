//! Resolving a DEVICE argument: exact id, then substring, then fuzzy subsequence.
//!
//! Mirrors the shell helper the author uses with plain `adb`, so `pixel`, `zen` or
//! `pxl11` find the same device on the command line, in the TUI and in completions.

use anyhow::{Result, bail};

use crate::adb::DeviceView;

/// The text a query can match: id, label, serials, model, product and codename.
fn fields<'a>(d: &'a DeviceView, local: Option<&'a str>) -> Vec<&'a str> {
    [
        Some(d.id.as_str()),
        Some(d.label.as_str()),
        d.serial.as_deref(),
        local,
        d.model.as_deref(),
        d.product.as_deref(),
        d.device.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether the characters of `query` appear in `hay` in order.
fn subsequence(query: &str, hay: &str) -> bool {
    let mut hay = hay.chars();
    query.chars().all(|q| hay.any(|h| h == q))
}

/// Which step matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Exact,
    Substring,
    Fuzzy,
}

/// Indexes of the devices matching `query` and the step that found them.
/// `locals` holds each device's serial on this host's adb server (may be empty).
/// An empty query matches everything (as `Substring`).
pub fn candidates(
    devices: &[DeviceView],
    locals: &[Option<String>],
    query: &str,
) -> (Vec<usize>, Step) {
    let local = |i: usize| locals.get(i).and_then(|l| l.as_deref());
    let (forced, query) = match query.strip_prefix('=') {
        Some(rest) => (true, rest),
        None => (false, query),
    };
    let exact: Vec<usize> = (0..devices.len())
        .filter(|&i| devices[i].id == query)
        .collect();
    if !exact.is_empty() || forced {
        return (exact, Step::Exact);
    }
    let q = query.to_lowercase();
    let sub: Vec<usize> = (0..devices.len())
        .filter(|&i| {
            fields(&devices[i], local(i))
                .iter()
                .any(|f| f.to_lowercase().contains(&q))
        })
        .collect();
    if !sub.is_empty() {
        return (sub, Step::Substring);
    }
    let q = squash(query);
    if q.is_empty() {
        return (Vec::new(), Step::Fuzzy);
    }
    let fuzzy = (0..devices.len())
        .filter(|&i| {
            fields(&devices[i], local(i))
                .iter()
                .any(|f| subsequence(&q, &squash(f)))
        })
        .collect();
    (fuzzy, Step::Fuzzy)
}

/// Online before offline, then a USB device of this host before tcp or relayed
/// ones, then by id.
fn preference(d: &DeviceView) -> (bool, bool, &str) {
    let local_usb = d.server.is_none() && d.transport.as_deref() == Some("usb");
    (!d.online, !local_usb, d.id.as_str())
}

/// The outcome of resolving a name.
#[derive(Debug, PartialEq, Eq)]
pub struct Picked {
    pub index: usize,
    /// The other matches (ids), when several matched.
    pub others: Vec<String>,
}

/// The device `query` names. Several matches: the preferred one, or an error with
/// `strict`. No match: an error that lists the devices.
pub fn resolve(
    devices: &[DeviceView],
    locals: &[Option<String>],
    query: &str,
    strict: bool,
) -> Result<Picked> {
    let (mut found, _) = candidates(devices, locals, query);
    if found.is_empty() {
        let ids: Vec<&str> = devices.iter().map(|d| d.id.as_str()).collect();
        bail!("No device matches: {query} (known: {})", ids.join(", "));
    }
    found.sort_by_key(|&i| preference(&devices[i]));
    let index = found[0];
    let others: Vec<String> = found[1..].iter().map(|&i| devices[i].id.clone()).collect();
    if strict && !others.is_empty() {
        bail!(
            "Multiple devices match '{query}': {}, {}",
            devices[index].id,
            others.join(", ")
        );
    }
    Ok(Picked { index, others })
}

/// No DEVICE argument: `ANDROID_SERIAL` as the query, else the only online device.
pub fn default_query(devices: &[DeviceView], android_serial: Option<&str>) -> Result<String> {
    if let Some(s) = android_serial.filter(|s| !s.is_empty()) {
        return Ok(s.to_owned());
    }
    let online: Vec<&DeviceView> = devices.iter().filter(|d| d.online).collect();
    match online.as_slice() {
        [one] => Ok(format!("={}", one.id)),
        [] => bail!("No device given and none is online"),
        many => bail!(
            "No device given; several are online: {}",
            many.iter()
                .map(|d| d.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(id: &str, label: &str, model: &str, codename: &str, product: &str) -> DeviceView {
        let mut d = crate::render::tests::view(id, "device", Some("usb"), None);
        d.label = label.to_owned();
        d.model = Some(model.to_owned());
        d.device = Some(codename.to_owned());
        d.product = Some(product.to_owned());
        d.serial = Some(format!("SER{id}"));
        d
    }

    fn fleet() -> Vec<DeviceView> {
        vec![
            dev("p11", "Pixel 11", "Pixel_11_Pro", "grizzly", "grizzly"),
            dev("px5", "Pixel 5", "Pixel_5", "redfin", "redfin"),
            dev("zf10", "Zenfone 10", "ASUS_AI2302", "AI2302", "WW_AI2302"),
            dev("mp4", "Mi Pad 4", "MI_PAD_4", "clover", "clover"),
        ]
    }

    fn ids(devices: &[DeviceView], q: &str) -> Vec<String> {
        let (found, _) = candidates(devices, &[], q);
        found.iter().map(|&i| devices[i].id.clone()).collect()
    }

    #[test]
    fn step_1_exact_id_wins_and_equals_forces_it() {
        let d = fleet();
        assert_eq!(candidates(&d, &[], "p11"), (vec![0], Step::Exact));
        // "px5" is an exact id even though "5" would match several.
        assert_eq!(ids(&d, "px5"), ["px5"]);
        assert_eq!(candidates(&d, &[], "=p11").1, Step::Exact);
        // Forced exact never falls back to substring.
        assert!(ids(&d, "=pixel").is_empty());
    }

    #[test]
    fn step_2_substring_over_id_label_serial_model_product_codename() {
        let d = fleet();
        assert_eq!(ids(&d, "pixel"), ["p11", "px5"]);
        assert_eq!(ids(&d, "zen"), ["zf10"]);
        assert_eq!(ids(&d, "grizzly"), ["p11"]);
        assert_eq!(ids(&d, "asus"), ["zf10"]);
        assert_eq!(ids(&d, "SERmp4"), ["mp4"]);
        assert_eq!(ids(&d, "REDFIN"), ["px5"]);
        // The serial on this host's adb server counts too.
        let locals = vec![None, None, None, Some("127.0.0.1:55558".to_owned())];
        assert_eq!(candidates(&d, &locals, "55558").0, [3]);
    }

    #[test]
    fn step_3_fuzzy_only_when_nothing_matched() {
        let d = fleet();
        assert_eq!(candidates(&d, &[], "pxl11"), (vec![0], Step::Fuzzy));
        assert_eq!(ids(&d, "mpd4"), ["mp4"]);
        // Non-alphanumerics are ignored on both sides.
        assert_eq!(ids(&d, "mi-pad_4"), ["mp4"]);
        assert!(ids(&d, "qqq").is_empty());
        // Substring hits do not widen to fuzzy ones.
        assert_eq!(ids(&d, "zf"), ["zf10"]);
    }

    #[test]
    fn step_4_results_zero_one_many() {
        let d = fleet();
        let err = resolve(&d, &[], "nope", false).unwrap_err().to_string();
        assert!(
            err.contains("No device matches: nope") && err.contains("p11, px5"),
            "{err}"
        );
        assert_eq!(resolve(&d, &[], "zen", false).unwrap().others.len(), 0);
        let picked = resolve(&d, &[], "pixel", false).unwrap();
        assert_eq!((picked.index, picked.others), (0, vec!["px5".to_owned()]));
        let err = resolve(&d, &[], "pixel", true).unwrap_err().to_string();
        assert!(err.contains("Multiple devices match 'pixel'"), "{err}");
        // Strict does not object to a single match.
        assert!(resolve(&d, &[], "zen", true).is_ok());
    }

    #[test]
    fn tie_break_online_then_local_usb_then_id() {
        let mut d = fleet();
        // px5 first by id order would lose to online p11? make p11 offline.
        d[0].online = false;
        assert_eq!(resolve(&d, &[], "pixel", false).unwrap().index, 1);
        // Both online: a local USB device beats a relayed tcp one.
        d[0].online = true;
        d[0].transport = Some("tcp".to_owned());
        d[0].server = Some("gk4".to_owned());
        assert_eq!(resolve(&d, &[], "pixel", false).unwrap().index, 1);
        // Equal: the first by id.
        d[0].transport = Some("usb".to_owned());
        d[0].server = None;
        let picked = resolve(&d, &[], "pixel", false).unwrap();
        assert_eq!(d[picked.index].id, "p11");
    }

    #[test]
    fn no_device_argument() {
        let mut d = fleet();
        assert_eq!(default_query(&d, Some("p11")).unwrap(), "p11");
        // Exactly one online: that one, by exact id.
        for x in d.iter_mut().skip(1) {
            x.online = false;
        }
        assert_eq!(default_query(&d, None).unwrap(), "=p11");
        d[1].online = true;
        let err = default_query(&d, None).unwrap_err().to_string();
        assert!(err.contains("p11, px5"), "{err}");
        for x in d.iter_mut() {
            x.online = false;
        }
        assert!(default_query(&d, None).is_err());
        assert!(default_query(&d, Some("")).is_err());
    }
}
