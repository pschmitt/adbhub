//! Installing an APK on a device: the bytes are streamed to
//! `cmd package install -S <size>` (what `adb install` does), so nothing is
//! buffered in memory or written to a temp file on the hub.
//!
//! Split bundles (`.apks`, `.xapk`, `.apkm`) and split APKs go through
//! `session` (a package-install session); this file holds what both share:
//! the flags, the outcome, the streaming of bytes into an `adb` service and
//! the reading of `pm`'s answers.

use std::time::Duration;

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::adb::AdbClient;

/// How long the device may take to finish (and answer) after the last byte.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Default upper bound of an accepted APK, in MiB (`web.max_install_mb`).
pub const DEFAULT_MAX_MB: u64 = 2048;

/// Flags of `pm install` the hub passes through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InstallOpts {
    /// `-r`: replace (update) an installed app.
    pub replace: bool,
    /// `-d`: allow a version downgrade.
    pub downgrade: bool,
    /// `-g`: grant all runtime permissions.
    pub grant: bool,
}

impl InstallOpts {
    pub fn args(self) -> String {
        let mut out = String::new();
        for (on, flag) in [
            (self.replace, " -r"),
            (self.downgrade, " -d"),
            (self.grant, " -g"),
        ] {
            if on {
                out.push_str(flag);
            }
        }
        out
    }
}

/// The result of one install, as the API returns it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstallOutcome {
    pub ok: bool,
    /// The device's own output, trimmed.
    pub output: String,
    /// `INSTALL_FAILED_...` (or similar) on a failure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Human summary of the result.
    pub message: String,
    /// A flag that would likely fix the failure (`downgrade`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry: Option<&'static str>,
    /// Things that went wrong without failing the install (an expansion file
    /// that could not be copied).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<String>,
}

/// Why an upload is refused before it starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    Name(String),
    Size(String),
}

impl Refusal {
    pub fn message(&self) -> &str {
        match self {
            Self::Name(m) | Self::Size(m) => m,
        }
    }
}

/// Whether `name` is an APK or a split bundle.
pub fn accept_name(name: &str) -> Result<(), Refusal> {
    let lower = name.to_ascii_lowercase();
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains('\0') {
        return Err(Refusal::Name("invalid file name".into()));
    }
    if [".apk", ".apks", ".xapk", ".apkm"]
        .iter()
        .any(|e| lower.ends_with(e))
    {
        return Ok(());
    }
    Err(Refusal::Name(format!(
        "{name} is not an APK or a split bundle (.apks, .xapk, .apkm)"
    )))
}

/// Checks the announced size against the configured maximum.
pub fn check_size(size: Option<u64>, max_mb: u64) -> Result<u64, Refusal> {
    let size = size.ok_or_else(|| {
        Refusal::Size("the upload needs a Content-Length (the size of the APK)".into())
    })?;
    if size == 0 {
        return Err(Refusal::Size("the file is empty".into()));
    }
    let max = max_mb.saturating_mul(1024 * 1024);
    if size > max {
        return Err(Refusal::Size(format!(
            "the file is {} MiB, more than the {max_mb} MiB limit (web.max_install_mb)",
            size.div_ceil(1024 * 1024)
        )));
    }
    Ok(size)
}

/// Streams `data` (exactly `size` bytes) to the device's package manager.
/// `Err` is a transport problem; an install the device refused is an
/// `Ok` outcome with `ok == false`.
pub async fn install_stream<S>(
    adb: &AdbClient,
    serial: &str,
    size: u64,
    opts: InstallOpts,
    data: S,
) -> Result<InstallOutcome, String>
where
    S: Stream<Item = std::io::Result<Bytes>> + Unpin,
{
    let service = format!("exec:cmd package install -S {size}{}", opts.args());
    let out = run_streamed(adb, serial, &service, size, data).await?;
    Ok(parse_output(&out))
}

/// Opens `service`, sends `data` (exactly `size` bytes) to it and returns
/// what the service printed.
pub async fn run_streamed<S>(
    adb: &AdbClient,
    serial: &str,
    service: &str,
    size: u64,
    mut data: S,
) -> Result<String, String>
where
    S: Stream<Item = std::io::Result<Bytes>> + Unpin,
{
    let mut stream = adb
        .open_device_service(serial, service)
        .await
        .map_err(|e| e.to_string())?;
    let mut sent = 0u64;
    let mut write_err = None;
    while let Some(chunk) = data.next().await {
        let chunk = chunk.map_err(|e| format!("upload interrupted: {e}"))?;
        sent += chunk.len() as u64;
        if sent > size {
            return Err("the upload is larger than its announced size".into());
        }
        if let Err(e) = stream.write_all(&chunk).await {
            // The device may have refused early; its reply says why.
            write_err = Some(e);
            break;
        }
    }
    if write_err.is_none() && sent != size {
        return Err(format!("upload ended after {sent} of {size} bytes"));
    }
    let mut out = Vec::new();
    let read = tokio::time::timeout(INSTALL_TIMEOUT, stream.read_to_end(&mut out)).await;
    match read {
        Err(_) => return Err("the device did not finish installing in time".into()),
        Ok(Err(e)) if out.is_empty() => return Err(e.to_string()),
        Ok(_) => {}
    }
    if out.is_empty()
        && let Some(e) = write_err
    {
        return Err(e.to_string());
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// Reads the `Success` / `Failure [CODE: detail]` output of `pm install`.
pub fn parse_output(raw: &str) -> InstallOutcome {
    let output = raw.trim().to_owned();
    if output.lines().any(|l| l.trim() == "Success") {
        return InstallOutcome {
            ok: true,
            message: "installed".into(),
            output,
            code: None,
            retry: None,
            warnings: Vec::new(),
        };
    }
    let code = output
        .split_once('[')
        .and_then(|(_, rest)| rest.split([':', ']']).next())
        .map(str::trim)
        .filter(|c| {
            !c.is_empty()
                && c.chars()
                    .all(|ch| ch.is_ascii_uppercase() || ch == '_' || ch.is_ascii_digit())
        })
        .map(str::to_owned);
    let message = match &code {
        Some(c) => explain(c).map_or_else(|| c.clone(), str::to_owned),
        None if output.is_empty() => "the device gave no answer".to_owned(),
        None => output.lines().last().unwrap_or_default().trim().to_owned(),
    };
    let retry =
        (code.as_deref() == Some("INSTALL_FAILED_VERSION_DOWNGRADE")).then_some("downgrade");
    InstallOutcome {
        ok: false,
        output,
        code,
        message,
        retry,
        warnings: Vec::new(),
    }
}

/// Plain-language text for the failures people actually hit.
fn explain(code: &str) -> Option<&'static str> {
    Some(match code {
        "INSTALL_FAILED_VERSION_DOWNGRADE" => "older than the installed version",
        "INSTALL_FAILED_ALREADY_EXISTS" => "already installed (replace it)",
        "INSTALL_FAILED_UPDATE_INCOMPATIBLE" | "INSTALL_FAILED_SIGNATURE_MISMATCH" => {
            "signed with a different key than the installed app (uninstall it first)"
        }
        "INSTALL_FAILED_INSUFFICIENT_STORAGE" => "not enough storage on the device",
        "INSTALL_FAILED_OLDER_SDK" => "needs a newer Android version",
        "INSTALL_FAILED_NEWER_SDK" => {
            "was built for an older Android version than this device allows"
        }
        "INSTALL_FAILED_NO_MATCHING_ABIS" => "has no native code for this device's CPU",
        "INSTALL_FAILED_TEST_ONLY" => "is a test-only build",
        "INSTALL_FAILED_USER_RESTRICTED" | "INSTALL_FAILED_VERIFICATION_FAILURE" => {
            "blocked by the device (allow installs over USB/ADB in its developer options)"
        }
        "INSTALL_PARSE_FAILED_NOT_APK"
        | "INSTALL_PARSE_FAILED_NO_CERTIFICATES"
        | "INSTALL_PARSE_FAILED_UNEXPECTED_EXCEPTION"
        | "INSTALL_PARSE_FAILED_BAD_MANIFEST" => "not a valid (signed) APK",
        "INSTALL_FAILED_INVALID_APK" => "not a valid APK",
        "INSTALL_FAILED_DUPLICATE_PACKAGE" => "a package with this name is already being installed",
        "INSTALL_FAILED_MISSING_SHARED_LIBRARY" => "needs a library the device lacks",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn names() {
        assert!(accept_name("a.APK").is_ok());
        assert!(accept_name("x.apks").is_ok());
        assert!(accept_name("x.xapk").is_ok());
        assert!(accept_name("x.apkm").is_ok());
        assert!(
            accept_name("notes.txt")
                .unwrap_err()
                .message()
                .contains("not an APK or a split bundle")
        );
        assert!(accept_name("../a.apk").is_err());
        assert!(accept_name("").is_err());
    }

    #[test]
    fn sizes() {
        assert_eq!(check_size(Some(10), 1), Ok(10));
        assert!(check_size(None, 1).is_err());
        assert!(check_size(Some(0), 1).is_err());
        let err = check_size(Some(2 * 1024 * 1024 + 1), 2).unwrap_err();
        assert!(err.message().contains("limit"), "{}", err.message());
    }

    #[test]
    fn opts() {
        assert_eq!(InstallOpts::default().args(), "");
        let all = InstallOpts {
            replace: true,
            downgrade: true,
            grant: true,
        };
        assert_eq!(all.args(), " -r -d -g");
    }

    #[test]
    fn output() {
        let ok = parse_output("Performing Streamed Install\nSuccess\n");
        assert!(ok.ok && ok.code.is_none());
        let bad = parse_output(
            "Performing Streamed Install\nFailure [INSTALL_FAILED_VERSION_DOWNGRADE: Downgrade detected]\n",
        );
        assert!(!bad.ok);
        assert_eq!(
            bad.code.as_deref(),
            Some("INSTALL_FAILED_VERSION_DOWNGRADE")
        );
        assert_eq!(bad.message, "older than the installed version");
        assert_eq!(bad.retry, Some("downgrade"));
        let odd = parse_output("Failure [INSTALL_FAILED_SOMETHING_NEW]");
        assert_eq!(odd.message, "INSTALL_FAILED_SOMETHING_NEW");
        assert_eq!(odd.retry, None);
        assert_eq!(parse_output("").message, "the device gave no answer");
        assert_eq!(parse_output("Error: oops").message, "Error: oops");
    }

    /// A one-shot adb server: accepts the transport and exec requests, reads
    /// the announced bytes (when `read`), answers `reply`; returns the exec
    /// service line and the bytes received.
    async fn mock_adb(
        reply: &'static str,
        read: bool,
    ) -> (String, tokio::task::JoinHandle<(String, usize)>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let task = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut service = String::new();
            for i in 0..2 {
                let mut len = [0u8; 4];
                s.read_exact(&mut len).await.unwrap();
                let n = usize::from_str_radix(std::str::from_utf8(&len).unwrap(), 16).unwrap();
                let mut buf = vec![0u8; n];
                s.read_exact(&mut buf).await.unwrap();
                s.write_all(b"OKAY").await.unwrap();
                if i == 1 {
                    service = String::from_utf8(buf).unwrap();
                }
            }
            let want: usize = service
                .split_whitespace()
                .skip_while(|w| *w != "-S")
                .nth(1)
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            let mut got = 0;
            if read {
                let mut buf = vec![0u8; want];
                s.read_exact(&mut buf).await.unwrap();
                got = buf.len();
            }
            s.write_all(reply.as_bytes()).await.unwrap();
            (service, got)
        });
        (addr, task)
    }

    fn chunks(parts: &[&'static [u8]]) -> impl Stream<Item = std::io::Result<Bytes>> + Unpin {
        futures_util::stream::iter(
            parts
                .iter()
                .map(|p| Ok(Bytes::from_static(p)))
                .collect::<Vec<_>>(),
        )
    }

    #[tokio::test]
    async fn streams_and_succeeds() {
        let (addr, task) = mock_adb("Success\n", true).await;
        let opts = InstallOpts {
            replace: true,
            ..Default::default()
        };
        let out = install_stream(
            &AdbClient::new(addr),
            "ser",
            6,
            opts,
            chunks(&[b"abc", b"def"]),
        )
        .await
        .unwrap();
        assert!(out.ok);
        let (service, got) = task.await.unwrap();
        assert_eq!(service, "exec:cmd package install -S 6 -r");
        assert_eq!(got, 6);
    }

    #[tokio::test]
    async fn maps_failure() {
        let (addr, _task) = mock_adb("Failure [INSTALL_FAILED_VERSION_DOWNGRADE: x]\n", true).await;
        let out = install_stream(
            &AdbClient::new(addr),
            "ser",
            3,
            InstallOpts::default(),
            chunks(&[b"abc"]),
        )
        .await
        .unwrap();
        assert!(!out.ok);
        assert_eq!(out.retry, Some("downgrade"));
    }

    #[tokio::test]
    async fn refuses_wrong_length() {
        let (addr, _t) = mock_adb("Success\n", false).await;
        let err = install_stream(
            &AdbClient::new(addr),
            "s",
            10,
            InstallOpts::default(),
            chunks(&[b"abc"]),
        )
        .await
        .unwrap_err();
        assert!(err.contains("3 of 10"), "{err}");
        let (addr, _t) = mock_adb("Success\n", false).await;
        let err = install_stream(
            &AdbClient::new(addr),
            "s",
            2,
            InstallOpts::default(),
            chunks(&[b"abc"]),
        )
        .await
        .unwrap_err();
        assert!(err.contains("larger"), "{err}");
    }
}
