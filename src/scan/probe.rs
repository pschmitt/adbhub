//! Asking one `ip:port` whether it speaks ADB: connect, send a `CNXN` and read
//! what comes back.

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::banner::{self, HEADER_LEN, MAX_BANNER, Reply};
use super::model::{Found, ScanState, Source};

/// A closed or filtered port must not hold the scan up.
pub const CONNECT_TIMEOUT: Duration = Duration::from_millis(300);
/// How long an open port gets to answer the handshake.
pub const REPLY_TIMEOUT: Duration = Duration::from_millis(1000);

/// The handshake with `addr`: what it answered, `None` when it is not ADB.
pub async fn handshake(
    addr: SocketAddr,
    connect_timeout: Duration,
    reply_timeout: Duration,
) -> Option<Reply> {
    let mut stream = tokio::time::timeout(connect_timeout, TcpStream::connect(addr))
        .await
        .ok()?
        .ok()?;
    let _ = stream.set_nodelay(true);
    let exchange = async {
        stream.write_all(&banner::cnxn_packet()).await.ok()?;
        let mut head = [0u8; HEADER_LEN];
        stream.read_exact(&mut head).await.ok()?;
        let header = banner::parse_header(&head)?;
        let mut payload = Vec::new();
        if header.command == banner::A_CNXN {
            let len = (header.len as usize).min(MAX_BANNER);
            payload.resize(len, 0);
            stream.read_exact(&mut payload).await.ok()?;
        }
        banner::classify(header, &payload)
    };
    tokio::time::timeout(reply_timeout, exchange).await.ok()?
}

/// The result for a port that answered `reply`.
pub fn found_from_reply(ip: Ipv4Addr, port: u16, reply: Reply) -> Found {
    match reply {
        Reply::Banner(b) => {
            let mut f = Found::new(ip, port, Source::Probe, ScanState::Connectable);
            f.model = b.model;
            f.product = b.product;
            f.device = b.device;
            f
        }
        Reply::Auth => Found::new(ip, port, Source::Probe, ScanState::NeedsAuthorization),
        Reply::Tls => {
            let mut f = Found::new(ip, port, Source::Probe, ScanState::Connectable);
            f.tls = true;
            f
        }
    }
}

/// Probe `ip:port`.
pub async fn probe(ip: Ipv4Addr, port: u16) -> Option<Found> {
    let reply = handshake(SocketAddr::from((ip, port)), CONNECT_TIMEOUT, REPLY_TIMEOUT).await?;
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
        let reply = handshake(addr, T, T).await.unwrap();
        let f = found_from_reply(Ipv4Addr::LOCALHOST, addr.port(), reply);
        assert_eq!(f.state, ScanState::Connectable);
        assert_eq!(f.model.as_deref(), Some("Pixel 4a"));
        assert_eq!(f.product.as_deref(), Some("sunfish"));
        assert_eq!(f.sources, [Source::Probe]);
    }

    #[tokio::test]
    async fn auth_means_needs_authorization() {
        let addr = server(Some(packet(banner::A_AUTH, &[0; 20]))).await;
        let reply = handshake(addr, T, T).await.unwrap();
        let f = found_from_reply(Ipv4Addr::LOCALHOST, addr.port(), reply);
        assert_eq!(f.state, ScanState::NeedsAuthorization);
    }

    #[tokio::test]
    async fn stls_is_adb_over_tls() {
        let addr = server(Some(packet(banner::A_STLS, b""))).await;
        let reply = handshake(addr, T, T).await.unwrap();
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
        assert_eq!(handshake(http, T, T).await, None);
        let silent = server(None).await;
        assert_eq!(handshake(silent, T, Duration::from_millis(100)).await, None);
        // A port nobody listens on.
        let closed = {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            l.local_addr().unwrap()
        };
        assert_eq!(handshake(closed, T, T).await, None);
    }
}
