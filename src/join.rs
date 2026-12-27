//! Phones that joined the hub with the helper app (see `docs/join.md`).
//!
//! A signed-in user creates a one-time code; the helper redeems it for a
//! credential of its own and keeps a control WebSocket open. The hub gives
//! every joined phone a loopback port: a connection to it makes the hub send
//! `OPEN <id> <target>` on the control connection, the phone dials a data
//! WebSocket and relays it to its own adbd (`adb`) or pairing port (`pair`).
//!
//! Only hashes of codes and credentials are kept. A joined phone reports its own
//! name and model, so neither may tie it to a configured device: that takes the
//! device chosen when the code was created ([`Joined::device`]). Otherwise a
//! guest's phone could pose as a configured one and be sent its unlock PIN.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::DuplexStream;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot, watch};
use tracing::{debug, info, warn};

use crate::adb::AdbClient;

/// How long a join code can be redeemed.
pub const CODE_TTL: Duration = Duration::from_secs(600);
/// Longest wait for the phone's data connection after an `OPEN`.
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest `adb pair` with a joined phone.
const PAIR_TIMEOUT: Duration = Duration::from_secs(30);
/// Open codes at a time.
const MAX_CODES: usize = 32;
/// Wrong codes and credentials, over all clients, before attempts are refused
/// for the rest of the window. Behind a reverse proxy every client has the same
/// address, so this is global; codes and credentials have at least 80 bits, the
/// limit only keeps the noise down.
const MAX_FAILURES: u32 = 60;
const FAILURE_WINDOW: Duration = Duration::from_secs(60);
const MAX_NAME: usize = 64;

/// What a data connection is relayed to on the phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Adb,
    Pair,
}

impl Target {
    fn as_str(self) -> &'static str {
        match self {
            Self::Adb => "adb",
            Self::Pair => "pair",
        }
    }
}

/// A joined phone, as stored.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Joined {
    id: String,
    name: String,
    #[serde(default)]
    model: String,
    /// The configured device this phone is, chosen by whoever made the code.
    #[serde(default)]
    device: Option<String>,
    token_sha256: String,
    joined: u64,
    #[serde(default)]
    last_seen: Option<u64>,
    /// Its loopback port, kept over restarts so its adb serial stays the same.
    #[serde(default)]
    port: u16,
}

/// A joined phone, as the API lists it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JoinedView {
    pub id: String,
    pub name: String,
    pub model: String,
    pub device: Option<String>,
    pub joined: u64,
    pub last_seen: Option<u64>,
    pub connected: bool,
    /// Its serial on the hub's adb server.
    pub serial: Option<String>,
}

/// A fresh join code; the only time it exists in clear text.
#[derive(Debug, Clone)]
pub struct Code {
    pub code: String,
    pub expires_in: Duration,
}

struct PendingCode {
    device: Option<String>,
    expires: Instant,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum JoinError {
    #[error("this code is wrong, already used or expired")]
    BadCode,
    #[error("too many attempts, try again in a minute")]
    TooMany,
    #[error("too many open join codes")]
    TooManyCodes,
    #[error("saving the joined device failed")]
    Store,
}

/// What a redeemed code gives the phone.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Credential {
    pub id: String,
    pub token: String,
}

/// Whose connection a loopback serial is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub id: String,
    pub name: String,
    /// The configured device it was joined as; `None` also once it was removed.
    pub device: Option<String>,
}

type Waiters = Mutex<HashMap<String, oneshot::Sender<DuplexStream>>>;

/// Live state of a joined phone.
struct Link {
    port: u16,
    control: Mutex<Option<(u64, mpsc::Sender<String>)>>,
    waiters: Waiters,
    /// Whether adb reached this phone since the hub started: then a lost connection
    /// is worth repairing.
    worked: AtomicBool,
    /// Changes (or closes, with the link) when open relays have to end: the phone
    /// went away, connected anew or was removed.
    cut: watch::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Inner {
    joined: Vec<Joined>,
    codes: HashMap<String, PendingCode>,
    links: HashMap<String, Arc<Link>>,
    /// Every loopback port a joined phone had since the start, with its ID. Kept
    /// after a removal: until adb drops the serial it must not pass for a device
    /// matched by model.
    ports: HashMap<u16, String>,
    generation: u64,
    failures: (Instant, u32),
}

pub struct JoinHub {
    path: PathBuf,
    inner: Mutex<Inner>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn random<const N: usize>() -> [u8; N] {
    let mut raw = [0u8; N];
    rand::rng().fill_bytes(&mut raw);
    raw
}

fn hex(raw: &[u8]) -> String {
    raw.iter().map(|b| format!("{b:02x}")).collect()
}

fn hash(secret: &str) -> String {
    hex(&Sha256::digest(secret.as_bytes()))
}

/// 16 characters without look-alikes (80 bits), in groups of four for typing.
fn new_code() -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let chars: Vec<char> = random::<16>()
        .iter()
        .map(|b| char::from(ALPHABET[usize::from(b & 31)]))
        .collect();
    chars
        .chunks(4)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-")
}

/// Codes are compared without case, spaces and dashes.
fn normalize(code: &str) -> String {
    code.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// Text the phone sent about itself: one short printable line.
fn clean(text: &str, fallback: &str) -> String {
    let text: String = text
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME)
        .collect();
    let text = text.trim();
    if text.is_empty() { fallback } else { text }.to_owned()
}

impl JoinHub {
    /// Loads the joined phones and gives each its loopback port.
    pub async fn load(cache_dir: &Path) -> Result<Arc<Self>> {
        let path = cache_dir.join("joined-devices.json");
        let mut joined: Vec<Joined> = match std::fs::read(&path) {
            Ok(raw) => serde_json::from_slice(&raw)
                .with_context(|| format!("parsing {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let mut links = Vec::new();
        for j in &mut joined {
            let link = new_link(j.port).await?;
            j.port = link.port;
            links.push((j.id.clone(), link));
        }
        let hub = Arc::new(Self {
            path,
            inner: Mutex::new(Inner {
                joined,
                codes: HashMap::new(),
                links: HashMap::new(),
                ports: HashMap::new(),
                generation: 0,
                failures: (Instant::now(), 0),
            }),
        });
        {
            let mut inner = lock(&hub.inner);
            for (id, link) in links {
                inner.add_link(id, link);
            }
            if !inner.joined.is_empty() {
                hub.save(&inner.joined)?;
            }
        }
        Ok(hub)
    }

    /// Writes the store (0600) through a temporary file.
    fn save(&self, joined: &[Joined]) -> Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let tmp = self.path.with_extension("json.tmp");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(&serde_json::to_vec_pretty(joined)?)?;
        file.sync_all()?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    /// A one-time code. `device`: the configured device the phone will be.
    pub fn create_code(&self, device: Option<String>) -> Result<Code, JoinError> {
        let mut inner = lock(&self.inner);
        let now = Instant::now();
        inner.codes.retain(|_, c| c.expires > now);
        if inner.codes.len() >= MAX_CODES {
            return Err(JoinError::TooManyCodes);
        }
        let code = new_code();
        inner.codes.insert(
            hash(&normalize(&code)),
            PendingCode {
                device,
                expires: now + CODE_TTL,
            },
        );
        Ok(Code {
            code,
            expires_in: CODE_TTL,
        })
    }

    /// Exchanges a code for a credential; the code is spent.
    pub async fn redeem(
        &self,
        code: &str,
        name: &str,
        model: &str,
    ) -> Result<Credential, JoinError> {
        let id = hex(&random::<8>());
        // Bound before the code is spent, so a failure does not waste it.
        let link = new_link(0).await.map_err(|err| {
            warn!("joining: {err:#}");
            JoinError::Store
        })?;
        let token = URL_SAFE_NO_PAD.encode(random::<32>());
        let mut inner = lock(&self.inner);
        inner.check_failures()?;
        let key = hash(&normalize(code));
        let valid = inner
            .codes
            .get(&key)
            .is_some_and(|c| c.expires > Instant::now());
        if !valid {
            inner.failures.1 += 1;
            return Err(JoinError::BadCode);
        }
        let device = inner.codes.remove(&key).and_then(|c| c.device);
        let model = clean(model, "");
        let joined = Joined {
            id: id.clone(),
            name: clean(name, if model.is_empty() { "phone" } else { &model }),
            model,
            device,
            token_sha256: hash(&token),
            joined: crate::cluster::unix_now(),
            last_seen: None,
            port: link.port,
        };
        // One phone per configured device: joining again replaces the old one.
        let mut next = inner.joined.clone();
        let replaced: Vec<String> = next
            .iter()
            .filter(|j| j.device.is_some() && j.device == joined.device)
            .map(|j| j.id.clone())
            .collect();
        next.retain(|j| !replaced.contains(&j.id));
        next.push(joined);
        if let Err(err) = self.save(&next) {
            warn!("saving the joined devices: {err:#}");
            return Err(JoinError::Store);
        }
        inner.joined = next;
        for old in &replaced {
            inner.links.remove(old);
        }
        inner.add_link(id.clone(), link);
        info!(%id, "a phone joined the hub");
        Ok(Credential { id, token })
    }

    /// The phone a credential belongs to.
    pub fn authenticate(&self, token: &str) -> Result<String, JoinError> {
        let mut inner = lock(&self.inner);
        // Looked up by hash: how long the comparison takes says nothing about the
        // credential.
        let key = hash(token);
        if let Some(j) = inner.joined.iter().find(|j| j.token_sha256 == key) {
            return Ok(j.id.clone());
        }
        inner.check_failures()?;
        inner.failures.1 += 1;
        Err(JoinError::BadCode)
    }

    /// Makes `tx` the phone's control connection (a previous one is dropped).
    /// Returns its generation, for [`Self::detach`].
    pub fn attach(&self, id: &str, tx: mpsc::Sender<String>) -> Option<u64> {
        let mut inner = lock(&self.inner);
        inner.generation += 1;
        let generation = inner.generation;
        let link = inner.links.get(id)?.clone();
        inner.touch(id);
        *lock(&link.control) = Some((generation, tx));
        link.cut.send_replace(());
        Some(generation)
    }

    /// Ends the control connection `generation`; whether it was still the current one.
    pub fn detach(&self, id: &str, generation: u64) -> bool {
        let mut inner = lock(&self.inner);
        inner.touch(id);
        if let Err(err) = self.save(&inner.joined) {
            warn!("saving the joined devices: {err:#}");
        }
        let Some(link) = inner.links.get(id).cloned() else {
            return false;
        };
        let mut control = lock(&link.control);
        let current = control.as_ref().is_some_and(|(g, _)| *g == generation);
        if current {
            *control = None;
            lock(&link.waiters).clear();
            link.cut.send_replace(());
        }
        current
    }

    /// The local connection the phone's data connection `open` was asked for.
    /// Only the phone it was asked from can claim it.
    pub fn claim(&self, id: &str, open: &str) -> Option<oneshot::Sender<DuplexStream>> {
        let link = lock(&self.inner).links.get(id)?.clone();
        lock(&link.waiters).remove(open)
    }

    /// Revokes a phone: its credential stops working and its connections end.
    pub fn remove(&self, id: &str) -> Result<bool> {
        let mut inner = lock(&self.inner);
        let mut next = inner.joined.clone();
        next.retain(|j| j.id != id);
        if next.len() == inner.joined.len() {
            return Ok(false);
        }
        self.save(&next)?;
        inner.joined = next;
        inner.links.remove(id);
        info!(%id, "a joined phone was removed");
        Ok(true)
    }

    pub fn list(&self) -> Vec<JoinedView> {
        let inner = lock(&self.inner);
        inner
            .joined
            .iter()
            .map(|j| {
                let link = inner.links.get(&j.id);
                JoinedView {
                    id: j.id.clone(),
                    name: j.name.clone(),
                    model: j.model.clone(),
                    device: j.device.clone(),
                    joined: j.joined,
                    last_seen: j.last_seen,
                    connected: link.is_some_and(|l| lock(&l.control).is_some()),
                    serial: link.map(|l| l.serial()),
                }
            })
            .collect()
    }

    /// The serial of a joined phone on the hub's adb server.
    pub fn serial(&self, id: &str) -> Option<String> {
        lock(&self.inner).links.get(id).map(|l| l.serial())
    }

    /// Whose connection `serial` is; `None` when it is no joined phone's.
    pub fn tag(&self, serial: &str) -> Option<Tag> {
        let (host, port) = serial.rsplit_once(':')?;
        if !matches!(host, "127.0.0.1" | "localhost" | "[::1]") {
            return None;
        }
        let port: u16 = port.parse().ok()?;
        let inner = lock(&self.inner);
        let id = inner.ports.get(&port)?;
        let joined = inner.joined.iter().find(|j| j.id == *id);
        Some(Tag {
            id: id.clone(),
            name: joined.map_or_else(|| "removed phone".to_owned(), |j| j.name.clone()),
            device: joined.and_then(|j| j.device.clone()),
        })
    }

    /// Whether adb reached the phone since the hub started.
    pub fn worked(&self, id: &str) -> bool {
        let link = lock(&self.inner).links.get(id).cloned();
        link.is_some_and(|l| l.worked.load(Ordering::Relaxed))
    }

    pub fn set_worked(&self, id: &str) {
        if let Some(link) = lock(&self.inner).links.get(id) {
            link.worked.store(true, Ordering::Relaxed);
        }
    }

    /// `adb pair` with the phone's pairing service, whose port the phone knows.
    pub async fn pair(&self, id: &str, adb: &AdbClient, code: &str) -> Result<String> {
        let link = lock(&self.inner)
            .links
            .get(id)
            .cloned()
            .context("no such joined phone")?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let target = listener.local_addr()?.to_string();
        let relay = async {
            let (mut local, _) = listener.accept().await?;
            let mut remote = link.open(Target::Pair).await?;
            let _ = tokio::io::copy_bidirectional(&mut local, &mut remote).await;
            // adb has its answer by now; it decides how this ends.
            std::future::pending::<Result<String>>().await
        };
        let pair = async { Ok(adb.pair(&target, code).await?) };
        tokio::time::timeout(PAIR_TIMEOUT, async {
            tokio::select! {
                res = pair => res,
                res = relay => res,
            }
        })
        .await
        .context("pairing timed out")?
    }
}

impl Inner {
    fn add_link(&mut self, id: String, link: Arc<Link>) {
        self.ports.insert(link.port, id.clone());
        self.links.insert(id, link);
    }

    fn check_failures(&mut self) -> Result<(), JoinError> {
        if self.failures.0.elapsed() >= FAILURE_WINDOW {
            self.failures = (Instant::now(), 0);
        }
        if self.failures.1 >= MAX_FAILURES {
            return Err(JoinError::TooMany);
        }
        Ok(())
    }

    fn touch(&mut self, id: &str) {
        if let Some(j) = self.joined.iter_mut().find(|j| j.id == id) {
            j.last_seen = Some(crate::cluster::unix_now());
        }
    }
}

impl Link {
    fn serial(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    async fn open(&self, target: Target) -> Result<DuplexStream> {
        let tx = lock(&self.control)
            .as_ref()
            .map(|(_, tx)| tx.clone())
            .context("the phone is not connected")?;
        let open = hex(&random::<16>());
        let (answer, wait) = oneshot::channel();
        lock(&self.waiters).insert(open.clone(), answer);
        let sent = tx.send(format!("OPEN {open} {}", target.as_str())).await;
        let stream = match sent {
            Ok(()) => tokio::time::timeout(OPEN_TIMEOUT, wait).await.ok(),
            Err(_) => None,
        };
        lock(&self.waiters).remove(&open);
        stream
            .and_then(Result::ok)
            .context("the phone did not open the connection")
    }
}

/// Listens on `port`, or on any free one when that is 0 or taken.
async fn new_link(port: u16) -> Result<Arc<Link>> {
    let listener = match TcpListener::bind(("127.0.0.1", port)).await {
        Err(_) if port != 0 => TcpListener::bind("127.0.0.1:0").await,
        bound => bound,
    }
    .context("binding a joined phone's loopback port")?;
    let port = listener.local_addr()?.port();
    let (cut, _) = watch::channel(());
    Ok(Arc::new_cyclic(|weak: &std::sync::Weak<Link>| {
        let weak = weak.clone();
        let task = tokio::spawn(async move {
            loop {
                let mut local = match listener.accept().await {
                    Ok((stream, _)) => stream,
                    Err(err) => {
                        debug!("joined phone relay: {err}");
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        continue;
                    }
                };
                let weak = weak.clone();
                tokio::spawn(async move {
                    // The link is only held while the connection is set up, so
                    // removing the phone drops it (and ends this listener).
                    let Some(link) = weak.upgrade() else { return };
                    let mut cut = link.cut.subscribe();
                    let remote = link.open(Target::Adb).await;
                    drop(link);
                    match remote {
                        Ok(mut remote) => {
                            tokio::select! {
                                _ = tokio::io::copy_bidirectional(&mut local, &mut remote) => {}
                                _ = cut.changed() => {}
                            }
                        }
                        Err(err) => debug!("joined phone relay: {err:#}"),
                    }
                });
            }
        });
        Link {
            port,
            control: Mutex::new(None),
            waiters: Mutex::new(HashMap::new()),
            worked: AtomicBool::new(false),
            cut,
            task,
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("adbhub-join-{}", hex(&random::<8>())));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn a_code_works_once_however_it_is_typed() {
        let dir = Dir::new();
        let hub = JoinHub::load(&dir.0).await.unwrap();
        let code = hub.create_code(None).unwrap().code;
        assert_eq!(code.len(), 19);
        let typed = code.to_lowercase().replace('-', " ");
        let cred = hub.redeem(&typed, "My phone", "Pixel 5").await.unwrap();
        assert_eq!(hub.authenticate(&cred.token).unwrap(), cred.id);
        assert_eq!(
            hub.redeem(&code, "again", "").await.unwrap_err(),
            JoinError::BadCode
        );
    }

    #[tokio::test]
    async fn an_expired_code_is_refused() {
        let dir = Dir::new();
        let hub = JoinHub::load(&dir.0).await.unwrap();
        let code = hub.create_code(None).unwrap().code;
        for c in lock(&hub.inner).codes.values_mut() {
            c.expires = Instant::now();
        }
        assert_eq!(
            hub.redeem(&code, "late", "").await.unwrap_err(),
            JoinError::BadCode
        );
    }

    #[tokio::test]
    async fn guessing_is_cut_off_but_joined_phones_still_get_in() {
        let dir = Dir::new();
        let hub = JoinHub::load(&dir.0).await.unwrap();
        let code = hub.create_code(None).unwrap().code;
        let cred = hub.redeem(&code, "a", "").await.unwrap();
        for _ in 0..MAX_FAILURES {
            assert_eq!(hub.authenticate("nope"), Err(JoinError::BadCode));
        }
        assert_eq!(hub.authenticate("nope"), Err(JoinError::TooMany));
        assert!(hub.authenticate(&cred.token).is_ok());
    }

    #[tokio::test]
    async fn the_store_survives_a_restart_and_holds_no_secrets() {
        let dir = Dir::new();
        let hub = JoinHub::load(&dir.0).await.unwrap();
        let code = hub.create_code(Some("px5".into())).unwrap().code;
        let cred = hub.redeem(&code, "Phone", "Pixel 5").await.unwrap();
        let path = dir.0.join("joined-devices.json");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&cred.token) && !text.contains(&code));
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        let serial = hub.serial(&cred.id);
        drop(hub);
        // The listener goes with its aborted task.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let again = JoinHub::load(&dir.0).await.unwrap();
        assert_eq!(again.serial(&cred.id), serial);
        assert_eq!(again.authenticate(&cred.token).unwrap(), cred.id);
        assert_eq!(again.list()[0].device.as_deref(), Some("px5"));
        assert!(again.remove(&cred.id).unwrap());
        assert!(!again.remove(&cred.id).unwrap());
        assert!(again.authenticate(&cred.token).is_err());
        assert!(JoinHub::load(&dir.0).await.unwrap().list().is_empty());
    }

    #[tokio::test]
    async fn what_a_phone_says_about_itself_does_not_tie_it_to_a_device() {
        let dir = Dir::new();
        let hub = JoinHub::load(&dir.0).await.unwrap();
        let code = hub.create_code(None).unwrap().code;
        hub.redeem(&code, "px5\n", "Pixel 5").await.unwrap();
        let view = &hub.list()[0];
        assert_eq!((view.name.as_str(), &view.device), ("px5", &None));
    }

    #[tokio::test]
    async fn joining_again_replaces_the_same_configured_device() {
        let dir = Dir::new();
        let hub = JoinHub::load(&dir.0).await.unwrap();
        let mut creds = Vec::new();
        for device in [Some("px5"), None, None, Some("px5")] {
            let code = hub.create_code(device.map(str::to_owned)).unwrap().code;
            creds.push(hub.redeem(&code, "x", "").await.unwrap());
        }
        assert_eq!(hub.list().len(), 3);
        assert!(hub.authenticate(&creds[0].token).is_err());
        assert!(hub.authenticate(&creds[3].token).is_ok());
    }

    #[tokio::test]
    async fn the_loopback_port_reaches_the_phone_until_it_is_removed() {
        let dir = Dir::new();
        let hub = JoinHub::load(&dir.0).await.unwrap();
        let mut ids = Vec::new();
        for _ in 0..2 {
            let code = hub.create_code(None).unwrap().code;
            ids.push(hub.redeem(&code, "x", "").await.unwrap().id);
        }
        let (tx, mut rx) = mpsc::channel(4);
        let generation = hub.attach(&ids[0], tx).unwrap();
        let serial = hub.list()[0].serial.clone().unwrap();
        assert_eq!(hub.tag(&serial).unwrap().id, ids[0]);

        let mut local = TcpStream::connect(&serial).await.unwrap();
        let line = rx.recv().await.unwrap();
        let open = line
            .strip_prefix("OPEN ")
            .and_then(|l| l.strip_suffix(" adb"))
            .unwrap();
        // Another joined phone cannot take the connection over.
        assert!(hub.claim(&ids[1], open).is_none());
        let (mut phone, end) = tokio::io::duplex(64);
        hub.claim(&ids[0], open).unwrap().send(end).unwrap();
        phone.write_all(b"hello").await.unwrap();
        let mut buf = [0u8; 5];
        local.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"hello");

        // An old connection's end does not detach its successor.
        let (tx2, _rx2) = mpsc::channel(4);
        hub.attach(&ids[0], tx2).unwrap();
        hub.detach(&ids[0], generation);
        assert!(hub.list()[0].connected);

        // A new control connection ends the relays of the old one.
        assert_eq!(local.read(&mut buf).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn removing_a_phone_ends_its_open_connections() {
        let dir = Dir::new();
        let hub = JoinHub::load(&dir.0).await.unwrap();
        let code = hub.create_code(Some("px5".into())).unwrap().code;
        let id = hub.redeem(&code, "x", "").await.unwrap().id;
        let (tx, mut rx) = mpsc::channel(4);
        hub.attach(&id, tx).unwrap();
        let serial = hub.serial(&id).unwrap();
        assert_eq!(hub.tag(&serial).unwrap().device.as_deref(), Some("px5"));
        let mut local = TcpStream::connect(&serial).await.unwrap();
        let line = rx.recv().await.unwrap();
        let (mut phone, end) = tokio::io::duplex(64);
        let open = line.split(' ').nth(1).unwrap();
        hub.claim(&id, open).unwrap().send(end).unwrap();
        phone.write_all(b"hi").await.unwrap();
        let mut buf = [0u8; 2];
        local.read_exact(&mut buf).await.unwrap();

        assert!(hub.remove(&id).unwrap());
        assert_eq!(local.read(&mut buf).await.unwrap(), 0);
        assert!(rx.recv().await.is_none());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(TcpStream::connect(&serial).await.is_err());
        // adb may list the serial a little longer: still nobody's device.
        assert_eq!(hub.tag(&serial).unwrap().device, None);
        assert_eq!(hub.tag("192.0.2.1:5555"), None);
    }
}
