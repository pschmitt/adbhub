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
