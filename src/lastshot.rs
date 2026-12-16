//! The last screenshot taken while a device's screen was on, kept on disk
//! (one small JPEG per device) so the dashboard can still show it, grayed
//! out, once the screen is off, and across hub restarts. The file's
//! modification time is the moment the picture was taken.

use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use sha2::{Digest, Sha256};

/// A stored picture is not rewritten more often than this.
const MIN_INTERVAL: Duration = Duration::from_secs(30);

fn file_for(cache_dir: &Path, id: &str) -> PathBuf {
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
    let tag: String = hash.iter().take(4).map(|b| format!("{b:02x}")).collect();
    cache_dir.join("lastshot").join(format!("{safe}-{tag}.jpg"))
}

/// Store `jpeg` as the last screen-on picture of `id`. Only call this for a
/// capture known to be taken with the screen on. Skipped when the stored
/// picture is younger than [`MIN_INTERVAL`].
pub fn save(cache_dir: &Path, id: &str, jpeg: &[u8]) -> std::io::Result<bool> {
    let path = file_for(cache_dir, id);
    if let Ok(age) = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .map(|t| t.elapsed().unwrap_or_default())
        && age < MIN_INTERVAL
    {
        return Ok(false);
    }
    write(cache_dir, id, jpeg)?;
    Ok(true)
}

fn write(cache_dir: &Path, id: &str, jpeg: &[u8]) -> std::io::Result<()> {
    let path = file_for(cache_dir, id);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, jpeg)?;
    std::fs::rename(&tmp, &path)
}

/// [`save`], but only for a capture taken while the screen was known to be on:
/// a screen-off (black) or unverified capture never replaces the stored one.
pub fn save_if_on(
    cache_dir: &Path,
    id: &str,
    screen_on: Option<bool>,
    jpeg: &[u8],
) -> std::io::Result<bool> {
    if screen_on != Some(true) {
        return Ok(false);
    }
    save(cache_dir, id, jpeg)
}

/// The "last will" before the hub disconnects a device: like [`save_if_on`]
/// but without the rewrite interval, so the final picture always lands.
pub fn save_final_if_on(
    cache_dir: &Path,
    id: &str,
    screen_on: Option<bool>,
    jpeg: &[u8],
) -> std::io::Result<bool> {
    if screen_on != Some(true) {
        return Ok(false);
    }
    write(cache_dir, id, jpeg)?;
    Ok(true)
}

/// The stored picture of `id` and when it was taken (Unix seconds).
pub fn load(cache_dir: &Path, id: &str) -> Option<(Vec<u8>, u64)> {
    let path = file_for(cache_dir, id);
    let bytes = std::fs::read(&path).ok()?;
    let at = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some((bytes, at))
}

/// `<device>-lastshot-<YYYYmmdd-HHMMSS>.jpg`: the time is when the picture was
/// taken (`at`, Unix seconds, local time), not when it is saved.
pub fn file_name(device: &str, at: u64) -> String {
    let when = i64::try_from(at)
        .ok()
        .and_then(|s| chrono::DateTime::from_timestamp(s, 0))
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y%m%d-%H%M%S")
                .to_string()
        })
        .unwrap_or_else(|| at.to_string());
    format!(
        "{}-lastshot-{when}.jpg",
        crate::screenshot::safe_name(device)
    )
}

/// The line the dashboard and the TUI put under a stored picture:
/// `Offline · last seen 5m ago` (or `Screen off · ...`).
pub fn caption(offline: bool, now: u64, at: u64) -> String {
    let state = if offline { "Offline" } else { "Screen off" };
    format!("{state} \u{b7} last seen {}", crate::render::ago(now, at))
}

/// The current Unix time in seconds.
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// What `adbhub lastshot --json` prints.
pub fn json(device: &str, at: u64, path: &Path) -> serde_json::Value {
    serde_json::json!({
        "device": device,
        "shot_at": at,
        "path": path.display().to_string(),
    })
}

/// Backdate the stored picture (tests only).
#[cfg(test)]
fn set_taken_at(cache_dir: &Path, id: &str, at: std::time::SystemTime) {
    let f = std::fs::File::options()
        .write(true)
        .open(file_for(cache_dir, id))
        .unwrap();
    f.set_modified(at).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("adbhub-lastshot-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn file_names_carry_the_shot_time_and_are_safe() {
        let n = file_name("my phone/x", 1_700_000_000);
        assert!(
            n.starts_with("my_phone_x-lastshot-") && n.ends_with(".jpg"),
            "{n}"
        );
        assert!(!n.contains('/') && !n.contains(' '));
        // The same time gives the same name; another time another one.
        assert_eq!(n, file_name("my phone/x", 1_700_000_000));
        assert_ne!(n, file_name("my phone/x", 1_700_003_600));
        // `YYYYmmdd-HHMMSS` between the marker and the extension.
        let stamp = n
            .trim_end_matches(".jpg")
            .rsplit("lastshot-")
            .next()
            .unwrap();
        assert_eq!(stamp.len(), 15, "{stamp}");
    }

    #[test]
    fn captions_name_the_state_and_the_age() {
        assert_eq!(
            caption(true, 1000 + 300, 1000),
            "Offline \u{b7} last seen 5m ago"
        );
        assert_eq!(
            caption(false, 1000 + 7200, 1000),
            "Screen off \u{b7} last seen 2h ago"
        );
    }

    #[test]
    fn json_has_device_time_and_path() {
        let v = json("p11", 42, Path::new("/tmp/p11.jpg"));
        assert_eq!(
            v,
            serde_json::json!({"device": "p11", "shot_at": 42, "path": "/tmp/p11.jpg"})
        );
    }

    #[test]
    fn stores_and_serves_with_timestamp_across_restart() {
        let d = dir("persist");
        assert!(load(&d, "dev:1").is_none());
        assert!(save(&d, "dev:1", b"jpeg-bytes").unwrap());
        // A "restart" is just a fresh read from disk: nothing is held in memory.
        let (bytes, at) = load(&d, "dev:1").unwrap();
        assert_eq!(bytes, b"jpeg-bytes");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(now.abs_diff(at) < 5);
        assert!(load(&d, "dev:2").is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn never_overwritten_by_a_screen_off_capture() {
        let d = dir("off");
        assert!(save_if_on(&d, "a", Some(true), b"real").unwrap());
        set_taken_at(&d, "a", SystemTime::now() - Duration::from_secs(120));
        assert!(!save_if_on(&d, "a", Some(false), b"black").unwrap());
        assert!(!save_if_on(&d, "a", None, b"black").unwrap());
        assert_eq!(load(&d, "a").unwrap().0, b"real");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn final_picture_ignores_the_interval_but_not_screen_off() {
        let d = dir("final");
        assert!(save(&d, "a", b"one").unwrap());
        assert!(!save_final_if_on(&d, "a", Some(false), b"black").unwrap());
        assert!(save_final_if_on(&d, "a", Some(true), b"last").unwrap());
        assert_eq!(load(&d, "a").unwrap().0, b"last");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn rewrites_only_after_the_interval_and_keeps_one_file() {
        let d = dir("interval");
        assert!(save(&d, "a", b"one").unwrap());
        assert!(!save(&d, "a", b"two").unwrap());
        assert_eq!(load(&d, "a").unwrap().0, b"one");
        set_taken_at(&d, "a", SystemTime::now() - Duration::from_secs(120));
        assert!(save(&d, "a", b"three").unwrap());
        assert_eq!(load(&d, "a").unwrap().0, b"three");
        assert_eq!(std::fs::read_dir(d.join("lastshot")).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }
}
