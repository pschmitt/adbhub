//! Native OpenID Connect sign-in for the web UI and API.
//!
//! When `[auth.oidc]` is configured, every route except the health check, the
//! sign-in routes and the PWA bootstrap files (root manifest, logo, service
//! workers) needs either
//!
//! - a session cookie (`adbhub_session`), issued after an authorization code
//!   flow with PKCE (S256), `state` and `nonce` against the issuer's discovery
//!   document, and signed with HMAC-SHA256 under a key kept on disk, so
//!   sessions survive restarts; or
//! - `Authorization: Bearer <token>` with the API token the daemon writes to
//!   `auth.api_token_file` at start (for the local CLI and TUI).
//!
//! What a login needs between the redirect and the callback (nonce, PKCE
//! verifier, return path, redirect URI) stays in memory under the random
//! `state`, bound to the browser by the short-lived `adbhub_oidc` cookie. A
//! login in flight is lost on restart; the user just signs in again.
//!
//! The redirect URI is built only from a host in `allowed_hosts` (the
//! forwarded host first, then `Host`), never from an arbitrary header.
//! WebSocket upgrades authenticated by cookie must come from the same origin.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use axum::Router;
use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use openidconnect::core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata};
use openidconnect::reqwest;
use openidconnect::url::{Url, form_urlencoded};
use openidconnect::{
    AuthorizationCode, ClientId, ClientSecret, CsrfToken, IssuerUrl, Nonce, PkceCodeChallenge,
    PkceCodeVerifier, RedirectUrl, Scope, TokenResponse,
};
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use tracing::{info, warn};

use crate::config::{AuthConfig, OidcConfig};

pub const LOGIN_PATH: &str = "/auth/oidc/login";
pub const CALLBACK_PATH: &str = "/auth/oidc/callback";
pub const LOGOUT_PATH: &str = "/auth/oidc/logout";
pub const ME_PATH: &str = "/auth/me";
const SESSION_COOKIE: &str = "adbhub_session";
/// Binds a login in flight to the browser that started it.
const BINDING_COOKIE: &str = "adbhub_oidc";
/// How long the user has to finish signing in at the provider.
const PENDING_TTL: Duration = Duration::from_secs(600);
/// Logins in flight at most (the oldest give way).
const MAX_PENDING: usize = 1000;
/// How long a discovery document and its keys are reused.
const PROVIDER_TTL: Duration = Duration::from_secs(600);
/// Response header telling the web UI to reload into the sign-in.
const AUTH_HINT_HEADER: &str = "x-adbhub-auth";

type HmacSha256 = Hmac<Sha256>;

struct Provider {
    metadata: CoreProviderMetadata,
    end_session_endpoint: Option<String>,
    fetched: Instant,
}

struct Pending {
    nonce: Nonce,
    verifier: PkceCodeVerifier,
    return_to: String,
    redirect_uri: String,
    binding: String,
    started: Instant,
}

#[derive(Debug, Serialize, Deserialize)]
struct Session {
    /// Subject (`sub`) of the ID token.
    sub: String,
    /// Display name: preferred username, else name, else subject.
    name: String,
    /// Expiry, seconds since the epoch.
    exp: u64,
}

pub struct Auth {
    oidc: OidcConfig,
    client_secret: String,
    session_key: Vec<u8>,
    session_ttl: Duration,
    api_token: Option<String>,
    http: reqwest::Client,
    provider: tokio::sync::Mutex<Option<Arc<Provider>>>,
    pending: Mutex<HashMap<String, Pending>>,
}

/// Builds a typed client for one request; the type states of `CoreClient`
/// are not worth naming.
macro_rules! client {
    ($self:expr, $provider:expr, $redirect:expr) => {
        CoreClient::from_provider_metadata(
            $provider.metadata.clone(),
            ClientId::new($self.oidc.client_id.clone()),
            Some(ClientSecret::new($self.client_secret.clone())),
        )
        .set_redirect_uri(RedirectUrl::new($redirect.to_string()).map_err(|e| e.to_string())?)
    };
}

impl Auth {
    /// Sets up sign-in from the config: `None` when OIDC is not configured
    /// (the UI and API are then open, as before).
    pub fn from_config(cfg: &AuthConfig, cache_dir: &Path) -> Result<Option<Arc<Self>>> {
        let Some(oidc) = cfg.oidc.clone() else {
            return Ok(None);
        };
        if oidc.client_id.trim().is_empty() {
            bail!("auth.oidc.client_id is empty");
        }
        let client_secret = std::fs::read_to_string(&oidc.client_secret_file)
            .with_context(|| {
                format!(
                    "reading OIDC client secret {}",
                    oidc.client_secret_file.display()
                )
            })?
            .trim()
            .to_owned();
        if client_secret.is_empty() {
            bail!("the OIDC client secret file is empty");
        }
        let issuer = Url::parse(&oidc.issuer_url).context("auth.oidc.issuer_url is invalid")?;
        let loopback = matches!(
            issuer.host_str(),
            Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
        );
        if issuer.scheme() != "https" && !(loopback && issuer.scheme() == "http") {
            bail!("auth.oidc.issuer_url must be https");
        }

        let key_path = oidc
            .session_key_file
            .clone()
            .unwrap_or_else(|| cache_dir.join("session.key"));
        let session_key = load_or_create_key(&key_path)?;

        let api_token = match &cfg.api_token_file {
            Some(path) => Some(write_api_token(path)?),
            None => None,
        };

        // No redirects: discovery and token endpoints must answer themselves.
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .context("building the OIDC HTTP client")?;

        info!(
            issuer = %oidc.issuer_url,
            client_id = %oidc.client_id,
            "OIDC sign-in enabled"
        );
        Ok(Some(Arc::new(Self {
            session_ttl: Duration::from_secs(oidc.session_ttl_hours.max(1) * 3600),
            oidc,
            client_secret,
            session_key,
            api_token,
            http,
            provider: tokio::sync::Mutex::new(None),
            pending: Mutex::new(HashMap::new()),
        })))
    }

    /// Wraps `app` so that every route outside the public set needs a session
    /// or the API token, and adds the sign-in routes.
    pub fn protect(self: &Arc<Self>, app: Router) -> Router {
        let routes = Router::new()
            .route(LOGIN_PATH, get(login))
            .route(CALLBACK_PATH, get(callback))
            .route(LOGOUT_PATH, get(logout))
            .route(ME_PATH, get(me))
            .with_state(self.clone());
        app.merge(routes)
            .layer(middleware::from_fn_with_state(self.clone(), require_auth))
    }

    /// The provider's metadata and keys, rediscovered when older than
    /// `PROVIDER_TTL` (or when `force` and older than 30 s, after a failed
    /// verification: key rotation).
    async fn provider(&self, force: bool) -> Result<Arc<Provider>, String> {
        let mut slot = self.provider.lock().await;
        if let Some(p) = slot.as_ref() {
            let age = p.fetched.elapsed();
            if age < PROVIDER_TTL && !(force && age > Duration::from_secs(30)) {
                return Ok(p.clone());
            }
        }
        let issuer = IssuerUrl::new(self.oidc.issuer_url.clone()).map_err(|e| e.to_string())?;
        let metadata = CoreProviderMetadata::discover_async(issuer, &self.http)
            .await
            .map_err(|e| format!("OIDC discovery failed: {e}"))?;
        let end_session_endpoint = self.end_session_endpoint().await;
        let p = Arc::new(Provider {
            metadata,
            end_session_endpoint,
            fetched: Instant::now(),
        });
        *slot = Some(p.clone());
        Ok(p)
    }

    /// `end_session_endpoint` of the discovery document, which the typed
    /// metadata does not carry. Best effort.
    async fn end_session_endpoint(&self) -> Option<String> {
        let url = format!(
            "{}/.well-known/openid-configuration",
            self.oidc.issuer_url.trim_end_matches('/')
        );
        let body = self.http.get(url).send().await.ok()?.bytes().await.ok()?;
        let doc: serde_json::Value = serde_json::from_slice(&body).ok()?;
        let endpoint = doc.get("end_session_endpoint")?.as_str()?;
        let parsed = Url::parse(endpoint).ok()?;
        matches!(parsed.scheme(), "https" | "http").then(|| endpoint.to_owned())
    }

    /// Starts a login: the provider URL to send the browser to and the
    /// binding cookie value.
    async fn begin(
        &self,
        redirect_uri: &str,
        return_to: String,
    ) -> Result<(String, String), String> {
        let provider = self.provider(false).await?;
        let client = client!(self, provider, redirect_uri);
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let mut request = client
            .authorize_url(
                CoreAuthenticationFlow::AuthorizationCode,
                CsrfToken::new_random,
                Nonce::new_random,
            )
            .set_pkce_challenge(challenge)
            .add_scope(Scope::new("profile".into()))
            .add_scope(Scope::new("email".into()));
        if !self.oidc.allowed_groups.is_empty() {
            request = request.add_scope(Scope::new("groups".into()));
        }
        let (url, state, nonce) = request.url();
        let binding = CsrfToken::new_random().secret().clone();
        let mut pending = self.pending.lock().map_err(|e| e.to_string())?;
        pending.retain(|_, p| p.started.elapsed() < PENDING_TTL);
        if pending.len() >= MAX_PENDING
            && let Some(oldest) = pending
                .iter()
                .min_by_key(|(_, p)| p.started)
                .map(|(k, _)| k.clone())
        {
            pending.remove(&oldest);
        }
        pending.insert(
            state.secret().clone(),
            Pending {
                nonce,
                verifier,
                return_to,
                redirect_uri: redirect_uri.to_owned(),
                binding: binding.clone(),
                started: Instant::now(),
            },
        );
        Ok((url.to_string(), binding))
    }

    fn take_pending(&self, state: &str) -> Option<Pending> {
        let mut pending = self.pending.lock().ok()?;
        let p = pending.remove(state)?;
        (p.started.elapsed() < PENDING_TTL).then_some(p)
    }

    /// Exchanges the code and verifies the ID token: subject, display name
    /// and groups of the user.
    async fn finish(
        &self,
        provider: &Provider,
        pending: &Pending,
        code: &str,
    ) -> Result<(String, String, Vec<String>), String> {
        let client = client!(self, provider, pending.redirect_uri);
        let verifier = PkceCodeVerifier::new(pending.verifier.secret().clone());
        let response = client
            .exchange_code(AuthorizationCode::new(code.to_owned()))
            .map_err(|e| e.to_string())?
            .set_pkce_verifier(verifier)
            .request_async(&self.http)
            .await
            .map_err(|e| format!("token request failed: {e}"))?;
        let id_token = response.id_token().ok_or("the provider sent no ID token")?;
        let claims = id_token
            .claims(&client.id_token_verifier(), &pending.nonce)
            .map_err(|e| format!("ID token rejected: {e}"))?;
        let subject = claims.subject().as_str().to_owned();
        let name = claims
            .preferred_username()
            .map(|u| u.as_str().to_owned())
            .or_else(|| {
                claims
                    .name()
                    .and_then(|n| n.get(None))
                    .map(|n| n.as_str().to_owned())
            })
            .unwrap_or_else(|| subject.clone());
        // Verified above; the groups are an additional claim.
        let groups = serde_json::to_value(id_token)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .and_then(|jwt| groups_of_jwt(&jwt))
            .unwrap_or_default();
        Ok((subject, name, groups))
    }

    /// The redirect URI for a request: `None` unless it came in on an allowed host.
    fn redirect_uri(&self, headers: &HeaderMap) -> Option<String> {
        let host = request_host(&self.oidc.allowed_hosts, headers)?;
        let scheme = if forwarded_https(headers) {
            "https"
        } else {
            "http"
        };
        Some(format!("{scheme}://{host}{CALLBACK_PATH}"))
    }

    fn issue_session(&self, sub: String, name: String) -> Option<String> {
        let exp = now() + self.session_ttl.as_secs();
        let payload = serde_json::to_vec(&Session { sub, name, exp }).ok()?;
        let payload = URL_SAFE_NO_PAD.encode(payload);
        let mut mac = HmacSha256::new_from_slice(&self.session_key).ok()?;
        mac.update(payload.as_bytes());
        let sig = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
        Some(format!("{payload}.{sig}"))
    }

    fn session(&self, headers: &HeaderMap) -> Option<Session> {
        let value = cookie_value(headers, SESSION_COOKIE)?;
        let (payload, sig) = value.split_once('.')?;
        let sig = URL_SAFE_NO_PAD.decode(sig).ok()?;
        let mut mac = HmacSha256::new_from_slice(&self.session_key).ok()?;
        mac.update(payload.as_bytes());
        mac.verify_slice(&sig).ok()?;
        let session: Session =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
        (session.exp > now()).then_some(session)
    }

    fn bearer_ok(&self, headers: &HeaderMap) -> bool {
        let Some(token) = &self.api_token else {
            return false;
        };
        headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .is_some_and(|t| constant_eq(t.trim().as_bytes(), token.as_bytes()))
    }
}

// --------------------------------------------------------------- middleware

/// Paths anyone may fetch: health, sign-in, and what a browser loads before
/// it has a session (PWA manifest, logo, service workers).
fn is_public(path: &str) -> bool {
    if matches!(
        path,
        "/api/health"
            | "/manifest.webmanifest"
            | "/sw.js"
            | "/icon.svg"
            | "/favicon.ico"
            | "/icon-192.png"
            | "/icon-512.png"
            | "/icon-maskable-512.png"
            // Joining with the helper app: these check a code or the phone's own
            // credential themselves (src/web/join.rs).
            | "/join"
            | "/join/helper.apk"
            | "/api/join/redeem"
            | "/api/join/leave"
            | "/api/join/control"
    ) || path.starts_with("/auth/oidc/")
        || path
            .strip_prefix("/api/join/data/")
            .is_some_and(|open| !open.is_empty() && !open.contains('/'))
    {
        return true;
    }
    // /app/{device}/{pkg}/sw.js and /dev/{device}/sw.js
    path.strip_prefix("/app/")
        .is_some_and(|rest| rest.split('/').count() == 3 && rest.ends_with("/sw.js"))
        || path
            .strip_prefix("/dev/")
            .is_some_and(|rest| rest.split('/').count() == 2 && rest.ends_with("/sw.js"))
}

async fn require_auth(State(auth): State<Arc<Auth>>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if is_public(path) {
        return next.run(req).await;
    }
    let headers = req.headers();
    if auth.bearer_ok(headers) {
        return next.run(req).await;
    }
    if auth.session(headers).is_some() {
        if is_websocket(headers) && !same_origin(&auth.oidc.allowed_hosts, headers) {
            warn!(path, "refusing cross-origin WebSocket upgrade");
            return (StatusCode::FORBIDDEN, "cross-origin WebSocket refused").into_response();
        }
        return next.run(req).await;
    }

    let wants_html = req.method() == Method::GET
        && !is_websocket(headers)
        && !path.starts_with("/api/")
        && headers
            .get(header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|a| a.contains("text/html"));
    if wants_html {
        let return_to = req
            .uri()
            .path_and_query()
            .map_or("/", |pq| pq.as_str())
            .to_owned();
        let target = format!(
            "{LOGIN_PATH}?return={}",
            form_urlencoded::byte_serialize(return_to.as_bytes()).collect::<String>()
        );
        return redirect(StatusCode::SEE_OTHER, &target, []);
    }
    let mut res = (StatusCode::UNAUTHORIZED, "sign-in required").into_response();
    res.headers_mut()
        .insert(AUTH_HINT_HEADER, HeaderValue::from_static("login"));
    res
}

// ----------------------------------------------------------------- handlers

async fn login(
    State(auth): State<Arc<Auth>>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let return_to = sanitize_return(query.get("return").map_or("/", String::as_str));
    if auth.session(&headers).is_some() {
        return redirect(StatusCode::SEE_OTHER, &return_to, []);
    }
    let Some(redirect_uri) = auth.redirect_uri(&headers) else {
        return error_page(
            StatusCode::FORBIDDEN,
            "This host is not allowed to sign in.",
        );
    };
    match auth.begin(&redirect_uri, return_to).await {
        Ok((url, binding)) => {
            let cookie = format!(
                "{BINDING_COOKIE}={binding}; Max-Age={}; Path={CALLBACK_PATH}; HttpOnly; SameSite=Lax{}",
                PENDING_TTL.as_secs(),
                secure_attr(&headers)
            );
            redirect(StatusCode::SEE_OTHER, &url, [cookie])
        }
        Err(e) => {
            warn!("OIDC login could not start: {e}");
            error_page(
                StatusCode::BAD_GATEWAY,
                "The sign-in provider is not reachable. Try again in a moment.",
            )
        }
    }
}

async fn callback(
    State(auth): State<Arc<Auth>>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let invalid = || {
        error_page(
            StatusCode::BAD_REQUEST,
            "The sign-in expired or is not valid. Start again.",
        )
    };
    let Some(pending) = query.get("state").and_then(|s| auth.take_pending(s)) else {
        return invalid();
    };
    let bound = cookie_value(&headers, BINDING_COOKIE)
        .is_some_and(|b| constant_eq(b.as_bytes(), pending.binding.as_bytes()));
    if !bound || auth.redirect_uri(&headers).as_deref() != Some(pending.redirect_uri.as_str()) {
        return invalid();
    }
    let clear_binding = format!(
        "{BINDING_COOKIE}=; Max-Age=0; Path={CALLBACK_PATH}; HttpOnly; SameSite=Lax{}",
        secure_attr(&headers)
    );
    if let Some(e) = query.get("error") {
        warn!(error = %e, "OIDC provider refused the sign-in");
        return error_page(StatusCode::FORBIDDEN, "The provider refused the sign-in.");
    }
    let Some(code) = query.get("code") else {
        return invalid();
    };
    let mut result = match auth.provider(false).await {
        Ok(p) => auth.finish(&p, &pending, code).await,
        Err(e) => Err(e),
    };
    if result.is_err() {
        // Keys may have rotated: look again once.
        if let Ok(p) = auth.provider(true).await {
            result = auth.finish(&p, &pending, code).await;
        }
    }
    let (subject, name, groups) = match result {
        Ok(ok) => ok,
        Err(e) => {
            warn!("OIDC sign-in failed: {e}");
            return error_page(StatusCode::FORBIDDEN, "The sign-in could not be verified.");
        }
    };
    if !group_allowed(&auth.oidc.allowed_groups, &groups) {
        info!(user = %name, "OIDC sign-in refused: not in an allowed group");
        return error_page(
            StatusCode::FORBIDDEN,
            "Your account is not in a group that may use adbhub.",
        );
    }
    let Some(session) = auth.issue_session(subject, name.clone()) else {
        return error_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            "No session could be issued.",
        );
    };
    info!(user = %name, "signed in with OIDC");
    let cookie = format!(
        "{SESSION_COOKIE}={session}; Max-Age={}; Path=/; HttpOnly; SameSite=Lax{}",
        auth.session_ttl.as_secs(),
        secure_attr(&headers)
    );
    redirect(
        StatusCode::SEE_OTHER,
        &pending.return_to,
        [cookie, clear_binding],
    )
}

async fn logout(State(auth): State<Arc<Auth>>, headers: HeaderMap) -> Response {
    let cookie = format!(
        "{SESSION_COOKIE}=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax{}",
        secure_attr(&headers)
    );
    let end_session = match auth.provider(false).await {
        Ok(p) => p.end_session_endpoint.clone(),
        Err(_) => None,
    };
    if let Some(mut url) = end_session.and_then(|e| Url::parse(&e).ok()) {
        url.query_pairs_mut()
            .append_pair("client_id", &auth.oidc.client_id);
        return redirect(StatusCode::SEE_OTHER, url.as_str(), [cookie]);
    }
    let mut res = (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        format!(
            "<!doctype html><meta charset=utf-8><title>Signed out</title><p>Signed out. <a href=\"{LOGIN_PATH}\">Sign in again</a></p>"
        ),
    )
        .into_response();
    if let Ok(v) = HeaderValue::from_str(&cookie) {
        res.headers_mut().append(header::SET_COOKIE, v);
    }
    res
}

/// Who is signed in (behind the middleware, so a session or token exists).
async fn me(State(auth): State<Arc<Auth>>, headers: HeaderMap) -> Response {
    let body = match auth.session(&headers) {
        Some(s) => serde_json::json!({ "user": s.name, "method": "oidc", "logout": LOGOUT_PATH }),
        None => serde_json::json!({ "user": null, "method": "token" }),
    };
    axum::Json(body).into_response()
}

// ------------------------------------------------------------------ helpers

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    rand::rng().fill_bytes(&mut buf);
    buf
}

/// Writes `contents` to `path` with mode 0600, replacing it atomically.
pub(crate) fn write_private(path: &Path, contents: &[u8]) -> Result<()> {
    use std::io::Write;
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;

    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let mut f = opts
        .open(&tmp)
        .with_context(|| format!("creating {}", tmp.display()))?;
    f.write_all(contents)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

/// The session signing key: read from `path`, or created there on first start.
fn load_or_create_key(path: &Path) -> Result<Vec<u8>> {
    if let Ok(existing) = std::fs::read_to_string(path)
        && let Ok(key) = URL_SAFE_NO_PAD.decode(existing.trim())
        && key.len() >= 32
    {
        return Ok(key);
    }
    let key = random_bytes::<32>().to_vec();
    write_private(path, URL_SAFE_NO_PAD.encode(&key).as_bytes())?;
    info!(path = %path.display(), "created a new session signing key");
    Ok(key)
}

/// A fresh API token for this run, written to `path` (0600) for local clients.
fn write_api_token(path: &Path) -> Result<String> {
    let token = URL_SAFE_NO_PAD.encode(random_bytes::<32>());
    write_private(path, token.as_bytes())?;
    Ok(token)
}

fn redirect<const N: usize>(status: StatusCode, to: &str, cookies: [String; N]) -> Response {
    let mut res = (
        status,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
    )
        .into_response();
    if let Ok(v) = HeaderValue::from_str(to) {
        res.headers_mut().insert(header::LOCATION, v);
    }
    for c in cookies {
        if let Ok(v) = HeaderValue::from_str(&c) {
            res.headers_mut().append(header::SET_COOKIE, v);
        }
    }
    res
}

fn error_page(status: StatusCode, message: &str) -> Response {
    (
        status,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        format!(
            "<!doctype html><meta charset=utf-8><title>Sign-in</title><p>{}</p><p><a href=\"{LOGIN_PATH}\">Try again</a></p>",
            html_escape(message)
        ),
    )
        .into_response()
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn secure_attr(headers: &HeaderMap) -> &'static str {
    if forwarded_https(headers) {
        "; Secure"
    } else {
        ""
    }
}

/// Whether the first `X-Forwarded-Proto` value (the proxy in front) is `https`.
pub(crate) fn forwarded_https(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .is_some_and(|p| p.trim().eq_ignore_ascii_case("https"))
}

fn is_websocket(headers: &HeaderMap) -> bool {
    headers
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
}

/// Whether the `Origin` of a request names the host it came in on. A request
/// without `Origin` (not a browser) passes.
fn same_origin(allowed: &[String], headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let Some(host) = request_host(allowed, headers) else {
        return false;
    };
    Url::parse(origin).is_ok_and(|u| {
        let origin_host = match u.port() {
            Some(p) => format!("{}:{p}", u.host_str().unwrap_or_default()),
            None => u.host_str().unwrap_or_default().to_owned(),
        };
        origin_host.eq_ignore_ascii_case(host)
    })
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|part| {
            part.trim()
                .split_once('=')
                .filter(|(n, _)| *n == name)
                .map(|(_, v)| v.to_owned())
        })
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A path to return to after signing in: only a same-origin relative path
/// (`/…`, no `//` or `/\`, no control characters), and not the sign-in
/// routes themselves; `/` for anything else.
fn sanitize_return(path: &str) -> String {
    let ok = path.starts_with('/')
        && !path.starts_with("//")
        && !path.starts_with("/\\")
        && path.len() <= 2048
        && !path.chars().any(|c| c.is_control() || c == '\\')
        && !path.starts_with("/auth/");
    if ok { path.to_owned() } else { "/".to_owned() }
}

/// The host the browser used: the first `X-Forwarded-Host` value, else
/// `Host`. With a non-empty `allowed` list, only a host on it counts.
pub(crate) fn request_host<'a>(allowed: &[String], headers: &'a HeaderMap) -> Option<&'a str> {
    let ok = |h: &&str| {
        !h.is_empty()
            && !h.contains(['/', '\\', '@', ' '])
            && (allowed.is_empty() || allowed.iter().any(|a| a.eq_ignore_ascii_case(h)))
    };
    let forwarded = headers
        .get("x-forwarded-host")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(ok);
    forwarded.or_else(|| {
        headers
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(ok)
    })
}

/// The `groups` claim of a (verified) JWT.
fn groups_of_jwt(jwt: &str) -> Option<Vec<String>> {
    let payload = jwt.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    match claims.get("groups")? {
        serde_json::Value::Array(a) => Some(
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
        ),
        serde_json::Value::String(s) => Some(vec![s.clone()]),
        _ => None,
    }
}

/// Whether one of the user's `groups` is allowed. Names compare
/// case-insensitively, and a short name (`admins`) matches the SPN of the
/// same group (`admins@id.example.com`) in either direction; two SPNs must
/// be equal.
fn group_allowed(allowed: &[String], groups: &[String]) -> bool {
    if allowed.is_empty() {
        return true;
    }
    let short = |g: &str| g.split('@').next().unwrap_or(g).to_ascii_lowercase();
    allowed.iter().any(|a| {
        let a = a.trim();
        !a.is_empty()
            && groups.iter().any(|g| {
                let g = g.trim();
                if a.eq_ignore_ascii_case(g) {
                    return true;
                }
                (!a.contains('@') || !g.contains('@')) && short(a) == short(g)
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, HeaderValue::from_str(v).unwrap());
        }
        h
    }

    fn auth() -> Auth {
        Auth {
            oidc: OidcConfig {
                issuer_url: "https://id.example.com/oauth2/openid/adbhub".into(),
                client_id: "adbhub".into(),
                client_secret_file: "/dev/null".into(),
                allowed_groups: vec![],
                allowed_hosts: vec!["adb.example.com".into()],
                session_key_file: None,
                session_ttl_hours: 1,
            },
            client_secret: "s".into(),
            session_key: vec![7; 32],
            session_ttl: Duration::from_secs(3600),
            api_token: Some("tok".into()),
            http: reqwest::Client::new(),
            provider: tokio::sync::Mutex::new(None),
            pending: Mutex::new(HashMap::new()),
        }
    }

    #[test]
    fn public_paths() {
        assert!(is_public("/api/health"));
        assert!(is_public("/auth/oidc/callback"));
        assert!(is_public("/app/zf10/org.example/sw.js"));
        assert!(!is_public("/app/zf10/org.example/manifest.webmanifest"));
        assert!(is_public("/dev/zf10/sw.js"));
        assert!(!is_public("/dev/zf10/manifest.webmanifest"));
        assert!(!is_public("/dev/zf10/icon.png"));
        assert!(!is_public("/dev/zf10/x/sw.js"));
        assert!(!is_public("/api/devices"));
        assert!(is_public("/join") && is_public("/api/join/data/abc"));
        assert!(!is_public("/api/join/data/") && !is_public("/api/join/data/a/b"));
        // Creating codes, listing and removing phones need a session.
        for path in [
            "/join/start",
            "/api/joins",
            "/api/joins/codes",
            "/api/joins/x",
            "/api/join",
        ] {
            assert!(!is_public(path), "{path}");
        }
        assert!(!is_public("/auth/me"));
        assert!(!is_public("/"));
    }

    #[test]
    fn sessions_round_trip_and_reject_tampering() {
        let a = auth();
        let cookie = a.issue_session("sub".into(), "me".into()).unwrap();
        let h = headers(&[("cookie", &format!("x=1; {SESSION_COOKIE}={cookie}"))]);
        assert_eq!(a.session(&h).unwrap().name, "me");

        let (payload, sig) = cookie.split_once('.').unwrap();
        let forged = URL_SAFE_NO_PAD.encode(br#"{"sub":"x","name":"evil","exp":99999999999}"#);
        let h = headers(&[("cookie", &format!("{SESSION_COOKIE}={forged}.{sig}"))]);
        assert!(a.session(&h).is_none());
        let h = headers(&[("cookie", &format!("{SESSION_COOKIE}={payload}.AAAA"))]);
        assert!(a.session(&h).is_none());
    }

    #[test]
    fn bearer_token() {
        let a = auth();
        assert!(a.bearer_ok(&headers(&[("authorization", "Bearer tok")])));
        assert!(!a.bearer_ok(&headers(&[("authorization", "Bearer nope")])));
        assert!(!a.bearer_ok(&HeaderMap::new()));
    }

    #[test]
    fn redirect_uri_only_for_allowed_hosts() {
        let a = auth();
        let h = headers(&[("host", "adb.example.com"), ("x-forwarded-proto", "https")]);
        assert_eq!(
            a.redirect_uri(&h).as_deref(),
            Some("https://adb.example.com/auth/oidc/callback")
        );
        let h = headers(&[("host", "evil.example.net")]);
        assert!(a.redirect_uri(&h).is_none());
        let h = headers(&[
            ("host", "adb.example.com"),
            ("x-forwarded-host", "evil.example.net"),
        ]);
        assert_eq!(
            a.redirect_uri(&h).as_deref(),
            Some("http://adb.example.com/auth/oidc/callback")
        );
    }

    #[test]
    fn websocket_origin_check() {
        let allowed = vec!["adb.example.com".to_owned()];
        let ok = headers(&[
            ("host", "adb.example.com"),
            ("origin", "https://adb.example.com"),
        ]);
        assert!(same_origin(&allowed, &ok));
        let bad = headers(&[
            ("host", "adb.example.com"),
            ("origin", "https://evil.example.net"),
        ]);
        assert!(!same_origin(&allowed, &bad));
    }

    #[test]
    fn return_paths_stay_local() {
        assert_eq!(
            sanitize_return("/device/zf10/screen"),
            "/device/zf10/screen"
        );
        assert_eq!(sanitize_return("//evil.example.net"), "/");
        assert_eq!(sanitize_return("https://evil.example.net"), "/");
        assert_eq!(sanitize_return("/auth/oidc/login"), "/");
    }

    #[test]
    fn groups_match_short_names_and_spns() {
        let g = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(group_allowed(
            &g(&["adbhub-users"]),
            &g(&["adbhub-users@id.example.com"])
        ));
        assert!(!group_allowed(
            &g(&["adbhub-users"]),
            &g(&["media@id.example.com"])
        ));
        assert!(group_allowed(&[], &[]));
    }
}
