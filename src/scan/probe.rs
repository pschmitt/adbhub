//! Asking one `ip:port` whether it speaks ADB: connect, send a `CNXN` and read
//! what comes back.

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::adbauth::AdbKey;
use super::banner::{self, HEADER_LEN, MAX_BANNER, Reply};
use super::model::{Found, ScanState, Source};

/// A closed or filtered port must not hold the scan up.
pub const CONNECT_TIMEOUT: Duration = Duration::from_millis(300);
/// How long an open port gets to answer the handshake.
pub const REPLY_TIMEOUT: Duration = Duration::from_millis(1000);

/// The handshake with `addr`: what it answered, `None` when it is not ADB. When the
/// device sends an `AUTH` token it is signed with each of `keys` in turn (a
/// device that trusts one answers with its banner); the public key is never sent.
pub async fn handshake(
    addr: SocketAddr,
    connect_timeout: Duration,
    reply_timeout: Duration,
    keys: &[AdbKey],
) -> Option<Reply> {
    let mut stream = tokio::time::timeout(connect_timeout, TcpStream::connect(addr))
        .await
        .ok()?
        .ok()?;
    let _ = stream.set_nodelay(true);
    let exchange = async {
        stream.write_all(&banner::cnxn_packet()).await.ok()?;
        let mut signed = false;
        let mut tried = keys.iter();
        loop {
            let mut head = [0u8; HEADER_LEN];
            stream.read_exact(&mut head).await.ok()?;
            let header = banner::parse_header(&head)?;
            let mut payload = Vec::new();
            if matches!(header.command, banner::A_CNXN | banner::A_AUTH) {
                let len = (header.len as usize).min(MAX_BANNER);
                payload.resize(len, 0);
                stream.read_exact(&mut payload).await.ok()?;
            }
            if header.command == banner::A_AUTH && header.arg0 == banner::AUTH_TOKEN {
                let Some(key) = tried.next() else {
                    return Some(Reply::Auth);
                };
                let key = key.clone();
                let sig = tokio::task::spawn_blocking(move || key.sign_token(&payload))
                    .await
                    .ok()??;
                stream
                    .write_all(&banner::auth_signature_packet(&sig))
                    .await
                    .ok()?;
                signed = true;
                continue;
            }
            return match banner::classify(header, &payload)? {
                Reply::Banner(b) if signed => Some(Reply::Authorized(b)),
                other => Some(other),
            };
        }
    };
    // The stream closes when it drops: nothing else is sent after the answer.
    tokio::time::timeout(reply_timeout, exchange).await.ok()?
}

/// The result for a port that answered `reply`.
pub fn found_from_reply(ip: Ipv4Addr, port: u16, reply: Reply) -> Found {
    let with_banner = |state, b: banner::Banner| {
        let mut f = Found::new(ip, port, Source::Probe, state);
        f.model = b.model;
        f.product = b.product;
        f.device = b.device;
        f
    };
    match reply {
        Reply::Banner(b) => with_banner(ScanState::Connectable, b),
        Reply::Authorized(b) => with_banner(ScanState::Authorized, b),
        Reply::Auth => Found::new(ip, port, Source::Probe, ScanState::NeedsAuthorization),
        Reply::Tls => {
            let mut f = Found::new(ip, port, Source::Probe, ScanState::Connectable);
            f.tls = true;
            f
        }
    }
}

/// Probe `ip:port`, signing an `AUTH` token with `keys`.
pub async fn probe(ip: Ipv4Addr, port: u16, keys: &[AdbKey]) -> Option<Found> {
    let reply = handshake(
        SocketAddr::from((ip, port)),
        CONNECT_TIMEOUT,
        REPLY_TIMEOUT,
        keys,
    )
    .await?;
    Some(found_from_reply(ip, port, reply))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    const T: Duration = Duration::from_millis(300);

    fn packet(command: u32, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for w in [
            command,
            1,
            2,
            payload.len() as u32,
            0,
            command ^ 0xffff_ffff,
        ] {
            out.extend_from_slice(&w.to_le_bytes());
        }
        out.extend_from_slice(payload);
        out
    }

    /// A loopback server that reads the client's CNXN and answers `reply` (or nothing).
    async fn server(reply: Option<Vec<u8>>) -> SocketAddr {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = l.accept().await else {
                    return;
                };
                let reply = reply.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 64];
                    let _ = s.read(&mut buf).await;
                    if let Some(r) = reply {
                        let _ = s.write_all(&r).await;
                    }
                    tokio::time::sleep(Duration::from_secs(2)).await;
                });
            }
        });
        addr
    }

    #[tokio::test]
    async fn reads_a_banner() {
        let addr = server(Some(packet(
            banner::A_CNXN,
            b"device::ro.product.name=sunfish;ro.product.model=Pixel 4a;ro.product.device=sunfish;",
        )))
        .await;
        let reply = handshake(addr, T, T, &[]).await.unwrap();
        let f = found_from_reply(Ipv4Addr::LOCALHOST, addr.port(), reply);
        assert_eq!(f.state, ScanState::Connectable);
        assert_eq!(f.model.as_deref(), Some("Pixel 4a"));
        assert_eq!(f.product.as_deref(), Some("sunfish"));
        assert_eq!(f.sources, [Source::Probe]);
    }

    /// A fake adbd that trusts the key `(n, e)`: it sends an `AUTH TOKEN`, checks the
    /// signature it gets back and answers `CNXN` for a good one, a new token for a bad
    /// one. `pubkey` is set when a client offers its public key.
    async fn auth_server(
        trusted: (num_bigint::BigUint, num_bigint::BigUint),
        pubkey: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> SocketAddr {
        use num_bigint::BigUint;
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = l.accept().await else {
                    return;
                };
                let (n, e) = trusted.clone();
                let pubkey = pubkey.clone();
                tokio::spawn(async move {
                    let mut cnxn = [0u8; HEADER_LEN + 7];
                    if s.read_exact(&mut cnxn).await.is_err() {
                        return;
                    }
                    let token = [5u8; 20];
                    for _ in 0..8 {
                        let _ = s.write_all(&packet(banner::A_AUTH, &token)).await;
                        let mut head = [0u8; HEADER_LEN];
                        if s.read_exact(&mut head).await.is_err() {
                            return;
                        }
                        let h = banner::parse_header(&head).unwrap();
                        let mut body = vec![0; h.len as usize];
                        let _ = s.read_exact(&mut body).await;
                        if h.arg0 == 3 {
                            pubkey.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                        let em = BigUint::from_bytes_be(&body).modpow(&e, &n).to_bytes_be();
                        if h.arg0 == banner::AUTH_SIGNATURE && em.ends_with(&token) {
                            let _ = s
                                .write_all(&packet(
                                    banner::A_CNXN,
                                    b"device::ro.product.name=kirkwood;ro.product.model=Streamer;",
                                ))
                                .await;
                            return;
                        }
                    }
                });
            }
        });
        addr
    }

    fn adb_key(
        parts: &(
            num_bigint::BigUint,
            num_bigint::BigUint,
            num_bigint::BigUint,
        ),
    ) -> AdbKey {
        use crate::scan::adbauth::tests::{pem, pkcs1};
        AdbKey::from_pem(&pem(
            "RSA PRIVATE KEY",
            &pkcs1(&parts.0, &parts.1, &parts.2),
        ))
        .unwrap()
    }

    #[tokio::test]
    async fn a_trusted_key_turns_auth_into_authorized_with_a_banner() {
        use crate::scan::adbauth::tests::{other_test_key, test_key};
        let (ours, theirs) = (test_key(), other_test_key());
        let pubkey = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let addr = auth_server((ours.0.clone(), ours.1.clone()), pubkey.clone()).await;

        // The wrong key first, then the right one: the second token is signed again.
        let keys = [adb_key(&theirs), adb_key(&ours)];
        let reply = handshake(addr, T, Duration::from_secs(5), &keys)
            .await
            .unwrap();
        let f = found_from_reply(Ipv4Addr::LOCALHOST, addr.port(), reply);
        assert_eq!(f.state, ScanState::Authorized);
        assert_eq!(f.model.as_deref(), Some("Streamer"));
        assert_eq!(f.product.as_deref(), Some("kirkwood"));

        // No key, or only an unknown one: still "needs authorization", no banner.
        for keys in [vec![], vec![adb_key(&theirs)]] {
            let reply = handshake(addr, T, Duration::from_secs(5), &keys)
                .await
                .unwrap();
            assert_eq!(reply, Reply::Auth);
        }
        // A scan never offers a public key.
        assert!(!pubkey.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn auth_means_needs_authorization() {
        let addr = server(Some(packet(banner::A_AUTH, &[0; 20]))).await;
        let reply = handshake(addr, T, T, &[]).await.unwrap();
        let f = found_from_reply(Ipv4Addr::LOCALHOST, addr.port(), reply);
        assert_eq!(f.state, ScanState::NeedsAuthorization);
    }

    #[tokio::test]
    async fn stls_is_adb_over_tls() {
        let addr = server(Some(packet(banner::A_STLS, b""))).await;
        let reply = handshake(addr, T, T, &[]).await.unwrap();
        let f = found_from_reply(Ipv4Addr::LOCALHOST, addr.port(), reply);
        assert!(f.tls);
        assert_eq!(f.state, ScanState::Connectable);
    }

    #[tokio::test]
    async fn other_services_and_silent_ports_are_not_adb() {
        let http = server(Some(
            b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n".to_vec(),
        ))
        .await;
        assert_eq!(handshake(http, T, T, &[]).await, None);
        let silent = server(None).await;
        assert_eq!(
            handshake(silent, T, Duration::from_millis(100), &[]).await,
            None
        );
        // A port nobody listens on.
        let closed = {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            l.local_addr().unwrap()
        };
        assert_eq!(handshake(closed, T, T, &[]).await, None);
    }
}
