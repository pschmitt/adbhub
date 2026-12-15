//! File explorer API: list, download, upload, mkdir, rename, delete and
//! device-to-device copy, all through `exec:` services of the adb server
//! (raw streams, no pty), so binary data is never mangled.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;

use super::AppState;

const SCRIPT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_DELETE_BATCH: usize = 500;
/// Unpacking or moving a folder on the device.
const LONG_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// A JSON error with a status code.
pub struct ApiError(StatusCode, String);

impl ApiError {
    fn new(status: StatusCode, msg: impl Into<String>) -> Self {
        Self(status, msg.into())
    }
    fn bad(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, msg)
    }
    fn device(err: impl ToString) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, err.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

type ApiResult<T> = Result<T, ApiError>;

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

/// Quote a string for a POSIX shell (single quotes, `'` as `'\''`).
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Lexically normalise an absolute device path: collapse `//` and `.`,
/// resolve `..` (never above `/`). Symlinks are left alone.
pub fn normalize_path(raw: &str) -> Result<String, &'static str> {
    if raw.contains('\0') {
        return Err("path contains a NUL byte");
    }
    if !raw.starts_with('/') {
        return Err("path must be absolute");
    }
    let mut parts: Vec<&str> = Vec::new();
    for c in raw.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            c => parts.push(c),
        }
    }
    Ok(format!("/{}", parts.join("/")))
}

/// The directory containing `path` (`/` for top-level entries and `/`).
pub fn parent_of(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(i) => path[..i].to_owned(),
    }
}

pub fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Join a directory and an entry name.
pub fn join_path(dir: &str, name: &str) -> String {
    if dir == "/" {
        format!("/{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// A single path component usable as an upload or folder name.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\0')
}

/// Paths that must never be deleted or renamed: the filesystem root, the
/// top-level directories and the storage roots themselves.
pub fn is_protected(path: &str) -> bool {
    const ROOTS: [&str; 4] = [
        "/storage/emulated/0",
        "/storage/emulated",
        "/storage/self/primary",
        "/data/media/0",
    ];
    let comps = path.split('/').filter(|c| !c.is_empty()).count();
    comps <= 1 || ROOTS.contains(&path) || (path.starts_with("/storage/") && comps <= 2)
}

fn ascii_fallback(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii() && !c.is_ascii_control() && !matches!(c, '"' | '\\' | '%') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn pct_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A `Content-Disposition` value with an ASCII fallback and an RFC 5987 name.
pub fn content_disposition(kind: &str, filename: &str) -> String {
    format!(
        "{kind}; filename=\"{}\"; filename*=UTF-8''{}",
        ascii_fallback(filename),
        pct_encode(filename)
    )
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Entry {
    pub name: String,
    /// `file`, `dir`, `link` (not resolving to a directory) or `other`.
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub size: u64,
    /// Seconds since the epoch.
    pub mtime: u64,
    /// Octal permission bits, e.g. `660`.
    pub mode: String,
    /// A symlink; for one that points at a directory `type` is `dir`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub link: bool,
}

/// Output of [`list_script`]: `stat` lines, `@@D`, then names of symlinks to dirs.
pub fn parse_listing(out: &str) -> Vec<Entry> {
    let (stats, links) = out.split_once("@@D\n").unwrap_or((out, ""));
    let link_dirs: std::collections::HashSet<&str> = links.lines().collect();
    let mut entries = Vec::new();
    for line in stats.lines() {
        let mut f = line.splitn(5, '|');
        let (Some(ty), Some(size), Some(mtime), Some(mode), Some(name)) =
            (f.next(), f.next(), f.next(), f.next(), f.next())
        else {
            continue;
        };
        if name.is_empty() || name.contains('/') {
            continue;
        }
        let is_link = ty.starts_with("symbolic");
        let kind = if ty.starts_with("directory") {
            "dir"
        } else if is_link {
            if link_dirs.contains(name) {
                "dir"
            } else {
                "link"
            }
        } else if ty.starts_with("regular") {
            "file"
        } else {
            "other"
        };
        entries.push(Entry {
            name: name.to_owned(),
            kind,
            size: size.parse().unwrap_or(0),
            mtime: mtime.parse().unwrap_or(0),
            mode: mode.to_owned(),
            link: is_link,
        });
    }
    entries.sort_by(|a, b| {
        (a.kind != "dir")
            .cmp(&(b.kind != "dir"))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    entries
}

fn list_script(dir: &str) -> String {
    let d = shell_quote(dir);
    format!(
        "if [ ! -e {d} ]; then echo '@@ERR notfound'; exit 0; fi\n\
         if [ ! -d {d} ]; then echo '@@ERR notdir'; exit 0; fi\n\
         cd {d} 2>/dev/null && [ -r . ] || {{ echo '@@ERR denied'; exit 0; }}\n\
         stat -c '%F|%s|%Y|%a|%n' -- * .[!.]* ..?* 2>/dev/null\n\
         echo '@@D'\n\
         for f in */ .[!.]*/ ..?*/; do [ -L \"${{f%/}}\" ] && echo \"${{f%/}}\"; done\n\
         exit 0\n"
    )
}

/// `(total, used, free)` bytes from the last line of `df -k`.
pub fn parse_df_bytes(out: &str) -> Option<(u64, u64, u64)> {
    let line = out.lines().rev().find(|l| !l.trim().is_empty())?;
    let f: Vec<&str> = line.split_whitespace().collect();
    let n = f.len();
    if n < 6 {
        return None;
    }
    let total = f[n - 5].parse::<u64>().ok()? * 1024;
    let used = f[n - 4].parse::<u64>().ok()? * 1024;
    let free = f[n - 3].parse::<u64>().ok()? * 1024;
    Some((total, used, free))
}

/// Split the `@@rc=` trailer [`run`] appends.
fn split_rc(out: &str) -> (String, i32) {
    match out.rfind("@@rc=") {
        Some(i) => {
            let rc = out[i + 5..].trim().parse().unwrap_or(1);
            (out[..i].to_owned(), rc)
        }
        None => (out.to_owned(), 1),
    }
}

// ---------------------------------------------------------------------------
// Device access
// ---------------------------------------------------------------------------

async fn serial_of(state: &AppState, id: &str) -> ApiResult<String> {
    state
        .registry
        .resolve(id)
        .await
        .map(|d| d.serial)
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e.to_string()))
}

/// Run a shell script on the device; returns its output and exit status.
async fn run(state: &AppState, serial: &str, script: &str) -> ApiResult<(String, i32)> {
    run_for(state, serial, script, SCRIPT_TIMEOUT).await
}

/// [`run`] with its own time limit (unpacking a large folder takes a while).
async fn run_for(
    state: &AppState,
    serial: &str,
    script: &str,
    limit: Duration,
) -> ApiResult<(String, i32)> {
    let cmd = format!("exec:(\n{script}\n); echo \"@@rc=$?\"");
    let fut = async {
        let mut s = state
            .registry
            .adb()
            .open_device_service(serial, &cmd)
            .await?;
        let mut out = Vec::new();
        s.read_to_end(&mut out).await?;
        Ok::<_, crate::adb::AdbError>(out)
    };
    let out = tokio::time::timeout(limit, fut)
        .await
        .map_err(|_| ApiError::new(StatusCode::GATEWAY_TIMEOUT, "device did not answer in time"))?
        .map_err(ApiError::device)?;
    Ok(split_rc(&String::from_utf8_lossy(&out)))
}

/// Run a script and turn a non-zero status into an error carrying its output.
async fn run_ok(state: &AppState, serial: &str, script: &str) -> ApiResult<()> {
    let (out, rc) = run(state, serial, script).await?;
    if rc == 0 {
        return Ok(());
    }
    let msg = out.trim();
    Err(ApiError::new(
        StatusCode::BAD_REQUEST,
        if msg.is_empty() {
            format!("command failed (status {rc})")
        } else {
            msg.to_owned()
        },
    ))
}

fn path_arg(raw: &str) -> ApiResult<String> {
    normalize_path(raw).map_err(ApiError::bad)
}

fn name_arg(name: &str) -> ApiResult<&str> {
    if valid_name(name) {
        Ok(name)
    } else {
        Err(ApiError::bad("invalid file name"))
    }
}

/// Stream the raw output of a device command (`cat`, `tar`).
async fn stream_service(
    state: &AppState,
    serial: &str,
    cmd: &str,
) -> ApiResult<impl futures_util::Stream<Item = io::Result<Bytes>> + Unpin + use<>> {
    let s = state
        .registry
        .adb()
        .open_device_service(serial, cmd)
        .await
        .map_err(ApiError::device)?;
    Ok(Box::pin(futures_util::stream::unfold(
        s,
        |mut s: TcpStream| async move {
            let mut buf = vec![0u8; 64 * 1024];
            match s.read(&mut buf).await {
                Ok(0) => None,
                Ok(n) => {
                    buf.truncate(n);
                    Some((Ok(Bytes::from(buf)), s))
                }
                Err(e) => Some((Err(e), s)),
            }
        },
    )))
}

#[derive(Debug, PartialEq)]
enum Kind {
    File(u64),
    Dir,
}

async fn stat_kind(state: &AppState, serial: &str, path: &str) -> ApiResult<Kind> {
    let p = shell_quote(path);
    let script = format!(
        "if [ -d {p} ]; then echo dir; elif [ ! -e {p} ]; then echo notfound; \
         elif [ -r {p} ] && [ -f {p} ]; then echo file; stat -L -c %s {p}; \
         else echo denied; fi"
    );
    let (out, _) = run(state, serial, &script).await?;
    let mut lines = out.lines().map(str::trim);
    match lines.next() {
        Some("dir") => Ok(Kind::Dir),
        Some("file") => Ok(Kind::File(
            lines.next().and_then(|s| s.parse().ok()).unwrap_or(0),
        )),
        Some("notfound") => Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "no such file or folder",
        )),
        _ => Err(ApiError::new(StatusCode::FORBIDDEN, "permission denied")),
    }
}

async fn exists(state: &AppState, serial: &str, path: &str) -> ApiResult<bool> {
    let (_, rc) = run(
        state,
        serial,
        &format!("[ -e {0} ] || [ -L {0} ]", shell_quote(path)),
    )
    .await?;
    Ok(rc == 0)
}

/// Write `data` as `dir/name`: into a hidden temp file first, then moved
/// into place, so a failed transfer never leaves a truncated file behind.
async fn put_stream<S>(
    state: &AppState,
    serial: &str,
    dir: &str,
    name: &str,
    overwrite: bool,
    data: S,
) -> ApiResult<u64>
where
    S: futures_util::Stream<Item = io::Result<Bytes>> + Unpin,
{
    let dest = join_path(dir, name);
    if !overwrite && exists(state, serial, &dest).await? {
        return Err(ApiError::new(StatusCode::CONFLICT, "exists"));
    }
    let tmp = join_path(dir, &format!(".{name}.adbhub-part"));
    match state.registry.adb().push_stream(serial, &tmp, data).await {
        Ok(n) => {
            let mv = format!("mv -f -- {} {}", shell_quote(&tmp), shell_quote(&dest));
            if let Err(e) = run_ok(state, serial, &mv).await {
                let _ = run(state, serial, &format!("rm -f -- {}", shell_quote(&tmp))).await;
                return Err(e);
            }
            Ok(n)
        }
        Err(err) => {
            let _ = run(state, serial, &format!("rm -f -- {}", shell_quote(&tmp))).await;
            let msg = err.to_string();
            let denied = msg.to_lowercase().contains("denied") || msg.contains("EACCES");
            Err(ApiError::new(
                if denied {
                    StatusCode::FORBIDDEN
                } else {
                    StatusCode::BAD_GATEWAY
                },
                if denied {
                    "permission denied".to_owned()
                } else {
                    msg
                },
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// A query flag: `1`, `true` or `yes`.
fn flag<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    let v = Option::<String>::deserialize(d)?;
    Ok(matches!(v.as_deref(), Some("1" | "true" | "yes")))
}

#[derive(Deserialize)]
pub struct PathQuery {
    pub path: Option<String>,
    #[serde(default, deserialize_with = "flag")]
    pub inline: bool,
}

pub async fn list(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<PathQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let serial = serial_of(&state, &id).await?;
    let path = path_arg(q.path.as_deref().unwrap_or("/sdcard"))?;
    let (out, _) = run(&state, &serial, &list_script(&path)).await?;
    if let Some(err) = out.trim().strip_prefix("@@ERR ") {
        return Err(match err {
            "notfound" => ApiError::new(StatusCode::NOT_FOUND, "no such folder"),
            "notdir" => ApiError::bad("not a folder"),
            _ => ApiError::new(StatusCode::FORBIDDEN, "permission denied"),
        });
    }
    Ok(Json(json!({
        "path": path,
        "parent": (path != "/").then(|| parent_of(&path)),
        "entries": parse_listing(&out),
    })))
}

/// Internal storage, removable volumes and the filesystem root.
pub async fn roots(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let serial = serial_of(&state, &id).await?;
    let (out, _) = run(&state, &serial, "ls -1 /storage 2>/dev/null").await?;
    let mut roots = vec![json!({ "id": "internal", "label": "Internal", "path": "/sdcard" })];
    let mut n = 0;
    for v in out.lines().map(str::trim).filter(|v| valid_name(v)) {
        if v == "emulated" || v == "self" {
            continue;
        }
        n += 1;
        roots.push(json!({
            "id": format!("vol:{v}"),
            "label": if n == 1 { "SD card".to_owned() } else { format!("SD card {n}") },
            "path": format!("/storage/{v}"),
        }));
    }
    roots.push(json!({ "id": "root", "label": "Root", "path": "/" }));
    Ok(Json(json!({ "roots": roots })))
}

/// Used and free space of the user storage, for the "drives" view.
pub async fn storage(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let serial = serial_of(&state, &id).await?;
    let (out, _) = run(
        &state,
        &serial,
        "df -k /sdcard 2>/dev/null || df -k /data 2>/dev/null",
    )
    .await?;
    let (total, used, free) = parse_df_bytes(&out)
        .ok_or_else(|| ApiError::new(StatusCode::BAD_GATEWAY, "no storage figures"))?;
    Ok(Json(json!({ "total": total, "used": used, "free": free })))
}

// ---------------------------------------------------------------------------
// Image thumbnails
// ---------------------------------------------------------------------------

/// Larger pictures are not fetched for a thumbnail.
const THUMB_MAX_SOURCE: u64 = 40 * 1024 * 1024;
/// Longest side of a thumbnail (rows show them at 40 CSS px, so 2-3x).
const THUMB_PX: u32 = 112;
const THUMB_CACHE_ENTRIES: usize = 600;

/// Thumbnails by device, path, size and mtime (the client sends the last
/// two, so a changed file gets a new one); evicted oldest first.
static THUMBS: std::sync::LazyLock<std::sync::Mutex<ThumbCache>> =
    std::sync::LazyLock::new(Default::default);
/// Decoding is CPU work on the hub: two at a time.
static THUMB_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

#[derive(Default)]
struct ThumbCache {
    map: std::collections::HashMap<String, Bytes>,
    order: std::collections::VecDeque<String>,
}

impl ThumbCache {
    fn get(&self, key: &str) -> Option<Bytes> {
        self.map.get(key).cloned()
    }

    fn put(&mut self, key: String, val: Bytes) {
        if self.map.insert(key.clone(), val).is_none() {
            self.order.push_back(key);
        }
        while self.order.len() > THUMB_CACHE_ENTRIES {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
    }
}

#[derive(Deserialize)]
pub struct ThumbQuery {
    pub path: Option<String>,
    /// Cache key from the listing (`<size>-<mtime>`).
    pub v: Option<String>,
}

/// Decode a picture, honour its EXIF orientation and shrink it to a JPEG.
pub fn make_thumbnail(data: &[u8], px: u32) -> Result<Vec<u8>, String> {
    use image::{DynamicImage, ImageDecoder, ImageReader};
    let mut decoder = ImageReader::new(io::Cursor::new(data))
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .into_decoder()
        .map_err(|e| e.to_string())?;
    let orientation = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    let thumb = img.thumbnail(px, px).to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 78)
        .encode_image(&thumb)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

pub async fn thumb(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<ThumbQuery>,
) -> ApiResult<Response> {
    let serial = serial_of(&state, &id).await?;
    let path = path_arg(
        q.path
            .as_deref()
            .ok_or_else(|| ApiError::bad("missing path"))?,
    )?;
    let key = format!("{serial}\0{path}\0{}", q.v.as_deref().unwrap_or(""));
    let cached = THUMBS.lock().ok().and_then(|c| c.get(&key));
    let jpeg = if let Some(j) = cached {
        j
    } else {
        let Kind::File(size) = stat_kind(&state, &serial, &path).await? else {
            return Err(ApiError::bad("not a file"));
        };
        if size > THUMB_MAX_SOURCE {
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "picture too large for a thumbnail",
            ));
        }
        let _slot = THUMB_SLOTS
            .acquire()
            .await
            .map_err(|_| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "shutting down"))?;
        let fetch = async {
            let mut s = state
                .registry
                .adb()
                .open_device_service(&serial, &format!("exec:cat -- {}", shell_quote(&path)))
                .await?;
            let mut data = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
            s.read_to_end(&mut data).await?;
            Ok::<_, crate::adb::AdbError>(data)
        };
        let data = tokio::time::timeout(SCRIPT_TIMEOUT, fetch)
            .await
            .map_err(|_| {
                ApiError::new(StatusCode::GATEWAY_TIMEOUT, "device did not answer in time")
            })?
            .map_err(ApiError::device)?;
        let out = tokio::task::spawn_blocking(move || make_thumbnail(&data, THUMB_PX))
            .await
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
            .map_err(|e| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, e))?;
        let out = Bytes::from(out);
        if let Ok(mut c) = THUMBS.lock() {
            c.put(key, out.clone());
        }
        out
    };
    Response::builder()
        .header(header::CONTENT_TYPE, "image/jpeg")
        .header(header::CACHE_CONTROL, "private, max-age=604800")
        .body(Body::from(jpeg))
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

/// Types a browser may render in place; everything else is a download.
fn inline_ok(mime: &str) -> bool {
    (mime.starts_with("image/") && mime != "image/svg+xml")
        || mime.starts_with("video/")
        || mime.starts_with("audio/")
        || mime == "application/pdf"
        || mime == "text/plain"
}

/// A single `bytes=` range resolved against the file size: `(start, end)`
/// inclusive. `None` for no or an unsupported header (serve everything),
/// `Some(Err(()))` when it cannot be satisfied.
pub fn parse_range(header: Option<&str>, size: u64) -> Option<Result<(u64, u64), ()>> {
    let spec = header?.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    if size == 0 {
        return Some(Err(()));
    }
    let r = if a.is_empty() {
        // Suffix: the last N bytes.
        let n: u64 = b.parse().ok()?;
        if n == 0 {
            return Some(Err(()));
        }
        (size.saturating_sub(n), size - 1)
    } else {
        let start: u64 = a.parse().ok()?;
        let end = if b.is_empty() {
            size - 1
        } else {
            b.parse::<u64>().ok()?.min(size - 1)
        };
        if start > end || start >= size {
            return Some(Err(()));
        }
        (start, end)
    };
    Some(Ok(r))
}

/// Device command printing bytes `start..=end` of a file.
fn range_cmd(path: &str, start: u64, end: u64) -> String {
    let len = end - start + 1;
    format!(
        "exec:tail -c +{} -- {} | head -c {len}",
        start + 1,
        shell_quote(path)
    )
}

pub async fn download(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<PathQuery>,
    headers: axum::http::HeaderMap,
) -> ApiResult<Response> {
    let serial = serial_of(&state, &id).await?;
    let path = path_arg(
        q.path
            .as_deref()
            .ok_or_else(|| ApiError::bad("missing path"))?,
    )?;
    let name = base_name(&path);
    let name = if name.is_empty() { "root" } else { name };
    let mut resp = Response::builder()
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CONTENT_SECURITY_POLICY, "sandbox");
    let body = match stat_kind(&state, &serial, &path).await? {
        Kind::File(size) => {
            let mime = mime_guess::from_path(name).first_or_octet_stream();
            let inline = q.inline && inline_ok(mime.essence_str());
            resp = resp
                .header(
                    header::CONTENT_TYPE,
                    if inline {
                        mime.essence_str()
                    } else {
                        "application/octet-stream"
                    },
                )
                .header(
                    header::CONTENT_DISPOSITION,
                    content_disposition(if inline { "inline" } else { "attachment" }, name),
                );
            resp = resp.header(header::ACCEPT_RANGES, "bytes");
            let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
            match parse_range(range, size) {
                Some(Err(())) => {
                    return resp
                        .status(StatusCode::RANGE_NOT_SATISFIABLE)
                        .header(header::CONTENT_RANGE, format!("bytes */{size}"))
                        .body(Body::empty())
                        .map_err(|e| {
                            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
                        });
                }
                Some(Ok((start, end))) => {
                    resp = resp
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}"))
                        .header(header::CONTENT_LENGTH, end - start + 1);
                    stream_service(&state, &serial, &range_cmd(&path, start, end)).await?
                }
                None => {
                    if size > 0 {
                        resp = resp.header(header::CONTENT_LENGTH, size);
                    }
                    stream_service(
                        &state,
                        &serial,
                        &format!("exec:cat -- {}", shell_quote(&path)),
                    )
                    .await?
                }
            }
        }
        Kind::Dir => {
            resp = resp
                .header(header::CONTENT_TYPE, "application/x-tar")
                .header(
                    header::CONTENT_DISPOSITION,
                    content_disposition("attachment", &format!("{name}.tar")),
                );
            let cmd = format!(
                "exec:tar -cf - -C {} {}",
                shell_quote(&parent_of(&path)),
                shell_quote(name)
            );
            stream_service(&state, &serial, &cmd).await?
        }
    };
    resp.body(Body::from_stream(body))
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

#[derive(Deserialize)]
pub struct UploadQuery {
    pub path: String,
    pub name: String,
    #[serde(default, deserialize_with = "flag")]
    pub overwrite: bool,
}

/// Raw request body → file `name` inside directory `path`.
pub async fn upload(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<UploadQuery>,
    body: Body,
) -> ApiResult<Json<serde_json::Value>> {
    let serial = serial_of(&state, &id).await?;
    let dir = path_arg(&q.path)?;
    let name = name_arg(&q.name)?;
    let data = body.into_data_stream().map(|r| r.map_err(io::Error::other));
    let size = put_stream(&state, &serial, &dir, name, q.overwrite, data).await?;
    Ok(Json(
        json!({ "ok": true, "path": join_path(&dir, name), "size": size }),
    ))
}

#[derive(Deserialize)]
pub struct MkdirBody {
    pub path: String,
}

pub async fn mkdir(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(b): Json<MkdirBody>,
) -> ApiResult<Json<serde_json::Value>> {
    let serial = serial_of(&state, &id).await?;
    let path = path_arg(&b.path)?;
    name_arg(base_name(&path))?;
    run_ok(&state, &serial, &format!("mkdir -- {}", shell_quote(&path))).await?;
    Ok(Json(json!({ "ok": true, "path": path })))
}

#[derive(Deserialize)]
pub struct RenameBody {
    pub from: String,
    pub to: String,
}

pub async fn rename(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(b): Json<RenameBody>,
) -> ApiResult<Json<serde_json::Value>> {
    let serial = serial_of(&state, &id).await?;
    let from = path_arg(&b.from)?;
    let to = path_arg(&b.to)?;
    name_arg(base_name(&to))?;
    if is_protected(&from) || is_protected(&to) {
        return Err(ApiError::bad("refusing to rename a storage root"));
    }
    if from == to {
        return Ok(Json(json!({ "ok": true, "path": to })));
    }
    if exists(&state, &serial, &to).await? {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "a file with that name already exists",
        ));
    }
    run_ok(
        &state,
        &serial,
        &format!("mv -- {} {}", shell_quote(&from), shell_quote(&to)),
    )
    .await?;
    Ok(Json(json!({ "ok": true, "path": to })))
}

#[derive(Deserialize)]
pub struct DeleteBody {
    pub paths: Vec<String>,
    /// Required to remove non-empty folders; the UI sets it only after an
    /// explicit confirmation.
    #[serde(default)]
    pub recursive: bool,
}

pub async fn delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(b): Json<DeleteBody>,
) -> ApiResult<Json<serde_json::Value>> {
    let serial = serial_of(&state, &id).await?;
    if b.paths.is_empty() || b.paths.len() > MAX_DELETE_BATCH {
        return Err(ApiError::bad("between 1 and 500 paths expected"));
    }
    let mut results = Vec::new();
    for raw in &b.paths {
        let path = path_arg(raw)?;
        if is_protected(&path) {
            results.push(json!({ "path": path, "ok": false, "error": "protected path" }));
            continue;
        }
        let p = shell_quote(&path);
        let script = if b.recursive {
            format!("rm -rf -- {p}")
        } else {
            format!("if [ -d {p} ] && [ ! -L {p} ]; then rmdir -- {p}; else rm -- {p}; fi")
        };
        let (out, rc) = run(&state, &serial, &script).await?;
        results.push(if rc == 0 {
            json!({ "path": path, "ok": true })
        } else {
            json!({ "path": path, "ok": false, "error": out.trim() })
        });
    }
    Ok(Json(json!({ "results": results })))
}

#[derive(Deserialize)]
pub struct CopyBody {
    pub from_device: String,
    pub from_path: String,
    pub to_device: String,
    pub to_dir: String,
    #[serde(default)]
    pub overwrite: bool,
    /// Remove the source once the copy is in place.
    #[serde(default, rename = "move")]
    pub move_: bool,
}

/// Copy or move a file or folder, on one device or between two. Between
/// devices the data is streamed through the server (a folder as a tar
/// that is unpacked next to its destination).
pub async fn copy(
    State(state): State<Arc<AppState>>,
    Json(b): Json<CopyBody>,
) -> ApiResult<Json<serde_json::Value>> {
    let from_serial = serial_of(&state, &b.from_device).await?;
    let to_serial = serial_of(&state, &b.to_device).await?;
    let from = path_arg(&b.from_path)?;
    let dir = path_arg(&b.to_dir)?;
    let name = name_arg(base_name(&from))?;
    let dest = join_path(&dir, name);
    if b.move_ && is_protected(&from) {
        return Err(ApiError::bad("refusing to move a storage root"));
    }
    let same_device = from_serial == to_serial;
    if same_device && (dest == from || dest.starts_with(&format!("{from}/"))) {
        return Err(ApiError::bad("cannot copy a folder into itself"));
    }
    let kind = stat_kind(&state, &from_serial, &from).await?;
    if !b.overwrite && exists(&state, &to_serial, &dest).await? {
        return Err(ApiError::new(StatusCode::CONFLICT, "exists"));
    }
    let (src_q, dest_q, dir_q) = (shell_quote(&from), shell_quote(&dest), shell_quote(&dir));

    if same_device {
        let script = match (&kind, b.move_) {
            (_, true) if b.overwrite => {
                format!("rm -rf -- {dest_q} && mv -- {src_q} {dir_q}/")
            }
            (_, true) => format!("mv -- {src_q} {dir_q}/"),
            (Kind::Dir, false) => format!("cp -R -- {src_q} {dir_q}/"),
            (Kind::File(_), false) => format!("cp -- {src_q} {dest_q}"),
        };
        let (out, rc) = run_for(&state, &to_serial, &script, LONG_TIMEOUT).await?;
        if rc != 0 {
            return Err(ApiError::bad(failure(&out, rc)));
        }
        return Ok(Json(json!({ "ok": true, "path": dest })));
    }

    let size = match kind {
        Kind::File(_) => {
            let data =
                stream_service(&state, &from_serial, &format!("exec:cat -- {src_q}")).await?;
            put_stream(&state, &to_serial, &dir, name, true, data).await?
        }
        Kind::Dir => {
            // Stream a tar of the folder into a hidden file next to the
            // destination, then unpack it there.
            let data = stream_service(
                &state,
                &from_serial,
                &format!(
                    "exec:tar -cf - -C {} {}",
                    shell_quote(&parent_of(&from)),
                    shell_quote(name)
                ),
            )
            .await?;
            let tar = format!(
                ".adbhub-copy-{}.tar",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or_default()
            );
            let n = put_stream(&state, &to_serial, &dir, &tar, true, data).await?;
            let tar_q = shell_quote(&join_path(&dir, &tar));
            let clear = if b.overwrite {
                format!("rm -rf -- {dest_q} && ")
            } else {
                String::new()
            };
            let script =
                format!("{clear}tar -xf {tar_q} -C {dir_q}; rc=$?; rm -f -- {tar_q}; exit $rc");
            let (out, rc) = run_for(&state, &to_serial, &script, LONG_TIMEOUT).await?;
            if rc != 0 {
                return Err(ApiError::bad(failure(&out, rc)));
            }
            n
        }
    };
    if b.move_ {
        let (out, rc) = run_for(
            &state,
            &from_serial,
            &format!("rm -rf -- {src_q}"),
            LONG_TIMEOUT,
        )
        .await?;
        if rc != 0 {
            return Ok(Json(json!({
                "ok": true,
                "path": dest,
                "size": size,
                "warning": format!("copied, but the original could not be removed: {}", failure(&out, rc)),
            })));
        }
    }
    Ok(Json(json!({ "ok": true, "path": dest, "size": size })))
}

fn failure(out: &str, rc: i32) -> String {
    let msg = out.trim();
    if msg.is_empty() {
        format!("command failed (status {rc})")
    } else {
        msg.to_owned()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn thumbnail_shrinks_and_reencodes() {
        let img = image::RgbImage::from_pixel(400, 200, image::Rgb([200, 30, 30]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let jpeg = make_thumbnail(&png, 112).unwrap();
        let t = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((t.width(), t.height()), (112, 56));
        assert!(make_thumbnail(b"not a picture", 112).is_err());
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_range(None, 100), None);
        assert_eq!(parse_range(Some("bytes=0-"), 100), Some(Ok((0, 99))));
        assert_eq!(parse_range(Some("bytes=10-19"), 100), Some(Ok((10, 19))));
        assert_eq!(parse_range(Some("bytes=90-500"), 100), Some(Ok((90, 99))));
        assert_eq!(parse_range(Some("bytes=-10"), 100), Some(Ok((90, 99))));
        assert_eq!(parse_range(Some("bytes=-500"), 100), Some(Ok((0, 99))));
        assert_eq!(parse_range(Some("bytes=100-"), 100), Some(Err(())));
        assert_eq!(parse_range(Some("bytes=5-2"), 100), Some(Err(())));
        assert_eq!(parse_range(Some("bytes=0-1,5-6"), 100), None);
        assert_eq!(parse_range(Some("items=0-1"), 100), None);
        assert_eq!(
            range_cmd("/a b", 10, 19),
            "exec:tail -c +11 -- '/a b' | head -c 10"
        );
    }

    #[test]
    fn thumb_cache_evicts_oldest() {
        let mut c = ThumbCache::default();
        for i in 0..(THUMB_CACHE_ENTRIES + 5) {
            c.put(format!("k{i}"), Bytes::from_static(b"x"));
        }
        assert!(c.get("k0").is_none());
        assert!(c.get(&format!("k{}", THUMB_CACHE_ENTRIES + 4)).is_some());
        assert_eq!(c.map.len(), THUMB_CACHE_ENTRIES);
    }

    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(
            shell_quote("$(rm -rf /); `x` \"y\""),
            "'$(rm -rf /); `x` \"y\"'"
        );
        assert_eq!(
            shell_quote("Fotos \u{e4}\u{1f4f7}"),
            "'Fotos \u{e4}\u{1f4f7}'"
        );
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn normalising() {
        assert_eq!(
            normalize_path("/sdcard//Download/./x/../y/").unwrap(),
            "/sdcard/Download/y"
        );
        assert_eq!(normalize_path("/../..").unwrap(), "/");
        assert_eq!(normalize_path("/").unwrap(), "/");
        assert!(normalize_path("sdcard").is_err());
        assert!(normalize_path("/a\0b").is_err());
        assert_eq!(parent_of("/sdcard/Download"), "/sdcard");
        assert_eq!(parent_of("/sdcard"), "/");
        assert_eq!(parent_of("/"), "/");
        assert_eq!(join_path("/", "x"), "/x");
        assert_eq!(join_path("/a", "x"), "/a/x");
        assert_eq!(base_name("/a/b c"), "b c");
    }

    #[test]
    fn names_and_protection() {
        assert!(valid_name("a b.txt"));
        assert!(!valid_name(""));
        assert!(!valid_name(".."));
        assert!(!valid_name("a/b"));
        assert!(is_protected("/"));
        assert!(is_protected("/sdcard"));
        assert!(is_protected("/data"));
        assert!(is_protected("/storage/emulated/0"));
        assert!(is_protected("/storage/1234-ABCD"));
        assert!(!is_protected("/sdcard/Download"));
        assert!(!is_protected("/storage/1234-ABCD/DCIM"));
        assert!(!is_protected("/storage/emulated/0/Download"));
    }

    #[test]
    fn disposition() {
        assert_eq!(
            content_disposition("attachment", "report.pdf"),
            "attachment; filename=\"report.pdf\"; filename*=UTF-8''report.pdf"
        );
        let v = content_disposition("attachment", "Bär \"x\" 100%.txt");
        assert!(v.contains("filename=\"B_r _x_ 100_.txt\""), "{v}");
        assert!(
            v.contains("filename*=UTF-8''B%C3%A4r%20%22x%22%20100%25.txt"),
            "{v}"
        );
    }

    #[test]
    fn listing() {
        let out = "directory|4096|1700000000|771|DCIM\n\
                   regular file|1234|1700000100|660|a|b.txt\n\
                   symbolic link|10|1700000200|777|linkdir\n\
                   symbolic link|10|1700000200|777|broken\n\
                   regular empty file|0|1|660|.hidden\n\
                   fifo|0|1|600|pipe\n\
                   garbage line\n\
                   @@D\nlinkdir\n";
        let e = parse_listing(out);
        let names: Vec<_> = e.iter().map(|x| (x.name.as_str(), x.kind)).collect();
        assert_eq!(
            names,
            vec![
                ("DCIM", "dir"),
                ("linkdir", "dir"),
                (".hidden", "file"),
                ("a|b.txt", "file"),
                ("broken", "link"),
                ("pipe", "other"),
            ]
        );
        assert!(e.iter().find(|x| x.name == "linkdir").unwrap().link);
        assert_eq!(e.iter().find(|x| x.name == "a|b.txt").unwrap().size, 1234);
        assert!(parse_listing("@@D\n").is_empty());
    }

    #[test]
    fn query_flags() {
        let q: UploadQuery = serde_urlencoded_like("path=/a&name=b&overwrite=1");
        assert!(q.overwrite);
        let q: UploadQuery = serde_urlencoded_like("path=/a&name=b");
        assert!(!q.overwrite);
        let q: PathQuery = serde_urlencoded_like("path=/a&inline=true");
        assert!(q.inline);
    }

    fn serde_urlencoded_like<T: serde::de::DeserializeOwned>(qs: &str) -> T {
        let uri: axum::http::Uri = format!("/x?{qs}").parse().unwrap();
        Query::<T>::try_from_uri(&uri).unwrap().0
    }

    #[test]
    fn rc_trailer() {
        assert_eq!(split_rc("boom\n@@rc=1\n"), ("boom\n".to_owned(), 1));
        assert_eq!(split_rc("@@rc=0\n"), (String::new(), 0));
    }

    #[test]
    fn df() {
        let out = "Filesystem 1K-blocks Used Available Use% Mounted on\n\
                   /dev/fuse 1000 400 600 40% /storage/emulated\n";
        assert_eq!(parse_df_bytes(out), Some((1_024_000, 409_600, 614_400)));
        assert_eq!(parse_df_bytes("nope"), None);
    }

    #[test]
    fn list_script_quotes_the_path() {
        let s = list_script("/sdcard/it's");
        assert!(s.contains(r"'/sdcard/it'\''s'"));
    }
}
