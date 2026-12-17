//! Installing an app made of several APKs (a base and its splits) through a
//! package-install session, the way `adb install-multiple` and bundle
//! installers do:
//!
//! 1. `cmd package install-create -S <total> [-r] [-d] [-g]` opens a session,
//! 2. `cmd package install-write -S <size> <session> <name> -` streams each APK,
//! 3. `cmd package install-commit <session>` installs them together
//!    (`install-abandon` if anything before it failed).
//!
//! Expansion files (OBBs) of an `.xapk` are copied to
//! `/sdcard/Android/obb/<package>/` afterwards.

use bytes::Bytes;
use futures_util::Stream;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use super::install::{InstallOpts, InstallOutcome, install_stream, parse_output, run_streamed};
use crate::adb::AdbClient;
use crate::apk::bundle::{Package, Plan, Source};
use crate::apk::select::DeviceProfile;

const CHUNK: usize = 256 * 1024;

/// The bytes of `source`, read on a blocking thread (a zip entry is read
/// with blocking I/O) and handed over in chunks.
pub fn read_stream(source: Source) -> impl Stream<Item = std::io::Result<Bytes>> + Unpin {
    use std::io::Read;
    let (tx, rx) = mpsc::channel(4);
    tokio::task::spawn_blocking(move || {
        let mut r = match source.open() {
            Ok(r) => r,
            Err(e) => {
                let _ = tx.blocking_send(Err(e));
                return;
            }
        };
        let mut buf = vec![0u8; CHUNK];
        loop {
            match r.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx
                        .blocking_send(Ok(Bytes::copy_from_slice(&buf[..n])))
                        .is_err()
                    {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tx.blocking_send(Err(e));
                    break;
                }
            }
        }
    });
    ReceiverStream::new(rx)
}

/// The session id in `Success: created install session [1234]`.
fn session_id(out: &str) -> Option<u64> {
    let (_, rest) = out.split_once('[')?;
    rest.split_once(']')?.0.trim().parse().ok()
}

async fn shell(adb: &AdbClient, serial: &str, cmd: &str) -> Result<String, String> {
    adb.shell(serial, cmd).await.map_err(|e| e.to_string())
}

/// What the device is, for choosing splits (one shell round trip).
pub async fn device_profile(adb: &AdbClient, serial: &str) -> DeviceProfile {
    match shell(adb, serial, DeviceProfile::SCRIPT).await {
        Ok(out) => DeviceProfile::parse(&out),
        Err(_) => DeviceProfile::default(),
    }
}

/// Installs the parts of `pkg` that `plan` chose. `Err` is a transport
/// problem; a refusal by the device is an `Ok` outcome with `ok == false`.
pub async fn install_package(
    adb: &AdbClient,
    serial: &str,
    pkg: &Package,
    plan: &Plan,
    opts: InstallOpts,
) -> Result<InstallOutcome, String> {
    if let Some(p) = plan.problems.first() {
        return Err(format!("{}: {p}", pkg.info.package));
    }
    // One APK and nothing else needs no session.
    if let [only] = plan.chosen.as_slice()
        && pkg.obbs.is_empty()
    {
        let part = &pkg.parts[*only];
        return install_stream(
            adb,
            serial,
            part.size,
            opts,
            read_stream(part.source.clone()),
        )
        .await
        .map_err(|e| format!("{}: {e}", part.name));
    }
    let total: u64 = plan.bytes;
    let create = format!("cmd package install-create -S {total}{}", opts.args());
    let out = shell(adb, serial, &create).await?;
    let Some(id) = session_id(&out) else {
        let outcome = parse_output(&out);
        return if outcome.ok || outcome.code.is_none() {
            Err(format!(
                "the device did not open an install session: {}",
                out.trim()
            ))
        } else {
            Ok(outcome)
        };
    };
    let result = write_and_commit(adb, serial, pkg, plan, id).await;
    if !matches!(&result, Ok(o) if o.ok) {
        // Free the session (a refused commit already closed it).
        let _ = shell(adb, serial, &format!("cmd package install-abandon {id}")).await;
    }
    let mut outcome = result?;
    if outcome.ok {
        let n = plan.chosen.len();
        if n > 1 {
            outcome.message = format!("installed ({n} APKs)");
        }
        for obb in &pkg.obbs {
            if let Err(e) = push_obb(adb, serial, obb).await {
                outcome.warnings.push(format!(
                    "could not copy the expansion file {}: {e}",
                    obb.dest.rsplit('/').next().unwrap_or(&obb.dest)
                ));
            }
        }
    }
    Ok(outcome)
}

async fn write_and_commit(
    adb: &AdbClient,
    serial: &str,
    pkg: &Package,
    plan: &Plan,
    id: u64,
) -> Result<InstallOutcome, String> {
    for (n, &i) in plan.chosen.iter().enumerate() {
        let part = &pkg.parts[i];
        let name = if n == 0 {
            "base.apk".to_owned()
        } else {
            format!("split_{n}.apk")
        };
        let service = format!(
            "exec:cmd package install-write -S {} {id} {name} -",
            part.size
        );
        let out = run_streamed(
            adb,
            serial,
            &service,
            part.size,
            read_stream(part.source.clone()),
        )
        .await
        .map_err(|e| format!("{}: {e}", part.name))?;
        if !out.lines().any(|l| l.trim_start().starts_with("Success")) {
            let mut o = parse_output(&out);
            o.ok = false;
            return Ok(o);
        }
    }
    let out = shell(adb, serial, &format!("cmd package install-commit {id}")).await?;
    Ok(parse_output(&out))
}

/// Copies an expansion file to the device's shared storage.
async fn push_obb(
    adb: &AdbClient,
    serial: &str,
    obb: &crate::apk::bundle::Obb,
) -> Result<(), String> {
    let dir = obb.dest.rsplit_once('/').map_or("/sdcard", |(d, _)| d);
    // `dest` was checked against a strict character set when the bundle was read.
    shell(adb, serial, &format!("mkdir -p {dir}")).await?;
    let n = adb
        .push_stream(serial, &obb.dest, read_stream(obb.source.clone()))
        .await
        .map_err(|e| e.to_string())?;
    if n != obb.size {
        return Err(format!("{n} of {} bytes were copied", obb.size));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::apk::bundle::{Kind, Obb, Part};
    use crate::apk::manifest::ApkInfo;
    use crate::apk::select::Variant;

    /// What the mock saw: the service lines and the bytes each streamed service got.
    #[derive(Default)]
    struct Log {
        services: Vec<String>,
        streamed: Vec<(String, Vec<u8>)>,
        pushed: Vec<(String, Vec<u8>)>,
    }

    /// An adb server that understands the session commands. `fail_write`
    /// makes `install-write` refuse; `commit` is the commit's answer.
    async fn mock(fail_write: bool, commit: &'static str) -> (String, Arc<Mutex<Log>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let log = Arc::new(Mutex::new(Log::default()));
        let l2 = log.clone();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = listener.accept().await.unwrap();
                let log = l2.clone();
                tokio::spawn(async move {
                    let mut service = String::new();
                    for i in 0..2 {
                        let mut len = [0u8; 4];
                        s.read_exact(&mut len).await.unwrap();
                        let n =
                            usize::from_str_radix(std::str::from_utf8(&len).unwrap(), 16).unwrap();
                        let mut buf = vec![0u8; n];
                        s.read_exact(&mut buf).await.unwrap();
                        s.write_all(b"OKAY").await.unwrap();
                        if i == 1 {
                            service = String::from_utf8(buf).unwrap();
                        }
                    }
                    log.lock().unwrap().services.push(service.clone());
                    if service.starts_with("shell:cmd package install-create") {
                        s.write_all(b"Success: created install session [1234]\n")
                            .await
                            .unwrap();
                    } else if service.starts_with("exec:cmd package install-write") {
                        let size: usize =
                            service.split_whitespace().nth(4).unwrap().parse().unwrap();
                        let mut data = vec![0u8; size];
                        s.read_exact(&mut data).await.unwrap();
                        let name = service.split_whitespace().nth(6).unwrap().to_owned();
                        log.lock().unwrap().streamed.push((name, data));
                        let reply: &[u8] = if fail_write {
                            b"Failure [INSTALL_FAILED_INSUFFICIENT_STORAGE]\n"
                        } else {
                            b"Success: streamed 1 bytes\n"
                        };
                        s.write_all(reply).await.unwrap();
                    } else if service.starts_with("shell:cmd package install-commit") {
                        s.write_all(commit.as_bytes()).await.unwrap();
                    } else if service == "sync:" {
                        let mut head = [0u8; 8];
                        s.read_exact(&mut head).await.unwrap();
                        let n = u32::from_le_bytes(head[4..8].try_into().unwrap()) as usize;
                        let mut spec = vec![0u8; n];
                        s.read_exact(&mut spec).await.unwrap();
                        let path = String::from_utf8(spec)
                            .unwrap()
                            .split(',')
                            .next()
                            .unwrap()
                            .to_owned();
                        let mut body = Vec::new();
                        loop {
                            let mut h = [0u8; 8];
                            s.read_exact(&mut h).await.unwrap();
                            if &h[..4] == b"DONE" {
                                break;
                            }
                            let n = u32::from_le_bytes(h[4..8].try_into().unwrap()) as usize;
                            let mut d = vec![0u8; n];
                            s.read_exact(&mut d).await.unwrap();
                            body.extend(d);
                        }
                        log.lock().unwrap().pushed.push((path, body));
                        s.write_all(b"OKAY\0\0\0\0").await.unwrap();
                    }
                    // Every other shell command (mkdir, install-abandon) prints nothing.
                });
            }
        });
        (addr, log)
    }

    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn package(tag: &str, parts: &[(&str, &[u8])], obb: Option<&[u8]>) -> (Package, Dir) {
        let dir = std::env::temp_dir().join(format!("adbhub-session-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mk = |name: &str, split: Option<&str>, data: &[u8]| {
            let p = dir.join(name);
            std::fs::write(&p, data).unwrap();
            Part {
                name: name.into(),
                size: data.len() as u64,
                source: Source::File(p),
                variant: Variant::Splits,
                info: ApkInfo {
                    package: "com.x.app".into(),
                    split: split.map(str::to_owned),
                    ..Default::default()
                },
            }
        };
        let parts: Vec<Part> = parts
            .iter()
            .map(|(n, d)| mk(n, (*n != "base.apk").then_some(*n), d))
            .collect();
        let obbs = obb
            .map(|d| {
                let p = dir.join("o.obb");
                std::fs::write(&p, d).unwrap();
                vec![Obb {
                    dest: "/sdcard/Android/obb/com.x.app/main.1.com.x.app.obb".into(),
                    size: d.len() as u64,
                    source: Source::File(p),
                }]
            })
            .unwrap_or_default();
        let info = parts[0].info.clone();
        (
            Package {
                info,
                icon: None,
                kind: Kind::Apks,
                parts,
                obbs,
                notes: vec![],
            },
            Dir(dir),
        )
    }

    fn all(pkg: &Package) -> Plan {
        pkg.plan(&DeviceProfile {
            locales: vec!["de".into()],
            ..Default::default()
        })
    }

    #[tokio::test]
    async fn installs_every_chosen_split_in_one_session() {
        let (addr, log) = mock(false, "Success\n").await;
        let (pkg, _d) = package(
            "ok",
            &[
                ("base.apk", b"BASEBASE"),
                ("config.de", b"DE"),
                ("config.xxhdpi", b"XX"),
            ],
            Some(b"OBBDATA"),
        );
        let plan = all(&pkg);
        assert_eq!(plan.chosen.len(), 3, "{plan:?}");
        let opts = InstallOpts {
            replace: true,
            grant: true,
            ..Default::default()
        };
        let out = install_package(&AdbClient::new(addr), "ser", &pkg, &plan, opts)
            .await
            .unwrap();
        assert!(out.ok, "{out:?}");
        assert_eq!(out.message, "installed (3 APKs)");
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        let l = log.lock().unwrap();
        assert_eq!(
            l.services[0],
            "shell:cmd package install-create -S 12 -r -g"
        );
        assert_eq!(
            l.services[1],
            "exec:cmd package install-write -S 8 1234 base.apk -"
        );
        assert_eq!(
            l.services[2],
            "exec:cmd package install-write -S 2 1234 split_1.apk -"
        );
        assert_eq!(
            l.services[3],
            "exec:cmd package install-write -S 2 1234 split_2.apk -"
        );
        assert_eq!(l.services[4], "shell:cmd package install-commit 1234");
        assert_eq!(l.streamed[0].1, b"BASEBASE");
        assert_eq!(l.streamed[2].1, b"XX");
        assert!(
            l.services
                .iter()
                .any(|s| s == "shell:mkdir -p /sdcard/Android/obb/com.x.app")
        );
        assert_eq!(
            l.pushed[0].0,
            "/sdcard/Android/obb/com.x.app/main.1.com.x.app.obb"
        );
        assert_eq!(l.pushed[0].1, b"OBBDATA");
        assert!(!l.services.iter().any(|s| s.contains("abandon")));
    }

    #[tokio::test]
    async fn a_refused_write_abandons_the_session() {
        let (addr, log) = mock(true, "Success\n").await;
        let (pkg, _d) = package("w", &[("base.apk", b"BASE"), ("config.de", b"DE")], None);
        let out = install_package(
            &AdbClient::new(addr),
            "s",
            &pkg,
            &all(&pkg),
            InstallOpts::default(),
        )
        .await
        .unwrap();
        assert!(!out.ok);
        assert_eq!(out.message, "not enough storage on the device");
        let l = log.lock().unwrap();
        assert!(
            l.services
                .iter()
                .any(|s| s == "shell:cmd package install-abandon 1234")
        );
        assert!(!l.services.iter().any(|s| s.contains("install-commit")));
    }

    #[tokio::test]
    async fn a_refused_commit_is_reported_and_abandoned() {
        let (addr, log) = mock(false, "Failure [INSTALL_FAILED_VERSION_DOWNGRADE: x]\n").await;
        let (pkg, _d) = package("c", &[("base.apk", b"BASE"), ("config.de", b"DE")], None);
        let out = install_package(
            &AdbClient::new(addr),
            "s",
            &pkg,
            &all(&pkg),
            InstallOpts::default(),
        )
        .await
        .unwrap();
        assert_eq!(out.retry, Some("downgrade"));
        assert!(
            log.lock()
                .unwrap()
                .services
                .iter()
                .any(|s| s.contains("abandon"))
        );
    }

    #[tokio::test]
    async fn a_plan_with_problems_is_not_run() {
        let (addr, log) = mock(false, "Success\n").await;
        let (pkg, _d) = package("p", &[("config.de", b"DE")], None);
        let plan = pkg.plan(&DeviceProfile::default());
        let err = install_package(
            &AdbClient::new(addr),
            "s",
            &pkg,
            &plan,
            InstallOpts::default(),
        )
        .await
        .unwrap_err();
        assert!(err.contains("base APK"), "{err}");
        assert!(log.lock().unwrap().services.is_empty());
    }

    #[test]
    fn session_ids() {
        assert_eq!(
            session_id("Success: created install session [987654]\n"),
            Some(987654)
        );
        assert_eq!(session_id("Error: nope"), None);
    }
}
