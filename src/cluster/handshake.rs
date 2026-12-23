//! Mutual challenge-response handshake of the cluster protocol (v1).
//!
//! ```text
//! server -> client   version (1 byte) || server_nonce (32)
//! client -> server   client_nonce (32) || HMAC(psk, "adbhub-cluster-v1" || server_nonce || client_nonce)
//! server -> client   HMAC(psk, "adbhub-cluster-v1-server" || client_nonce || server_nonce)
//! ```
//!
//! Both sides contribute a fresh nonce, so a recorded response is useless
//! against a new connection, and the two MACs use different labels and
//! orderings, so one cannot be reflected as the other. The server verifies the
//! client first and sends nothing when that fails. After the third message the
//! socket is a plain byte pipe to the adb server.

use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use rand::Rng;
use sha2::Sha256;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const VERSION: u8 = 1;
/// Longest the whole handshake may take.
pub const TIMEOUT: Duration = Duration::from_secs(5);
/// Shortest accepted pre-shared key.
pub const MIN_PSK_LEN: usize = 32;

const NONCE_LEN: usize = 32;
const MAC_LEN: usize = 32;
const CLIENT_LABEL: &[u8] = b"adbhub-cluster-v1";
const SERVER_LABEL: &[u8] = b"adbhub-cluster-v1-server";

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Error)]
pub enum HandshakeError {
    #[error("handshake I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("handshake timed out")]
    Timeout,
    #[error("unsupported protocol version {0}")]
    Version(u8),
    #[error("authentication failed")]
    Auth,
}

/// The pre-shared key. Never printed: `Debug` is redacted.
#[derive(Clone)]
pub struct Psk(Vec<u8>);

impl std::fmt::Debug for Psk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Psk(<redacted>)")
    }
}

impl Psk {
    /// Wrap raw key bytes (trailing newlines stripped); at least [`MIN_PSK_LEN`] bytes.
    pub fn new(raw: &[u8]) -> anyhow::Result<Self> {
        let end = raw
            .iter()
            .rposition(|b| !matches!(b, b'\n' | b'\r'))
            .map_or(0, |i| i + 1);
        let key = &raw[..end];
        anyhow::ensure!(
            key.len() >= MIN_PSK_LEN,
            "cluster PSK must be at least {MIN_PSK_LEN} bytes"
        );
        Ok(Self(key.to_vec()))
    }

    pub fn load(path: &std::path::Path) -> anyhow::Result<Self> {
        use anyhow::Context;
        let raw = std::fs::read(path)
            .with_context(|| format!("reading cluster PSK file {}", path.display()))?;
        Self::new(&raw).with_context(|| format!("cluster PSK file {}", path.display()))
    }

    fn mac(&self, label: &[u8], first: &[u8], second: &[u8]) -> HmacSha256 {
        let mut mac = HmacSha256::new_from_slice(&self.0).expect("HMAC takes any key length");
        mac.update(label);
        mac.update(first);
        mac.update(second);
        mac
    }
}

fn random_nonce() -> [u8; NONCE_LEN] {
    let mut nonce = [0u8; NONCE_LEN];
    rand::rng().fill_bytes(&mut nonce);
    nonce
}

/// Server side: challenge the client and authenticate to it.
pub async fn server<S>(io: &mut S, psk: &Psk) -> Result<(), HandshakeError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    server_with_nonce(io, psk, random_nonce()).await
}

pub(crate) async fn server_with_nonce<S>(
    io: &mut S,
    psk: &Psk,
    server_nonce: [u8; NONCE_LEN],
) -> Result<(), HandshakeError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let run = async {
        let mut hello = [0u8; 1 + NONCE_LEN];
        hello[0] = VERSION;
        hello[1..].copy_from_slice(&server_nonce);
        io.write_all(&hello).await?;
        io.flush().await?;

        let mut reply = [0u8; NONCE_LEN + MAC_LEN];
        io.read_exact(&mut reply).await?;
        let (client_nonce, client_mac) = reply.split_at(NONCE_LEN);
        // `verify_slice` compares in constant time.
        psk.mac(CLIENT_LABEL, &server_nonce, client_nonce)
            .verify_slice(client_mac)
            .map_err(|_| HandshakeError::Auth)?;

        let proof = psk
            .mac(SERVER_LABEL, client_nonce, &server_nonce)
            .finalize()
            .into_bytes();
        io.write_all(&proof).await?;
        io.flush().await?;
        Ok(())
    };
    tokio::time::timeout(TIMEOUT, run)
        .await
        .map_err(|_| HandshakeError::Timeout)?
}

/// Client side: answer the server's challenge and verify the server in turn.
pub async fn client<S>(io: &mut S, psk: &Psk) -> Result<(), HandshakeError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    client_with_nonce(io, psk, random_nonce()).await
}

pub(crate) async fn client_with_nonce<S>(
    io: &mut S,
    psk: &Psk,
    client_nonce: [u8; NONCE_LEN],
) -> Result<(), HandshakeError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let run = async {
        let mut hello = [0u8; 1 + NONCE_LEN];
        io.read_exact(&mut hello).await?;
        if hello[0] != VERSION {
            return Err(HandshakeError::Version(hello[0]));
        }
        let server_nonce = &hello[1..];

        let proof = psk
            .mac(CLIENT_LABEL, server_nonce, &client_nonce)
            .finalize()
            .into_bytes();
        let mut reply = [0u8; NONCE_LEN + MAC_LEN];
        reply[..NONCE_LEN].copy_from_slice(&client_nonce);
        reply[NONCE_LEN..].copy_from_slice(&proof);
        io.write_all(&reply).await?;
        io.flush().await?;

        let mut server_mac = [0u8; MAC_LEN];
        io.read_exact(&mut server_mac).await?;
        psk.mac(SERVER_LABEL, &client_nonce, server_nonce)
            .verify_slice(&server_mac)
            .map_err(|_| HandshakeError::Auth)?;
        Ok(())
    };
    tokio::time::timeout(TIMEOUT, run)
        .await
        .map_err(|_| HandshakeError::Timeout)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    fn psk(fill: u8) -> Psk {
        Psk::new(&[fill; 40]).unwrap()
    }

    #[test]
    fn short_psk_is_refused() {
        assert!(Psk::new(&[b'a'; 31]).is_err());
        assert!(Psk::new(b"").is_err());
        // Trailing newline does not count towards the length.
        let mut raw = vec![b'a'; 31];
        raw.push(b'\n');
        assert!(Psk::new(&raw).is_err());
        assert!(Psk::new(&[b'a'; 32]).is_ok());
    }

    #[test]
    fn psk_debug_is_redacted() {
        assert!(!format!("{:?}", psk(b'x')).contains('x'));
    }

    #[tokio::test]
    async fn handshake_succeeds_with_same_psk() {
        let (mut a, mut b) = duplex(1024);
        let (s, c) = (psk(1), psk(1));
        let (rs, rc) = tokio::join!(server(&mut a, &s), client(&mut b, &c));
        rs.unwrap();
        rc.unwrap();
    }

    #[tokio::test]
    async fn wrong_psk_fails_both_sides() {
        let (mut a, mut b) = duplex(1024);
        let (s, c) = (psk(1), psk(2));
        let (rs, rc) = tokio::join!(server(&mut a, &s), client(&mut b, &c));
        assert!(matches!(rs, Err(HandshakeError::Auth)));
        assert!(rc.is_err());
    }

    #[tokio::test]
    async fn client_rejects_a_server_that_does_not_know_the_psk() {
        let (mut a, mut b) = duplex(1024);
        let c = psk(1);
        let fake_server = async {
            let mut hello = [7u8; 1 + NONCE_LEN];
            hello[0] = VERSION;
            a.write_all(&hello).await.unwrap();
            let mut reply = [0u8; NONCE_LEN + MAC_LEN];
            a.read_exact(&mut reply).await.unwrap();
            a.write_all(&[0u8; MAC_LEN]).await.unwrap();
        };
        let (_, rc) = tokio::join!(fake_server, client(&mut b, &c));
        assert!(matches!(rc, Err(HandshakeError::Auth)));
    }

    #[tokio::test]
    async fn client_rejects_a_reflected_client_proof() {
        // A server without the PSK that answers with the client's own MAC.
        let (mut a, mut b) = duplex(1024);
        let c = psk(1);
        let fake_server = async {
            let mut hello = [9u8; 1 + NONCE_LEN];
            hello[0] = VERSION;
            a.write_all(&hello).await.unwrap();
            let mut reply = [0u8; NONCE_LEN + MAC_LEN];
            a.read_exact(&mut reply).await.unwrap();
            a.write_all(&reply[NONCE_LEN..]).await.unwrap();
        };
        let (_, rc) = tokio::join!(fake_server, client(&mut b, &c));
        assert!(matches!(rc, Err(HandshakeError::Auth)));
    }

    #[tokio::test]
    async fn replayed_client_response_fails() {
        let key = psk(3);
        let server_nonce_1 = [1u8; NONCE_LEN];
        let server_nonce_2 = [2u8; NONCE_LEN];

        // Record a legitimate client response to the first server nonce.
        let (mut a, mut b) = duplex(1024);
        let recorded = async {
            let mut hello = [0u8; 1 + NONCE_LEN];
            b.read_exact(&mut hello).await.unwrap();
            let client_nonce = [5u8; NONCE_LEN];
            let proof = key
                .mac(CLIENT_LABEL, &hello[1..], &client_nonce)
                .finalize()
                .into_bytes();
            let mut reply = Vec::new();
            reply.extend_from_slice(&client_nonce);
            reply.extend_from_slice(&proof);
            b.write_all(&reply).await.unwrap();
            reply
        };
        let (rs, reply) = tokio::join!(server_with_nonce(&mut a, &key, server_nonce_1), recorded);
        rs.unwrap();

        // Replay it against a connection with a fresh server nonce.
        let (mut a, mut b) = duplex(1024);
        let replay = async {
            let mut hello = [0u8; 1 + NONCE_LEN];
            b.read_exact(&mut hello).await.unwrap();
            b.write_all(&reply).await.unwrap();
        };
        let (rs, ()) = tokio::join!(server_with_nonce(&mut a, &key, server_nonce_2), replay);
        assert!(matches!(rs, Err(HandshakeError::Auth)));
    }

    #[tokio::test]
    async fn unknown_version_is_refused() {
        let (mut a, mut b) = duplex(1024);
        let c = psk(1);
        let fake_server = async {
            let mut hello = [0u8; 1 + NONCE_LEN];
            hello[0] = 99;
            a.write_all(&hello).await.unwrap();
        };
        let (_, rc) = tokio::join!(fake_server, client(&mut b, &c));
        assert!(matches!(rc, Err(HandshakeError::Version(99))));
    }

    #[tokio::test(start_paused = true)]
    async fn silent_peer_times_out() {
        let (mut a, _b) = duplex(1024);
        let s = psk(1);
        let res = server(&mut a, &s).await;
        assert!(matches!(res, Err(HandshakeError::Timeout)));
    }
}
