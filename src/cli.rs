use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::adb::DeviceView;
use crate::apps::RemoteApp;
use crate::scan::api::{Outcome, Overview, ScanEvent, ScanRequest, TargetRequest};
use crate::screenshot::Shot;

/// Where a node's daemon serves its local API (see `cluster::local_api`).
pub const DEFAULT_NODE_SOCKET: &str = "/run/adbhub/node.sock";
pub const DEFAULT_URL: &str = "http://127.0.0.1:8080";

/// The URL to use when none is given: a node's local socket when there is one.
pub fn default_url() -> String {
    if std::path::Path::new(DEFAULT_NODE_SOCKET).exists() {
        format!("unix:{DEFAULT_NODE_SOCKET}")
    } else {
        DEFAULT_URL.to_owned()
    }
}

/// `GET /api/node` of the local socket (more fields are ignored).
#[derive(Debug, Clone, Deserialize)]
pub struct NodeInfo {
    pub adb_addr: String,
}

/// Body of `POST .../declaroid/apply`.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ApplyRequest {
    pub enforce_only: Vec<String>,
    pub only: Vec<String>,
    pub packages: Vec<String>,
}

#[derive(Clone)]
pub struct HubClient {
    base: String,
    /// The node's unix socket (`unix:/path` URL) instead of HTTP.
    socket: Option<PathBuf>,
    http: reqwest::Client,
}

const SOCKET_TIMEOUT: Duration = Duration::from_secs(15);
/// A scan on a node's socket answers when it is done.
const SCAN_SOCKET_TIMEOUT: Duration = Duration::from_secs(120);

/// A minimal HTTP/1.1 exchange over a unix socket: `(status, body)`.
async fn unix_request(
    socket: &std::path::Path,
    method: &str,
    path: &str,
) -> Result<(u16, Vec<u8>)> {
    unix_request_for(socket, method, path, SOCKET_TIMEOUT).await
}

async fn unix_request_for(
    socket: &std::path::Path,
    method: &str,
    path: &str,
    timeout: Duration,
) -> Result<(u16, Vec<u8>)> {
    let exchange = async {
        let mut stream = tokio::net::UnixStream::connect(socket)
            .await
            .with_context(|| format!("connecting to {}", socket.display()))?;
        stream
            .write_all(
                format!(
                    "{method} {path} HTTP/1.1\r\nHost: adbhub\r\nAccept: application/json\r\n\
                     Content-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .as_bytes(),
            )
            .await?;
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await?;
        parse_http_response(&raw)
    };
    tokio::time::timeout(timeout, exchange)
        .await
        .context("the node daemon did not answer in time")?
}

/// Split an HTTP/1.1 response into its status and (de-chunked) body.
fn parse_http_response(raw: &[u8]) -> Result<(u16, Vec<u8>)> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .context("malformed response from the node daemon")?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .context("malformed status line from the node daemon")?;
    let chunked = lines.any(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("transfer-encoding:") && l.contains("chunked")
    });
    let body = &raw[split + 4..];
    if !chunked {
        return Ok((status, body.to_vec()));
    }
    let mut out = Vec::new();
    let mut rest = body;
    loop {
        let eol = rest
            .windows(2)
            .position(|w| w == b"\r\n")
            .context("truncated chunked body")?;
        let size = usize::from_str_radix(
            String::from_utf8_lossy(&rest[..eol])
                .split(';')
                .next()
                .unwrap_or("")
                .trim(),
            16,
        )
        .context("bad chunk size")?;
        rest = &rest[eol + 2..];
        if size == 0 {
            return Ok((status, out));
        }
        anyhow::ensure!(rest.len() >= size + 2, "truncated chunked body");
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
}

/// The error text of a JSON `{"error": ...}` body, else the raw body.
fn error_text(body: &[u8]) -> String {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_owned))
        .unwrap_or_else(|| String::from_utf8_lossy(body).trim().to_owned())
}

impl HubClient {
    /// A client for the daemon at `base`; sends the API token from
    /// `token_file` (or `ADBHUB_TOKEN`) as a bearer token when there is one.
    pub fn new(base: &str, token_file: &std::path::Path) -> Self {
        let token = std::env::var("ADBHUB_TOKEN")
            .ok()
            .or_else(|| std::fs::read_to_string(token_file).ok())
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());
        let mut headers = reqwest::header::HeaderMap::new();
        if let Some(token) = token
            && let Ok(mut value) =
                reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
        {
            value.set_sensitive(true);
            headers.insert(reqwest::header::AUTHORIZATION, value);
        }
        Self {
            base: base.trim_end_matches('/').to_owned(),
            socket: base.strip_prefix("unix:").map(PathBuf::from),
            http: reqwest::Client::builder()
                .default_headers(headers)
                .build()
                .unwrap_or_default(),
        }
    }

    /// Talking to a node's local socket rather than a hub over HTTP.
    pub fn is_node(&self) -> bool {
        self.socket.is_some()
    }

    /// Host of the HTTP URL (the hub, when not on a node socket).
    pub fn http_host(&self) -> Option<String> {
        let rest = self.base.split_once("://")?.1;
        let authority = rest.split('/').next()?;
        let host = authority.rsplit_once(':').map_or(authority, |(h, p)| {
            if p.parse::<u16>().is_ok() {
                h
            } else {
                authority
            }
        });
        Some(
            host.trim_start_matches('[')
                .trim_end_matches(']')
                .to_owned(),
        )
    }

    async fn socket_json<T: serde::de::DeserializeOwned>(
        &self,
        socket: &std::path::Path,
        method: &str,
        path: &str,
    ) -> Result<T> {
        let (status, body) = unix_request(socket, method, path).await?;
        anyhow::ensure!(status < 400, "{}", error_text(&body));
        serde_json::from_slice(&body).with_context(|| format!("decoding {path} response"))
    }

    /// The node daemon's own status (node socket only).
    pub async fn node_info(&self) -> Result<NodeInfo> {
        let socket = self.socket.as_deref().context("not a node socket")?;
        self.socket_json(socket, "GET", "/api/node").await
    }

    /// A loopback port relaying adb connections to `device` through the cluster
    /// channel (node socket only).
    pub async fn proxy_port(&self, device: &str) -> Result<u16> {
        #[derive(Deserialize)]
        struct Port {
            port: u16,
        }
        let socket = self.socket.as_deref().context("not a node socket")?;
        let path = format!("/api/devices/{device}/proxy");
        Ok(self.socket_json::<Port>(socket, "POST", &path).await?.port)
    }

    /// The relay ports open on this node, by device ID (node socket only).
    pub async fn relays(&self) -> Result<std::collections::HashMap<String, u16>> {
        let socket = self.socket.as_deref().context("not a node socket")?;
        self.socket_json(socket, "GET", "/api/relays").await
    }

    fn require_http(&self) -> Result<()> {
        anyhow::ensure!(
            self.socket.is_none(),
            "this command needs the hub's HTTP API: set ADBHUB_URL (or --url) to the hub"
        );
        Ok(())
    }

    pub async fn devices(&self) -> Result<Vec<DeviceView>> {
        if let Some(socket) = &self.socket {
            return self.socket_json(socket, "GET", "/api/devices").await;
        }
        let url = format!("{}/api/devices", self.base);
        self.http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?
            .error_for_status()?
            .json()
            .await
            .context("decoding /api/devices response")
    }

    pub async fn apps(&self, device: &str, refresh: bool) -> Result<Vec<RemoteApp>> {
        self.require_http()?;
        let url = format!("{}/api/devices/{device}/apps?refresh={refresh}", self.base);
        self.http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?
            .error_for_status()?
            .json()
            .await
            .context("decoding /api/devices/:id/apps response")
    }

    /// How often the hub refreshed the app list of `device` since it started
    /// (`GET /api/devices/{id}/apps/generation`): a change means the list
    /// has to be fetched again.
    pub async fn apps_generation(&self, device: &str) -> Result<u64> {
        self.require_http()?;
        let url = format!("{}/api/devices/{device}/apps/generation", self.base);
        let v: serde_json::Value = self
            .http
            .get(&url)
            .timeout(Duration::from_secs(4))
            .send()
            .await
            .with_context(|| format!("GET {url}"))?
            .error_for_status()?
            .json()
            .await
            .context("decoding the app list generation")?;
        v["generation"].as_u64().context("no generation")
    }

    /// A full-size screenshot taken by the hub (`GET /api/devices/{id}/screenshot`).
    pub async fn screenshot(&self, device: &str, mode: crate::screenshot::Mode) -> Result<Shot> {
        self.require_http()?;
        let url = format!(
            "{}/api/devices/{device}/screenshot?mode={}&full=1",
            self.base,
            mode.as_str()
        );
        let resp = self
            .http
            .get(&url)
            .timeout(Duration::from_secs(60))
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        let status = resp.status();
        let header = |name: &str| {
            resp.headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned()
        };
        let (method, reason) = (header("x-screenshot-method"), header("x-screenshot-reason"));
        let body = resp.bytes().await?;
        anyhow::ensure!(status.is_success(), "{}", error_text(&body));
        Ok(Shot {
            png: body.to_vec(),
            method: if method == "scrcpy" {
                crate::screenshot::Method::Scrcpy
            } else {
                crate::screenshot::Method::Screencap
            },
            reason,
        })
    }

    /// The hub's stored last screen-on picture of `device` (JPEG) and when it was
    /// taken (Unix seconds); `None` when there is none. Never touches the device.
    pub async fn lastshot(&self, device: &str) -> Result<Option<(Vec<u8>, u64)>> {
        self.require_http()?;
        let url = format!("{}/api/devices/{device}/lastshot", self.base);
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        let status = resp.status();
        let at = resp
            .headers()
            .get("x-shot-at")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());
        let body = resp.bytes().await?;
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        anyhow::ensure!(status.is_success(), "{}", error_text(&body));
        Ok(Some((body.to_vec(), at.unwrap_or(0))))
    }

    /// The icon settings of a device's app (or of one remote app, with `pkg`).
    pub async fn pwa_icon(&self, device: &str, pkg: Option<&str>) -> Result<crate::pwa_icon::View> {
        self.require_http()?;
        let resp = self
            .http
            .get(self.pwa_icon_url(device, pkg, ""))
            .send()
            .await?;
        Self::pwa_icon_view(resp).await
    }

    pub async fn pwa_icon_set(
        &self,
        device: &str,
        pkg: Option<&str>,
        patch: &crate::pwa_icon::Patch,
    ) -> Result<crate::pwa_icon::View> {
        self.require_http()?;
        let resp = self
            .http
            .put(self.pwa_icon_url(device, pkg, ""))
            .json(patch)
            .send()
            .await?;
        Self::pwa_icon_view(resp).await
    }

    /// Upload the picture; the hub validates it and stores it as a PNG.
    pub async fn pwa_icon_upload(
        &self,
        device: &str,
        pkg: Option<&str>,
        image: Vec<u8>,
    ) -> Result<crate::pwa_icon::View> {
        self.require_http()?;
        let resp = self
            .http
            .post(self.pwa_icon_url(device, pkg, "/image"))
            .body(image)
            .send()
            .await?;
        Self::pwa_icon_view(resp).await
    }

    /// Back to the device photo (or the app's own icon).
    pub async fn pwa_icon_reset(
        &self,
        device: &str,
        pkg: Option<&str>,
    ) -> Result<crate::pwa_icon::View> {
        self.require_http()?;
        let resp = self
            .http
            .delete(self.pwa_icon_url(device, pkg, "/image"))
            .send()
            .await?;
        Self::pwa_icon_view(resp).await
    }

    fn pwa_icon_url(&self, device: &str, pkg: Option<&str>, tail: &str) -> String {
        use crate::web::device_pwa::path_segment;
        let device = path_segment(device);
        match pkg {
            Some(pkg) => format!(
                "{}/api/devices/{device}/apps/{}/pwa-icon{tail}",
                self.base,
                path_segment(pkg)
            ),
            None => format!("{}/api/devices/{device}/pwa-icon{tail}", self.base),
        }
    }

    async fn pwa_icon_view(resp: reqwest::Response) -> Result<crate::pwa_icon::View> {
        let status = resp.status();
        let bytes = resp.bytes().await?;
        anyhow::ensure!(status.is_success(), "{}", error_text(&bytes));
        serde_json::from_slice(&bytes).context("decoding the icon settings")
    }

    /// A request body that streams the file at `path`; `sent` counts the bytes
    /// handed to the connection. Returns the body, the file name and its size.
    async fn file_body(
        path: &std::path::Path,
        sent: std::sync::Arc<std::sync::atomic::AtomicU64>,
    ) -> Result<(reqwest::Body, String, u64)> {
        use std::sync::atomic::Ordering;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .with_context(|| format!("{} has no usable file name", path.display()))?
            .to_owned();
        let file = tokio::fs::File::open(path)
            .await
            .with_context(|| format!("opening {}", path.display()))?;
        let size = file.metadata().await?.len();
        let body = reqwest::Body::wrap_stream(futures_util::stream::unfold(
            (file, sent),
            |(mut file, sent)| async move {
                let mut buf = vec![0u8; 64 * 1024];
                match file.read(&mut buf).await {
                    Ok(0) => None,
                    Ok(n) => {
                        buf.truncate(n);
                        sent.fetch_add(n as u64, Ordering::Relaxed);
                        Some((Ok::<_, std::io::Error>(buf), (file, sent)))
                    }
                    Err(e) => Some((Err(e), (file, sent))),
                }
            },
        ));
        Ok((body, name, size))
    }

    /// Uploads the APK or bundle at `path` to the hub, which reads what it
    /// holds and keeps it for the install (`POST /api/apk/inspect`). With a
    /// `device` the answer also says how the app compares with it.
    pub async fn inspect_upload(
        &self,
        device: Option<&str>,
        path: &std::path::Path,
        sent: std::sync::Arc<std::sync::atomic::AtomicU64>,
    ) -> Result<crate::apk::api::UploadInfo> {
        self.require_http()?;
        let (body, name, size) = Self::file_body(path, sent).await?;
        let url = format!("{}/api/apk/inspect", self.base);
        let mut query = vec![("name", name.as_str())];
        if let Some(d) = device {
            query.push(("device", d));
        }
        let resp = self
            .http
            .post(&url)
            .query(&query)
            .header(reqwest::header::CONTENT_LENGTH, size)
            .body(body)
            .send()
            .await
            .with_context(|| format!("POST {url}"))?;
        let status = resp.status();
        let bytes = resp.bytes().await?;
        anyhow::ensure!(status.is_success(), "{}", error_text(&bytes));
        serde_json::from_slice(&bytes).context("decoding the inspect response")
    }

    /// Installs the uploads `tokens` on `device`; one result per app.
    pub async fn install_staged(
        &self,
        device: &str,
        tokens: &[String],
        opts: crate::apps::install::InstallOpts,
    ) -> Result<Vec<crate::apk::api::InstallResultInfo>> {
        self.require_http()?;
        let url = format!("{}/api/devices/{device}/install", self.base);
        let mut query: Vec<(&str, &str)> = tokens.iter().map(|t| ("stage", t.as_str())).collect();
        query.extend([
            ("replace", if opts.replace { "1" } else { "0" }),
            ("downgrade", if opts.downgrade { "1" } else { "0" }),
            ("grant", if opts.grant { "1" } else { "0" }),
        ]);
        let resp = self
            .http
            .post(&url)
            .query(&query)
            .send()
            .await
            .with_context(|| format!("POST {url}"))?;
        let status = resp.status();
        let bytes = resp.bytes().await?;
        anyhow::ensure!(status.is_success(), "{}", error_text(&bytes));
        let parsed: crate::apk::api::InstallResponse =
            serde_json::from_slice(&bytes).context("decoding the install response")?;
        Ok(parsed.results)
    }

    /// Drops an upload that will not be installed.
    pub async fn discard_upload(&self, token: &str) -> Result<()> {
        self.require_http()?;
        let url = format!("{}/api/apk/inspect/{token}", self.base);
        self.http
            .delete(&url)
            .send()
            .await
            .with_context(|| format!("DELETE {url}"))?
            .error_for_status()?;
        Ok(())
    }

    /// Every installed package with its version and enabled state.
    pub async fn inventory(&self, device: &str) -> Result<Vec<crate::apps::inventory::AppFacts>> {
        self.require_http()?;
        let url = format!("{}/api/devices/{device}/apps/inventory", self.base);
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        let status = resp.status();
        let bytes = resp.bytes().await?;
        anyhow::ensure!(status.is_success(), "{}", error_text(&bytes));
        serde_json::from_slice(&bytes).context("decoding the app inventory")
    }

    /// Starts an admin action (`force_stop`, `uninstall`, ...) as a hub job
    /// and returns at once. The hub runs it whether or not this client waits.
    pub async fn app_job_start(
        &self,
        device: &str,
        action: &str,
        packages: &[String],
    ) -> Result<crate::apps::jobs::JobView> {
        self.require_http()?;
        let url = format!("{}/api/devices/{device}/apps/actions", self.base);
        let resp = self
            .http
            .post(&url)
            .json(&serde_json::json!({ "action": action, "packages": packages }))
            .send()
            .await
            .with_context(|| format!("POST {url}"))?;
        let status = resp.status();
        let bytes = resp.bytes().await?;
        anyhow::ensure!(status.is_success(), "{}", error_text(&bytes));
        serde_json::from_slice(&bytes).context("decoding the app job")
    }

    /// One job, or an error once the hub forgot it.
    pub async fn app_job(&self, job: &str) -> Result<crate::apps::jobs::JobView> {
        self.require_http()?;
        let url = format!("{}/api/apps/jobs/{job}", self.base);
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        let status = resp.status();
        let bytes = resp.bytes().await?;
        anyhow::ensure!(status.is_success(), "{}", error_text(&bytes));
        serde_json::from_slice(&bytes).context("decoding the app job")
    }

    /// Running and recent jobs, of one device or of all.
    pub async fn app_jobs(&self, device: Option<&str>) -> Result<Vec<crate::apps::jobs::JobView>> {
        self.require_http()?;
        let url = match device {
            Some(d) => format!("{}/api/devices/{d}/apps/jobs", self.base),
            None => format!("{}/api/apps/jobs", self.base),
        };
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        let status = resp.status();
        let bytes = resp.bytes().await?;
        anyhow::ensure!(status.is_success(), "{}", error_text(&bytes));
        serde_json::from_slice(&bytes).context("decoding the app jobs")
    }

    /// Runs an admin action and waits for its end, telling `progress` about
    /// every finished item.
    pub async fn app_action_with(
        &self,
        device: &str,
        action: &str,
        packages: &[String],
        mut progress: impl FnMut(&crate::apps::jobs::JobItem),
    ) -> Result<Vec<crate::apps::admin::AppActionResult>> {
        use crate::apps::jobs::ItemState;
        let mut job = self.app_job_start(device, action, packages).await?;
        let mut told = std::collections::BTreeSet::new();
        let mut misses = 0;
        loop {
            for item in job.items.iter().filter(|i| i.state == ItemState::Done) {
                if told.insert(item.package.clone()) {
                    progress(item);
                }
            }
            if job.done {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            match self.app_job(&job.id).await {
                Ok(j) => {
                    misses = 0;
                    job = j;
                }
                Err(err) => {
                    misses += 1;
                    anyhow::ensure!(misses < 10, "lost the job {}: {err:#}", job.id);
                }
            }
        }
        Ok(job
            .items
            .into_iter()
            .map(|i| crate::apps::admin::AppActionResult {
                package: i.package,
                ok: i.ok,
                output: i.output,
            })
            .collect())
    }

    /// Runs an admin action on apps and waits for the results.
    pub async fn app_action(
        &self,
        device: &str,
        action: &str,
        packages: &[String],
    ) -> Result<Vec<crate::apps::admin::AppActionResult>> {
        self.app_action_with(device, action, packages, |_| {}).await
    }

    /// GET /api/devices/{id}/declaroid/app/{pkg}: config, lock and bundle facts of one package.
    pub async fn declaroid_app_detail(
        &self,
        device: &str,
        pkg: &str,
    ) -> Result<crate::declaroid::detail::AppDetail> {
        self.require_http()?;
        let url = format!("{}/api/devices/{device}/declaroid/app/{pkg}", self.base);
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        let status = resp.status();
        let bytes = resp.bytes().await?;
        anyhow::ensure!(status.is_success(), "{}", error_text(&bytes));
        serde_json::from_slice(&bytes).context("decoding the declaroid app detail")
    }

    /// GET /api/devices/{id}/declaroid/plan: the parsed read-only plan, with the
    /// apps `apply --enforce` would remove included.
    pub async fn declaroid_plan(&self, device: &str) -> Result<crate::declaroid::Plan> {
        self.require_http()?;
        let url = format!("{}/api/devices/{device}/declaroid/plan", self.base);
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        let status = resp.status();
        let bytes = resp.bytes().await?;
        anyhow::ensure!(status.is_success(), "{}", error_text(&bytes));
        serde_json::from_slice(&bytes).context("decoding the declaroid plan")
    }

    /// Streams `declaroid diff --full` as text (declaroid without `--json`).
    pub async fn declaroid_diff_text(&self, device: &str) -> Result<()> {
        self.require_http()?;
        let url = format!(
            "{}/api/devices/{device}/declaroid/diff?full=true",
            self.base
        );
        let resp = self.http.get(&url).send().await?.error_for_status()?;
        self.print_declaroid_stream(resp).await
    }

    /// Starts an apply (or a part of it) as a hub job and follows its output.
    /// Ctrl-C only stops the watching: the job goes on on the hub. A request
    /// identical to a running one joins it. Apps not in the config are removed
    /// only when listed in `req.enforce_only`.
    pub async fn declaroid_apply(&self, device: &str, req: &ApplyRequest) -> Result<()> {
        self.require_http()?;
        let url = format!("{}/api/devices/{device}/declaroid/apply", self.base);
        let resp = self.http.post(&url).json(req).send().await?;
        let status = resp.status();
        let bytes = resp.bytes().await?;
        if !status.is_success() {
            anyhow::bail!("{}", error_text(&bytes));
        }
        let job: crate::declaroid::jobs::JobView = serde_json::from_slice(&bytes)?;
        eprintln!("job {} (it keeps running if you stop watching)", job.id);
        let url = format!("{}/api/declaroid/jobs/{}/stream", self.base, job.id);
        let resp = self.http.get(&url).send().await?;
        anyhow::ensure!(resp.status().is_success(), "GET {url}: {}", resp.status());
        self.print_declaroid_stream(resp).await
    }

    pub async fn declaroid_jobs(
        &self,
        device: Option<&str>,
    ) -> Result<Vec<crate::declaroid::jobs::JobView>> {
        self.require_http()?;
        let url = match device {
            Some(d) => format!("{}/api/devices/{d}/declaroid/jobs", self.base),
            None => format!("{}/api/declaroid/jobs", self.base),
        };
        let resp = self.http.get(&url).send().await?;
        let status = resp.status();
        let bytes = resp.bytes().await?;
        anyhow::ensure!(status.is_success(), "{}", error_text(&bytes));
        Ok(serde_json::from_slice(&bytes)?)
    }

    async fn print_declaroid_stream(&self, resp: reqwest::Response) -> Result<()> {
        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        // A progress line is on screen without its newline.
        let mut in_progress = false;
        while let Some(chunk) = stream.next().await {
            let bytes = chunk?;
            buf.push_str(&String::from_utf8_lossy(&bytes));
            while let Some(pos) = buf.find('\n') {
                let line = buf[..pos].trim_end_matches('\r').to_owned();
                buf.drain(..=pos);
                if let Some(data) = line.strip_prefix("data: ") {
                    if let Some(code) = data.strip_prefix("__EXIT__:") {
                        if code != "0" {
                            if in_progress {
                                println!();
                            }
                            anyhow::bail!("declaroid exited with status {code}");
                        }
                    } else if let Some(err) = data.strip_prefix("__ERROR__:") {
                        anyhow::bail!("declaroid error: {err}");
                    } else if data.starts_with("__MODE__:") {
                        // Stream mode marker for the web UI; nothing to print.
                    } else if let Some(text) = data.strip_prefix("__PROGRESS__:") {
                        // Overwrite the previous progress line in place.
                        print!("\r\x1b[K{text}");
                        let _ = std::io::Write::flush(&mut std::io::stdout());
                        in_progress = true;
                    } else if let Some(text) = data.strip_prefix("__FINAL__:") {
                        println!("\r\x1b[K{text}");
                        in_progress = false;
                    } else {
                        if in_progress {
                            println!();
                            in_progress = false;
                        }
                        println!("{data}");
                    }
                }
            }
        }
        if in_progress {
            println!();
        }
        Ok(())
    }
}

/// Escape a value for a query string (a few characters stay as they are).
fn query_escape(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'.' | b'/' | b',' | b':' | b'-' | b'_' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Escape a value for one segment of a URL path (a `/` is escaped too).
fn segment_escape(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'.' | b'-' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// An app or channel the notification view hides as a whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HideRule {
    App(String),
    /// `package:channel`
    Channel(String),
}

/// What a device's notification view hides (`GET .../notifications/rules`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct NotifRules {
    #[serde(default)]
    pub notifications: Vec<String>,
    #[serde(default)]
    pub apps: Vec<String>,
    #[serde(default)]
    pub channels: Vec<String>,
    #[serde(default)]
    pub system_packages: Vec<String>,
}

/// Splits a server-sent event stream into `(event, data)` pairs.
#[derive(Default)]
pub struct SseParser {
    buf: String,
    event: String,
    data: Vec<String>,
}

impl SseParser {
    pub fn push(&mut self, chunk: &str) -> Vec<(String, String)> {
        self.buf.push_str(chunk);
        let mut out = Vec::new();
        while let Some(pos) = self.buf.find('\n') {
            let line = self.buf[..pos].trim_end_matches('\r').to_owned();
            self.buf.drain(..=pos);
            if line.is_empty() {
                if !self.data.is_empty() || !self.event.is_empty() {
                    let name = std::mem::take(&mut self.event);
                    let data = std::mem::take(&mut self.data).join("\n");
                    out.push((
                        if name.is_empty() {
                            "message".to_owned()
                        } else {
                            name
                        },
                        data,
                    ));
                }
            } else if let Some(v) = line.strip_prefix("event:") {
                self.event = v.trim().to_owned();
            } else if let Some(v) = line.strip_prefix("data:") {
                self.data.push(v.strip_prefix(' ').unwrap_or(v).to_owned());
            }
        }
        out
    }
}

/// A cluster node as the CLI lists it (completion of `--node`).
#[derive(Debug, Clone, Deserialize)]
pub struct NodeName {
    pub name: String,
    #[serde(default)]
    pub up: bool,
}

impl HubClient {
    async fn http_json<T: serde::de::DeserializeOwned>(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&impl serde::Serialize>,
    ) -> Result<T> {
        let url = format!("{}{path}", self.base);
        let mut req = self.http.request(method, &url);
        if let Some(body) = body {
            req = req.json(body);
        }
        let resp = req.send().await.with_context(|| url.clone())?;
        let status = resp.status();
        let bytes = resp.bytes().await?;
        anyhow::ensure!(status.is_success(), "{}", error_text(&bytes));
        serde_json::from_slice(&bytes).with_context(|| format!("decoding {path} response"))
    }

    /// Unlock `device` with the PIN the hub has for it (`POST /api/devices/{id}/unlock`).
    pub async fn unlock(&self, device: &str) -> Result<()> {
        self.require_http()?;
        let path = format!("/api/devices/{}/unlock", query_escape(device));
        let _: serde_json::Value = self
            .http_json(reqwest::Method::POST, &path, None::<&()>)
            .await?;
        Ok(())
    }

    /// `adb disconnect` the network connection of `device` on the adb server
    /// that holds it (`POST /api/devices/{id}/disconnect`); the reply message.
    pub async fn disconnect(&self, device: &str) -> Result<String> {
        self.require_http()?;
        let path = format!("/api/devices/{}/disconnect", query_escape(device));
        let v: serde_json::Value = self
            .http_json(reqwest::Method::POST, &path, None::<&()>)
            .await?;
        Ok(v["message"].as_str().unwrap_or_default().to_owned())
    }

    /// The phones that joined with the helper app.
    pub async fn joins(&self) -> Result<Vec<crate::join::JoinedView>> {
        self.require_http()?;
        self.http_json(reqwest::Method::GET, "/api/joins", None::<&()>)
            .await
    }

    /// A one-time join code, for a phone that is `device` (`None`: a new one).
    pub async fn join_code(&self, device: Option<&str>) -> Result<crate::web::CodeReply> {
        self.require_http()?;
        let body = crate::web::CodeRequest {
            device: device.map(str::to_owned),
        };
        self.http_json(reqwest::Method::POST, "/api/joins/codes", Some(&body))
            .await
    }

    /// Revoke a joined phone.
    pub async fn join_remove(&self, id: &str) -> Result<()> {
        self.require_http()?;
        let path = format!("/api/joins/{}", query_escape(id));
        let _: serde_json::Value = self
            .http_json(reqwest::Method::DELETE, &path, None::<&()>)
            .await?;
        Ok(())
    }

    /// The cached scan results (this node's own on a node socket).
    pub async fn scan_overview(&self) -> Result<Overview> {
        if let Some(socket) = &self.socket {
            return self.socket_json(socket, "GET", "/api/scan").await;
        }
        self.http_json(reqwest::Method::GET, "/api/scan", None::<&()>)
            .await
    }

    /// Scan and wait for the results, handing every event to `on_event` as it comes.
    pub async fn scan_run(
        &self,
        req: &ScanRequest,
        mut on_event: impl FnMut(&ScanEvent),
    ) -> Result<Outcome> {
        if let Some(socket) = &self.socket {
            anyhow::ensure!(
                req.host.is_none(),
                "--node needs the hub: this is a node's own socket, it scans its own networks"
            );
            let path = format!(
                "/api/scan?subnets={}&ports={}",
                query_escape(&req.opts.subnets.join(",")),
                req.opts
                    .ports
                    .iter()
                    .map(u16::to_string)
                    .collect::<Vec<_>>()
                    .join(",")
            );
            // A scan can take longer than a plain request.
            let (status, body) =
                unix_request_for(socket, "POST", &path, SCAN_SOCKET_TIMEOUT).await?;
            anyhow::ensure!(status < 400, "{}", error_text(&body));
            let outcome: Outcome =
                serde_json::from_slice(&body).context("decoding the scan results")?;
            on_event(&ScanEvent::Result(outcome.clone()));
            return Ok(outcome);
        }
        let url = format!("{}/api/scan", self.base);
        let resp = self
            .http
            .post(&url)
            .json(req)
            .send()
            .await
            .with_context(|| format!("POST {url}"))?;
        if !resp.status().is_success() {
            let bytes = resp.bytes().await?;
            anyhow::bail!("{}", error_text(&bytes));
        }
        let mut stream = resp.bytes_stream();
        let mut parser = SseParser::default();
        let mut outcome = None;
        while let Some(chunk) = stream.next().await {
            for (name, data) in parser.push(&String::from_utf8_lossy(&chunk?)) {
                let Some(event) = ScanEvent::from_sse(&name, &data) else {
                    continue;
                };
                on_event(&event);
                match event {
                    ScanEvent::Result(o) => outcome = Some(o),
                    ScanEvent::Error(e) => anyhow::bail!("{e}"),
                    ScanEvent::Progress(_) => {}
                }
            }
        }
        outcome.context("the scan ended without results")
    }

    /// Dismiss (or restore) a scan result.
    pub async fn scan_dismiss(&self, host: Option<&str>, target: &str, undo: bool) -> Result<()> {
        if let Some(socket) = &self.socket {
            anyhow::ensure!(host.is_none(), "--node needs the hub");
            let path = format!(
                "/api/scan/dismiss?target={}&undo={undo}",
                query_escape(target)
            );
            let _: serde_json::Value = self.socket_json(socket, "POST", &path).await?;
            return Ok(());
        }
        let body = TargetRequest {
            host: host.map(str::to_owned),
            target: target.to_owned(),
            undo,
        };
        let _: serde_json::Value = self
            .http_json(reqwest::Method::POST, "/api/scan/dismiss", Some(&body))
            .await?;
        Ok(())
    }

    /// `adb connect` a scan result on `host`'s adb server; the adb server's message.
    pub async fn scan_connect(&self, host: Option<&str>, target: &str) -> Result<String> {
        let value: serde_json::Value = if let Some(socket) = &self.socket {
            anyhow::ensure!(host.is_none(), "--node needs the hub");
            let path = format!("/api/scan/connect?target={}", query_escape(target));
            self.socket_json(socket, "POST", &path).await?
        } else {
            let body = TargetRequest {
                host: host.map(str::to_owned),
                target: target.to_owned(),
                undo: false,
            };
            self.http_json(reqwest::Method::POST, "/api/scan/connect", Some(&body))
                .await?
        };
        Ok(value["message"].as_str().unwrap_or("connected").to_owned())
    }

    /// Pair with a device (`adb pair`), on `host`'s adb server.
    pub async fn pair(&self, host: Option<&str>, target: &str, code: &str) -> Result<String> {
        self.require_http()?;
        let body = serde_json::json!({ "target": target, "code": code, "server": host });
        let value: serde_json::Value = self
            .http_json(reqwest::Method::POST, "/api/adb/pair", Some(&body))
            .await?;
        Ok(value["message"].as_str().unwrap_or("paired").to_owned())
    }

    /// The cluster nodes (this node alone on a node socket).
    pub async fn nodes(&self) -> Result<Vec<NodeName>> {
        if let Some(socket) = &self.socket {
            #[derive(Deserialize)]
            struct Me {
                name: String,
                #[serde(default)]
                up: bool,
            }
            let me: Me = self.socket_json(socket, "GET", "/api/node").await?;
            return Ok(vec![NodeName {
                name: me.name,
                up: me.up,
            }]);
        }
        self.http_json(reqwest::Method::GET, "/api/cluster", None::<&()>)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_and_chunked_responses() {
        let plain = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n[]";
        assert_eq!(parse_http_response(plain).unwrap(), (200, b"[]".to_vec()));
        let chunked = b"HTTP/1.1 502 Bad Gateway\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n{\"er\r\n6\r\nror\":1\r\n0\r\n\r\n";
        let (status, body) = parse_http_response(chunked).unwrap();
        assert_eq!(status, 502);
        assert_eq!(body, b"{\"error\":1");
        assert!(parse_http_response(b"garbage").is_err());
    }

    #[test]
    fn sse_events_are_split_across_chunks() {
        let mut p = SseParser::default();
        let mut got = p.push("event: progress\ndata: {\"a\":1}\n\nevent: do");
        got.extend(p.push("ne\ndata: {}\n\n: keep-alive\n\ndata: x\r\n\r\n"));
        assert_eq!(
            got,
            [
                ("progress".to_owned(), "{\"a\":1}".to_owned()),
                ("done".to_owned(), "{}".to_owned()),
                ("message".to_owned(), "x".to_owned()),
            ]
        );
    }

    #[test]
    fn query_values_are_escaped() {
        assert_eq!(
            query_escape("10.0.0.0/24,192.168.1.0/24"),
            "10.0.0.0/24,192.168.1.0/24"
        );
        assert_eq!(query_escape("a b&c"), "a%20b%26c");
    }

    #[test]
    fn error_text_prefers_the_json_error() {
        assert_eq!(error_text(br#"{"error":"nope"}"#), "nope");
        assert_eq!(error_text(b"plain\n"), "plain");
    }

    #[test]
    fn http_host_and_socket_urls() {
        let token = std::path::Path::new("/nonexistent");
        let c = HubClient::new("http://hub.example:8080/", token);
        assert_eq!(c.http_host().as_deref(), Some("hub.example"));
        assert!(!c.is_node());
        let c = HubClient::new("http://[fd7a::1]:8080", token);
        assert_eq!(c.http_host().as_deref(), Some("fd7a::1"));
        let c = HubClient::new("unix:/run/adbhub/node.sock", token);
        assert!(c.is_node());
        assert_eq!(c.http_host(), None);
    }
}

/// What the notification list shows (`adbhub notifications`, the TUI view).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NotifFilter {
    pub show_hidden: bool,
    pub hide_silent: bool,
    pub hide_system: bool,
}

impl HubClient {
    /// The device's notifications as the hub's view shows them.
    pub async fn notifications(
        &self,
        device: &str,
        filter: NotifFilter,
    ) -> Result<Vec<crate::notifications::Item>> {
        self.require_http()?;
        let path = format!(
            "/api/devices/{}/notifications?show_hidden={}&hide_silent={}&hide_system={}",
            segment_escape(device),
            filter.show_hidden,
            filter.hide_silent,
            filter.hide_system
        );
        self.http_json(reqwest::Method::GET, &path, None::<&()>)
            .await
    }

    /// The notifications, apps and channels the view hides.
    pub async fn notification_rules(&self, device: &str) -> Result<NotifRules> {
        self.require_http()?;
        let path = format!(
            "/api/devices/{}/notifications/rules",
            segment_escape(device)
        );
        self.http_json(reqwest::Method::GET, &path, None::<&()>)
            .await
    }

    /// Hides (or shows again) one notification, by its key.
    pub async fn hide_notification(&self, device: &str, key: &str, hide: bool) -> Result<()> {
        self.require_http()?;
        let path = format!(
            "/api/devices/{}/notifications/{}/{}",
            segment_escape(device),
            segment_escape(key),
            if hide { "hide" } else { "unhide" }
        );
        let _: serde_json::Value = self
            .http_json(reqwest::Method::POST, &path, None::<&()>)
            .await?;
        Ok(())
    }

    /// Dismisses one notification on the device (the hub's browser-notification
    /// command route).
    pub async fn dismiss_notification(&self, device: &str, key: &str) -> Result<()> {
        self.require_http()?;
        let url = format!(
            "{}/api/devices/{}/notifications/command",
            self.base,
            segment_escape(device)
        );
        let resp = self
            .http
            .post(&url)
            .json(&serde_json::json!({ "cmd": "dismiss", "key": key }))
            .send()
            .await
            .with_context(|| url.clone())?;
        let status = resp.status();
        let body = resp.bytes().await?;
        anyhow::ensure!(status.is_success(), "{}", error_text(&body));
        Ok(())
    }

    /// Hides (or shows again) a whole app or channel.
    pub async fn hide_rule(&self, device: &str, rule: &HideRule, hide: bool) -> Result<()> {
        self.require_http()?;
        let path = format!(
            "/api/devices/{}/notifications/rules/{}",
            segment_escape(device),
            if hide { "hide" } else { "unhide" }
        );
        let body = match rule {
            HideRule::App(pkg) => serde_json::json!({ "app": pkg }),
            HideRule::Channel(rule) => serde_json::json!({ "channel": rule }),
        };
        let _: serde_json::Value = self
            .http_json(reqwest::Method::POST, &path, Some(&body))
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod notification_tests {
    use super::*;

    #[test]
    fn path_segments_escape_keys() {
        assert_eq!(
            segment_escape("0|com.x|12|a/b|10001"),
            "0%7Ccom.x%7C12%7Ca%2Fb%7C10001"
        );
    }
}
