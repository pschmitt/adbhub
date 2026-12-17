//! The hub's spool for uploaded APKs and bundles. A zip cannot be read
//! from a stream (its directory is at the end), so an upload is written to a
//! file under the cache directory, read once to see what it holds, and kept
//! until it is installed, discarded or too old. Every path removes the files:
//! the guard of a half-written upload, the drop of a staged one, the age
//! limit, and a wipe of the whole spool at startup.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use tokio::io::AsyncWriteExt;

use super::bundle::{Package, load, merge};

/// How long an upload waits for its install.
pub const KEEP_FOR: Duration = Duration::from_secs(30 * 60);
/// Uploads waiting at once.
pub const MAX_STAGED: usize = 8;
/// Free space kept beyond twice the upload (room to unpack compressed splits).
const SPARE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum StageError {
    /// Too many uploads wait; install or discard one.
    Busy(String),
    /// The disk cannot take it.
    Space(String),
    /// The upload broke off or does not match its announced size.
    Upload(String),
    /// What arrived is not an APK or bundle.
    Invalid(String),
    Io(String),
}

impl std::fmt::Display for StageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::Busy(m) | Self::Space(m) | Self::Upload(m) | Self::Invalid(m) | Self::Io(m)) =
            self;
        f.write_str(m)
    }
}

/// An upload that has been read. Dropping it deletes its files.
#[derive(Debug)]
pub struct Staged {
    pub token: String,
    pub name: String,
    pub bytes: u64,
    pub packages: Vec<Package>,
    dir: PathBuf,
    created: Instant,
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Deletes a directory unless disarmed: covers errors and a dropped request.
struct Guard(Option<PathBuf>);

impl Guard {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(d) = self.0.take() {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

pub struct Stage {
    root: PathBuf,
    items: Mutex<HashMap<String, Arc<Staged>>>,
}

/// `$XDG_CACHE_HOME/adbhub` (else `~/.cache/adbhub`): scratch space for the
/// commands that read files on this machine.
pub fn user_cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("adbhub")
}

/// Free bytes on the file system of `dir`, from `df`; `None` if unknown.
pub fn free_bytes(dir: &Path) -> Option<u64> {
    let out = std::process::Command::new("df")
        .args(["-Pk"])
        .arg(dir)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let kb: u64 = text
        .lines()
        .nth(1)?
        .split_whitespace()
        .nth(3)?
        .parse()
        .ok()?;
    Some(kb * 1024)
}

impl Stage {
    /// A spool under `root`; whatever a previous run left there is removed.
    pub fn new(root: PathBuf) -> Self {
        let _ = std::fs::remove_dir_all(&root);
        Self {
            root,
            items: Mutex::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Staged>>> {
        self.items.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Drops the uploads that are too old.
    pub fn sweep(&self) {
        let now = Instant::now();
        self.lock()
            .retain(|_, s| now.duration_since(s.created) < KEEP_FOR);
    }

    pub fn get(&self, token: &str) -> Option<Arc<Staged>> {
        self.sweep();
        self.lock().get(token).cloned()
    }

    pub fn discard(&self, token: &str) -> bool {
        self.lock().remove(token).is_some()
    }

    fn len(&self) -> usize {
        self.lock().len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Writes `body` (`size` bytes) to the spool and reads what it holds.
    pub async fn put<S>(
        &self,
        name: &str,
        size: u64,
        mut body: S,
    ) -> Result<Arc<Staged>, StageError>
    where
        S: Stream<Item = std::io::Result<Bytes>> + Unpin,
    {
        self.sweep();
        if self.len() >= MAX_STAGED {
            return Err(StageError::Busy(format!(
                "{MAX_STAGED} uploads are waiting for their install: finish or cancel one first"
            )));
        }
        let io = |e: std::io::Error| StageError::Io(e.to_string());
        tokio::fs::create_dir_all(&self.root).await.map_err(io)?;
        if let Some(free) = free_bytes(&self.root)
            && free < size.saturating_mul(2).saturating_add(SPARE_BYTES)
        {
            return Err(StageError::Space(format!(
                "not enough disk space on the hub for a {} MiB upload ({} MiB free)",
                size.div_ceil(1024 * 1024),
                free / (1024 * 1024)
            )));
        }
        let token = hex(&rand::random::<[u8; 16]>());
        let dir = self.root.join(&token);
        let mut guard = Guard(Some(dir.clone()));
        tokio::fs::create_dir_all(&dir).await.map_err(io)?;
        let file_path = dir.join("upload.bin");
        let mut file = tokio::fs::File::create(&file_path).await.map_err(io)?;
        let mut got = 0u64;
        while let Some(chunk) = body.next().await {
            let chunk =
                chunk.map_err(|e| StageError::Upload(format!("upload interrupted: {e}")))?;
            got += chunk.len() as u64;
            if got > size {
                return Err(StageError::Upload(
                    "the upload is larger than its announced size".into(),
                ));
            }
            file.write_all(&chunk).await.map_err(io)?;
        }
        file.flush().await.map_err(io)?;
        drop(file);
        if got != size {
            return Err(StageError::Upload(format!(
                "upload ended after {got} of {size} bytes"
            )));
        }
        let (path, label, scratch) = (file_path, name.to_owned(), dir.join("unpacked"));
        let packages = tokio::task::spawn_blocking(move || {
            let loaded = load(&path, &label, &scratch)?;
            Ok::<_, anyhow::Error>(merge(loaded))
        })
        .await
        .map_err(|e| StageError::Io(e.to_string()))?
        .map_err(|e| StageError::Invalid(format!("{e:#}")))?;
        guard.disarm();
        let staged = Arc::new(Staged {
            token: token.clone(),
            name: name.to_owned(),
            bytes: size,
            packages,
            dir,
            created: Instant::now(),
        });
        self.lock().insert(token, staged.clone());
        Ok(staged)
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::super::manifest::tests::apk;
    use super::*;

    fn root(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("adbhub-stage-{tag}-{}", std::process::id()))
    }

    fn body(data: Vec<u8>) -> impl Stream<Item = std::io::Result<Bytes>> + Unpin {
        futures_util::stream::iter(
            data.chunks(7)
                .map(|c| Ok(Bytes::copy_from_slice(c)))
                .collect::<Vec<_>>(),
        )
    }

    fn files_in(dir: &Path) -> usize {
        std::fs::read_dir(dir).map_or(0, |d| d.count())
    }

    #[tokio::test]
    async fn stages_reads_and_cleans_up() {
        let r = root("ok");
        let stage = Stage::new(r.clone());
        let data = apk("com.x.app", None, (3, "3.0"), true);
        let s = stage
            .put("a.apk", data.len() as u64, body(data))
            .await
            .unwrap();
        assert_eq!(s.packages[0].info.package, "com.x.app");
        assert!(stage.get(&s.token).is_some());
        assert_eq!(files_in(&r), 1);
        let token = s.token.clone();
        drop(s);
        assert!(stage.discard(&token));
        assert!(stage.get(&token).is_none());
        assert_eq!(
            files_in(&r),
            0,
            "the spool files are deleted with the upload"
        );
        let _ = std::fs::remove_dir_all(&r);
    }

    #[tokio::test]
    async fn failures_leave_nothing_behind() {
        let r = root("bad");
        let stage = Stage::new(r.clone());
        // Not an APK.
        let e = stage
            .put("x.apk", 5, body(b"hello".to_vec()))
            .await
            .unwrap_err();
        assert!(matches!(e, StageError::Invalid(_)), "{e}");
        // Shorter and longer than announced.
        let e = stage
            .put("x.apk", 10, body(b"hello".to_vec()))
            .await
            .unwrap_err();
        assert!(e.to_string().contains("5 of 10"), "{e}");
        let e = stage
            .put("x.apk", 2, body(b"hello".to_vec()))
            .await
            .unwrap_err();
        assert!(e.to_string().contains("larger"), "{e}");
        // A broken connection.
        let broken = futures_util::stream::iter(vec![
            Ok(Bytes::from_static(b"abc")),
            Err(std::io::Error::other("reset")),
        ]);
        assert!(matches!(
            stage.put("x.apk", 9, broken).await,
            Err(StageError::Upload(_))
        ));
        assert_eq!(files_in(&r), 0);
        assert!(stage.is_empty());
        let _ = std::fs::remove_dir_all(&r);
    }

    #[tokio::test]
    async fn a_dropped_request_cleans_up() {
        let r = root("drop");
        let stage = Stage::new(r.clone());
        // A body that never ends: the handler future is dropped, as when the client goes.
        let pending = futures_util::stream::pending::<std::io::Result<Bytes>>();
        let res =
            tokio::time::timeout(Duration::from_millis(100), stage.put("x.apk", 9, pending)).await;
        assert!(res.is_err());
        assert_eq!(files_in(&r), 0);
        let _ = std::fs::remove_dir_all(&r);
    }

    #[tokio::test]
    async fn limits_waiting_uploads_and_old_ones_expire() {
        let r = root("lim");
        let stage = Stage::new(r.clone());
        let data = apk("com.x.app", None, (1, "1"), false);
        for _ in 0..MAX_STAGED {
            stage
                .put("a.apk", data.len() as u64, body(data.clone()))
                .await
                .unwrap();
        }
        let e = stage
            .put("a.apk", data.len() as u64, body(data.clone()))
            .await
            .unwrap_err();
        assert!(matches!(e, StageError::Busy(_)));
        // Age them all out.
        for s in stage.lock().values_mut() {
            Arc::get_mut(s).unwrap().created = Instant::now() - KEEP_FOR - Duration::from_secs(1);
        }
        stage.sweep();
        assert!(stage.is_empty());
        assert_eq!(files_in(&r), 0);
        let _ = std::fs::remove_dir_all(&r);
    }

    #[tokio::test]
    async fn refuses_when_the_disk_is_too_small() {
        let r = root("space");
        let stage = Stage::new(r.clone());
        let e = stage
            .put("a.apk", u64::MAX / 4, body(vec![]))
            .await
            .unwrap_err();
        // With `df` missing the check is skipped and the length mismatch shows instead.
        assert!(
            matches!(e, StageError::Space(_) | StageError::Upload(_)),
            "{e}"
        );
        assert_eq!(files_in(&r), 0);
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn startup_wipes_leftovers() {
        let r = root("wipe");
        std::fs::create_dir_all(r.join("old")).unwrap();
        std::fs::write(r.join("old/upload.bin"), b"x").unwrap();
        let _stage = Stage::new(r.clone());
        assert_eq!(files_in(&r), 0);
    }
}
