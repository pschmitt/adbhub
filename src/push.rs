//! Web Push of device notifications to browsers. A subscription belongs to
//! one device and is either
//! - a remote app's PWA (`app`): only that app's notifications, shown as
//!   that app, or
//! - the hub itself: every app's notifications (`all`) or those of the
//!   chosen `packages`, set in the web UI.
//!
//! The VAPID key is created on first start and kept in the cache dir, like
//! the subscriptions; nothing needs provisioning.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tracing::{debug, info, warn};
use web_push_native::jwt_simple::algorithms::ES256KeyPair;
use web_push_native::p256::PublicKey;
use web_push_native::p256::elliptic_curve::sec1::ToSec1Point;
use web_push_native::{Auth, WebPushBuilder};

/// Identifies this server to push services (VAPID `sub`).
const VAPID_SUBJECT: &str = "https://github.com/pschmitt/adbhub";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Subscription {
    pub device: String,
    pub endpoint: String,
    /// Browser's P-256 public key, base64url.
    pub p256dh: String,
    /// Browser's auth secret, base64url.
    pub auth: String,
    /// Set for a remote app's PWA: the one package it forwards.
    #[serde(default)]
    pub app: Option<String>,
    /// Hub subscription: forward every app's notifications.
    #[serde(default)]
    pub all: bool,
    /// Hub subscription: the packages to forward unless `all`.
    #[serde(default)]
    pub packages: Vec<String>,
}

impl Subscription {
    pub fn matches(&self, package: &str) -> bool {
        match &self.app {
            Some(app) => app == package,
            None => self.all || self.packages.iter().any(|p| p == package),
        }
    }

    fn same(&self, endpoint: &str, device: &str) -> bool {
        self.endpoint == endpoint && self.device == device
    }
}

/// One notification, rendered per kind of subscription.
pub struct Message {
    pub device: String,
    pub package: String,
    /// For the app's own PWA.
    pub app_payload: serde_json::Value,
    /// For hub subscriptions (names the app).
    pub hub_payload: serde_json::Value,
}

/// How long a dismissal, tap or action from a browser keeps the matching
/// device-side removal from being echoed back as a close push.
const WEB_ORIGIN_TTL: Duration = Duration::from_secs(60);

pub struct Push {
    /// Notification tag -> when a browser acted on it (see `mark_web_origin`).
    web_origin: std::sync::Mutex<HashMap<String, Instant>>,
    vapid: ES256KeyPair,
    public_key: String,
    store: PathBuf,
    subs: RwLock<Vec<Subscription>>,
    http: reqwest::Client,
}

impl Push {
    pub fn load(cache_dir: &Path) -> Result<Arc<Self>> {
        let key_path = cache_dir.join("vapid.key");
        let vapid = match std::fs::read_to_string(&key_path)
            .ok()
            .and_then(|s| URL_SAFE_NO_PAD.decode(s.trim()).ok())
            .and_then(|raw| ES256KeyPair::from_bytes(&raw).ok())
        {
            Some(k) => k,
            None => {
                let k = ES256KeyPair::generate();
                crate::auth::write_private(
                    &key_path,
                    URL_SAFE_NO_PAD.encode(k.to_bytes()).as_bytes(),
                )?;
                info!(path = %key_path.display(), "created a new VAPID key");
                k
            }
        };
        let public_key = URL_SAFE_NO_PAD.encode(
            PublicKey::from_sec1_bytes(&vapid.public_key().to_bytes())
                .context("VAPID public key")?
                .to_sec1_point(false)
                .as_bytes(),
        );
        let store = cache_dir.join("push-subscriptions.json");
        let subs = std::fs::read_to_string(&store)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .context("building the push HTTP client")?;
        Ok(Arc::new(Self {
            web_origin: std::sync::Mutex::new(HashMap::new()),
            vapid,
            public_key,
            store,
            subs: RwLock::new(subs),
            http,
        }))
    }

    /// Remembers that a browser dismissed, opened or acted on the
    /// notification `tag`: the device then removes it, and that removal must
    /// not be pushed back as a close (it would only flash a notification on
    /// Chrome).
    pub fn mark_web_origin(&self, tag: &str) {
        let mut m = self.web_origin.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|_, at| at.elapsed() < WEB_ORIGIN_TTL);
        m.insert(tag.to_owned(), Instant::now());
    }

    /// Whether `tag` was marked by `mark_web_origin` (and still is fresh); clears the mark.
    pub fn take_web_origin(&self, tag: &str) -> bool {
        let mut m = self.web_origin.lock().unwrap_or_else(|e| e.into_inner());
        m.remove(tag)
            .is_some_and(|at| at.elapsed() < WEB_ORIGIN_TTL)
    }

    /// The VAPID public key (uncompressed point, base64url) for `applicationServerKey`.
    pub fn public_key(&self) -> &str {
        &self.public_key
    }

    pub async fn subscribe(&self, sub: Subscription) -> Result<()> {
        // Validate the keys now rather than at the first notification.
        decode_keys(&sub)?;
        let mut subs = self.subs.write().await;
        subs.retain(|s| !s.same(&sub.endpoint, &sub.device));
        info!(device = %sub.device, app = ?sub.app, all = sub.all, packages = sub.packages.len(), "push subscription saved");
        subs.push(sub);
        self.save(&subs).await
    }

    pub async fn unsubscribe(&self, endpoint: &str, device: &str) -> Result<()> {
        let mut subs = self.subs.write().await;
        subs.retain(|s| !s.same(endpoint, device));
        self.save(&subs).await
    }

    /// The subscription of this browser (`endpoint`) for `device`, if any.
    pub async fn get(&self, endpoint: &str, device: &str) -> Option<Subscription> {
        self.subs
            .read()
            .await
            .iter()
            .find(|s| s.same(endpoint, device))
            .cloned()
    }

    /// Whether any browser wants notifications from `device` at all.
    pub async fn wants_device(&self, device: &str) -> bool {
        self.subs.read().await.iter().any(|s| s.device == device)
    }

    /// Whether any browser wants `package`'s notifications from `device`.
    pub async fn wants(&self, device: &str, package: &str) -> bool {
        self.subs
            .read()
            .await
            .iter()
            .any(|s| s.device == device && s.matches(package))
    }

    /// Sends `msg` to every matching subscription, dropping those the push
    /// service says are gone.
    pub async fn notify(&self, msg: &Message) {
        let (device, package) = (&msg.device, &msg.package);
        let targets: Vec<Subscription> = self
            .subs
            .read()
            .await
            .iter()
            .filter(|s| &s.device == device && s.matches(package))
            .cloned()
            .collect();
        if targets.is_empty() {
            return;
        }
        let mut gone = Vec::new();
        for sub in targets {
            let payload = if sub.app.is_some() {
                &msg.app_payload
            } else {
                &msg.hub_payload
            };
            match self.send(&sub, payload.to_string().into_bytes()).await {
                Ok(status) if status == 404 || status == 410 => gone.push(sub.endpoint),
                Ok(status) if !(200..300).contains(&status) => {
                    warn!(%device, %package, status, "push service refused the notification");
                }
                Ok(_) => debug!(%device, %package, "notification pushed"),
                Err(e) => warn!(%device, %package, "push failed: {e:#}"),
            }
        }
        if !gone.is_empty() {
            let mut subs = self.subs.write().await;
            subs.retain(|s| !(gone.contains(&s.endpoint) && &s.device == device));
            info!(count = gone.len(), "dropped expired push subscriptions");
            let _ = self.save(&subs).await;
        }
    }

    /// Sends one payload to one subscription; returns the push service's status.
    pub async fn send_one(&self, sub: &Subscription, payload: &serde_json::Value) -> Result<u16> {
        self.send(sub, payload.to_string().into_bytes()).await
    }

    async fn send(&self, sub: &Subscription, body: Vec<u8>) -> Result<u16> {
        let (key, auth) = decode_keys(sub)?;
        let request = WebPushBuilder::new(sub.endpoint.parse()?, key, auth)
            .with_vapid(&self.vapid, VAPID_SUBJECT)
            .build(body)?;
        let (parts, body) = request.into_parts();
        let mut req = self
            .http
            .post(parts.uri.to_string())
            .header("TTL", "3600")
            .header("Urgency", "high")
            .body(body);
        for (name, value) in &parts.headers {
            req = req.header(name.as_str(), value.as_bytes());
        }
        let res = req.send().await?;
        let status = res.status().as_u16();
        if status == 404 || status == 410 {
            // Say why the push service dropped it (FCM: "NotRegistered", ...).
            let why: String = res
                .text()
                .await
                .unwrap_or_default()
                .chars()
                .take(200)
                .collect();
            warn!(device = %sub.device, app = ?sub.app, status, reason = %why.trim(), "push service says the subscription is gone");
        }
        Ok(status)
    }

    async fn save(&self, subs: &[Subscription]) -> Result<()> {
        let json = serde_json::to_vec_pretty(subs)?;
        crate::auth::write_private(&self.store, &json)
    }
}

fn decode_keys(sub: &Subscription) -> Result<(PublicKey, Auth)> {
    let key = URL_SAFE_NO_PAD
        .decode(sub.p256dh.trim_end_matches('='))
        .context("p256dh is not base64url")?;
    let key = PublicKey::from_sec1_bytes(&key).context("p256dh is not a P-256 point")?;
    let auth = URL_SAFE_NO_PAD
        .decode(sub.auth.trim_end_matches('='))
        .context("auth is not base64url")?;
    let auth = Auth::try_from(auth.as_slice()).context("auth must be 16 bytes")?;
    Ok((key, auth))
}

#[cfg(test)]
mod tests {
    use super::{Push, Subscription, decode_keys};
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use web_push_native::WebPushBuilder;

    fn sub(app: Option<&str>, all: bool, packages: &[&str]) -> Subscription {
        Subscription {
            device: "d".into(),
            endpoint: "https://push.example/x".into(),
            p256dh: String::new(),
            auth: String::new(),
            app: app.map(str::to_owned),
            all,
            packages: packages.iter().map(|p| (*p).to_owned()).collect(),
        }
    }

    #[test]
    fn a_subscriber_can_decrypt_the_push_body() {
        use web_push_native::p256::SecretKey;
        use web_push_native::p256::elliptic_curve::sec1::ToSec1Point;

        let secret = SecretKey::from_slice(&[7; 32]).unwrap();
        let auth = [9; 16];
        let mut subscription = sub(None, true, &[]);
        subscription.p256dh =
            URL_SAFE_NO_PAD.encode(secret.public_key().to_sec1_point(false).as_bytes());
        subscription.auth = URL_SAFE_NO_PAD.encode(auth);
        let (key, decoded) = decode_keys(&subscription).unwrap();
        let request = WebPushBuilder::new(subscription.endpoint.parse().unwrap(), key, decoded)
            .build(b"hello".to_vec())
            .unwrap();
        let body = request.into_body();
        assert!(!body.windows(5).any(|w| w == b"hello"));
        let plain = web_push_native::decrypt(body, &secret, &auth).unwrap();
        assert_eq!(plain, b"hello");
    }

    /// Browsers subscribed with the public key of the stored VAPID key: an
    /// update must keep reading the file as the same key.
    #[test]
    fn a_stored_vapid_key_keeps_its_public_key() {
        let dir = std::env::temp_dir().join(format!("adbhub-vapid-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut scalar = [0; 32];
        scalar[31] = 1;
        std::fs::write(dir.join("vapid.key"), URL_SAFE_NO_PAD.encode(scalar)).unwrap();
        let push = Push::load(&dir).unwrap();
        // The scalar 1 gives the P-256 generator point.
        assert_eq!(
            push.public_key(),
            "BGsX0fLhLEJH-Lzm5WOkQPJ3A32BLeszoPShOUXYmMKWT-NC4v4af5uO5-tKfA-eFivOM1drMV7Oy7ZAaDe_UfU"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn filters() {
        // A remote app's PWA gets only its own app, whatever else is set.
        assert!(sub(Some("a"), true, &[]).matches("a"));
        assert!(!sub(Some("a"), true, &[]).matches("b"));
        // The hub: everything, or the chosen apps.
        assert!(sub(None, true, &[]).matches("b"));
        assert!(sub(None, false, &["b"]).matches("b"));
        assert!(!sub(None, false, &["b"]).matches("c"));
        assert!(!sub(None, false, &[]).matches("c"));
    }

    #[test]
    fn web_origin_is_taken_once() {
        let dir = std::env::temp_dir().join(format!("adbhub-push-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let push = Push::load(&dir).unwrap();
        assert!(!push.take_web_origin("d/k"));
        push.mark_web_origin("d/k");
        assert!(push.take_web_origin("d/k"));
        assert!(!push.take_web_origin("d/k"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
