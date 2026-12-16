//! Signing the device's `AUTH` token with the adb key of the user running adbhub,
//! as the adb server does, so a scan can tell a device that already trusts this
//! host (it answers with its `CNXN` banner) from one that would ask for approval.
//!
//! Only the signature is ever sent. The public key (`AUTH RSAPUBLICKEY`) is
//! not: that would pop an authorization prompt on devices that do not know us.
//! The private key is read from the same places adb reads it: the files and
//! directories of `ADB_VENDOR_KEYS`, then `$ANDROID_USER_HOME/.android/adbkey`
//! and `~/.android/adbkey`.

use std::path::{Path, PathBuf};

use base64::Engine;
use num_bigint::BigUint;
use sha2::{Digest, Sha256};

/// ASN.1 `DigestInfo` prefix of SHA-1: adb signs the 20-byte token as if it were
/// already a SHA-1 digest (`RSA_sign(NID_sha1, token, 20)`).
const SHA1_DIGEST_INFO: [u8; 15] = [
    0x30, 0x21, 0x30, 0x09, 0x06, 0x05, 0x2b, 0x0e, 0x03, 0x02, 0x1a, 0x05, 0x00, 0x04, 0x14,
];
/// The keys tried per device (adb offers every key it has; a handful is plenty).
pub const MAX_KEYS: usize = 4;

/// An RSA private key: the modulus and the private exponent.
#[derive(Clone)]
pub struct AdbKey {
    n: BigUint,
    d: BigUint,
    /// A stable short id for logs and tests; never the key itself.
    pub id: String,
}

impl std::fmt::Debug for AdbKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AdbKey({})", self.id)
    }
}

/// One DER element: its tag and contents, and what follows it.
fn der(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first < 0x80 {
        (usize::from(first), rest)
    } else {
        let n = usize::from(first & 0x7f);
        if n == 0 || n > 4 || rest.len() < n {
            return None;
        }
        let len = rest[..n]
            .iter()
            .fold(0usize, |a, b| (a << 8) | usize::from(*b));
        (len, &rest[n..])
    };
    (rest.len() >= len).then(|| (tag, &rest[..len], &rest[len..]))
}

/// The modulus and private exponent of a DER PKCS#1 `RSAPrivateKey`, or of a
/// PKCS#8 `PrivateKeyInfo` wrapping one.
fn parse_der(der_bytes: &[u8]) -> Option<(BigUint, BigUint)> {
    let (tag, body, _) = der(der_bytes)?;
    (tag == 0x30).then_some(())?;
    let (t, version, rest) = der(body)?;
    (t == 0x02 && version == [0]).then_some(())?;
    let (t, second, rest2) = der(rest)?;
    if t == 0x30 {
        // PKCS#8: version, AlgorithmIdentifier, OCTET STRING holding the PKCS#1 key.
        let (t, inner, _) = der(rest2)?;
        (t == 0x04).then_some(())?;
        return parse_der(inner);
    }
    // PKCS#1: version, n, e, d, ...
    (t == 0x02).then_some(())?;
    let (t, _e, rest3) = der(rest2)?;
    (t == 0x02).then_some(())?;
    let (t, d, _) = der(rest3)?;
    (t == 0x02).then_some(())?;
    Some((BigUint::from_bytes_be(second), BigUint::from_bytes_be(d)))
}

impl AdbKey {
    /// Read a PEM private key (`BEGIN PRIVATE KEY` or `BEGIN RSA PRIVATE KEY`).
    pub fn from_pem(pem: &str) -> Option<Self> {
        let b64: String = pem
            .lines()
            .map(str::trim)
            .skip_while(|l| !l.starts_with("-----BEGIN"))
            .skip(1)
            .take_while(|l| !l.starts_with("-----END"))
            .collect();
        if !pem.contains("PRIVATE KEY") || pem.contains("ENCRYPTED") {
            return None;
        }
        let raw = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
        let (n, d) = parse_der(&raw)?;
        let id: String = Sha256::digest(n.to_bytes_be())[..4]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Some(Self { n, d, id })
    }

    /// The signature adb sends for an `AUTH TOKEN`: RSA PKCS#1 v1.5 over the
    /// token as a SHA-1 digest.
    pub fn sign_token(&self, token: &[u8]) -> Option<Vec<u8>> {
        let k = usize::try_from(self.n.bits().div_ceil(8)).ok()?;
        let t_len = SHA1_DIGEST_INFO.len() + token.len();
        if token.len() != 20 || k < t_len + 11 {
            return None;
        }
        let mut em = vec![0xff; k];
        em[0] = 0;
        em[1] = 1;
        em[k - t_len - 1] = 0;
        em[k - t_len..k - token.len()].copy_from_slice(&SHA1_DIGEST_INFO);
        em[k - token.len()..].copy_from_slice(token);
        let sig = BigUint::from_bytes_be(&em)
            .modpow(&self.d, &self.n)
            .to_bytes_be();
        let mut out = vec![0; k - sig.len()];
        out.extend_from_slice(&sig);
        Some(out)
    }
}

fn read_key(path: &Path) -> Option<AdbKey> {
    AdbKey::from_pem(&std::fs::read_to_string(path).ok()?)
}

/// The key files adb would use, in order: `ADB_VENDOR_KEYS` entries (a directory
/// holds `*.adb_key` files), then the user's default `adbkey`.
pub fn key_paths(
    vendor_keys: Option<&str>,
    android_user_home: Option<&Path>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in vendor_keys
        .unwrap_or_default()
        .split(':')
        .filter(|e| !e.is_empty())
    {
        let p = PathBuf::from(entry);
        if p.is_dir() {
            let mut files: Vec<PathBuf> = std::fs::read_dir(&p)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|f| f.extension().is_some_and(|x| x == "adb_key"))
                .collect();
            files.sort();
            out.extend(files);
        } else {
            out.push(p);
        }
    }
    if let Some(dir) = android_user_home {
        out.push(dir.join(".android/adbkey"));
        out.push(dir.join("adbkey"));
    }
    if let Some(home) = home {
        out.push(home.join(".android/adbkey"));
    }
    out.dedup();
    out
}

/// The keys of the user running adbhub (none when they have no adb key).
pub fn load_keys() -> Vec<AdbKey> {
    let vendor = std::env::var("ADB_VENDOR_KEYS").ok();
    let user_home = std::env::var_os("ANDROID_USER_HOME").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut keys: Vec<AdbKey> = Vec::new();
    for path in key_paths(vendor.as_deref(), user_home.as_deref(), home.as_deref()) {
        if let Some(key) = read_key(&path)
            && !keys.iter().any(|k| k.id == key.id)
        {
            keys.push(key);
        }
        if keys.len() >= MAX_KEYS {
            break;
        }
    }
    keys
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use num_bigint::BigInt;

    fn der_len(len: usize) -> Vec<u8> {
        if len < 0x80 {
            vec![len as u8]
        } else {
            let bytes: Vec<u8> = len
                .to_be_bytes()
                .into_iter()
                .skip_while(|b| *b == 0)
                .collect();
            let mut out = vec![0x80 | bytes.len() as u8];
            out.extend(bytes);
            out
        }
    }

    fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        out.extend(der_len(body.len()));
        out.extend_from_slice(body);
        out
    }

    fn int(v: &BigUint) -> Vec<u8> {
        let mut b = v.to_bytes_be();
        if b[0] & 0x80 != 0 {
            b.insert(0, 0);
        }
        tlv(0x02, &b)
    }

    fn inverse(e: &BigUint, phi: &BigUint) -> BigUint {
        let (mut r0, mut r1) = (BigInt::from(phi.clone()), BigInt::from(e.clone()));
        let (mut t0, mut t1) = (BigInt::from(0), BigInt::from(1));
        while r1 != BigInt::from(0) {
            let q = &r0 / &r1;
            (r0, r1) = (r1.clone(), r0 - &q * r1);
            (t0, t1) = (t1.clone(), t0 - &q * t1);
        }
        let phi = BigInt::from(phi.clone());
        (((t0 % &phi) + &phi) % &phi).to_biguint().unwrap()
    }

    /// A throwaway 507-bit key built from two well-known primes (never a real adb key).
    pub(crate) fn test_key() -> (BigUint, BigUint, BigUint) {
        let q: BigUint = (BigUint::from(1u8) << 252usize)
            + BigUint::parse_bytes(b"27742317777372353535851937790883648493", 10).unwrap();
        test_key_with(&q)
    }

    /// Another throwaway key, with the Mersenne prime 2^127-1 as second factor.
    pub(crate) fn other_test_key() -> (BigUint, BigUint, BigUint) {
        test_key_with(&((BigUint::from(1u8) << 127usize) - BigUint::from(1u8)))
    }

    fn test_key_with(q: &BigUint) -> (BigUint, BigUint, BigUint) {
        let p: BigUint = (BigUint::from(1u8) << 255usize) - BigUint::from(19u8);
        let e = BigUint::from(65537u32);
        let one = BigUint::from(1u8);
        let phi = (&p - &one) * (q - &one);
        (&p * q, e.clone(), inverse(&e, &phi))
    }

    pub(crate) fn pkcs1(n: &BigUint, e: &BigUint, d: &BigUint) -> Vec<u8> {
        let zero = BigUint::from(0u8);
        let mut body = tlv(0x02, &[0]);
        for v in [n, e, d, &zero, &zero, &zero, &zero, &zero] {
            body.extend(if v == &zero { tlv(0x02, &[0]) } else { int(v) });
        }
        tlv(0x30, &body)
    }

    pub(crate) fn pem(label: &str, der: &[u8]) -> String {
        let b64 = base64::engine::general_purpose::STANDARD.encode(der);
        let lines: Vec<&str> = b64
            .as_bytes()
            .chunks(64)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect();
        format!(
            "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
            lines.join("\n")
        )
    }

    fn pkcs8(inner: &[u8]) -> Vec<u8> {
        let alg = tlv(
            0x30,
            &[
                tlv(
                    0x06,
                    &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01],
                ),
                tlv(0x05, &[]),
            ]
            .concat(),
        );
        tlv(0x30, &[tlv(0x02, &[0]), alg, tlv(0x04, inner)].concat())
    }

    #[test]
    fn signatures_verify_with_the_public_exponent() {
        let (n, e, d) = test_key();
        let one = pkcs1(&n, &e, &d);
        for text in [
            pem("RSA PRIVATE KEY", &one),
            pem("PRIVATE KEY", &pkcs8(&one)),
        ] {
            let key = AdbKey::from_pem(&text).expect("parses");
            let token = [7u8; 20];
            let sig = key.sign_token(&token).unwrap();
            assert_eq!(sig.len(), 64);
            let em = BigUint::from_bytes_be(&sig).modpow(&e, &n).to_bytes_be();
            // 00 01 FF.. 00 DigestInfo token; the leading 00 is dropped by the integer.
            assert_eq!(em[0], 1);
            let tail = &em[em.len() - 35..];
            assert_eq!(&tail[..15], &SHA1_DIGEST_INFO);
            assert_eq!(&tail[15..], &token);
            assert_eq!(em[em.len() - 36], 0);
            assert!(em[1..em.len() - 36].iter().all(|b| *b == 0xff));
            // Only 20-byte tokens are signed.
            assert_eq!(key.sign_token(&[1; 19]), None);
        }
    }

    #[test]
    fn unreadable_or_encrypted_keys_are_ignored() {
        assert!(AdbKey::from_pem("not a key").is_none());
        assert!(
            AdbKey::from_pem(
                "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n"
            )
            .is_none()
        );
        assert!(
            AdbKey::from_pem("-----BEGIN PRIVATE KEY-----\n!!!\n-----END PRIVATE KEY-----\n")
                .is_none()
        );
    }

    #[test]
    fn key_paths_follow_adb() {
        let dir = std::env::temp_dir().join(format!("adbhub-keys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b.adb_key"), "x").unwrap();
        std::fs::write(dir.join("a.adb_key"), "x").unwrap();
        std::fs::write(dir.join("other"), "x").unwrap();
        let vendor = format!("{}:/nonexistent/key", dir.display());
        let paths = key_paths(Some(&vendor), Some(Path::new("/u")), Some(Path::new("/h")));
        assert_eq!(
            paths,
            [
                dir.join("a.adb_key"),
                dir.join("b.adb_key"),
                PathBuf::from("/nonexistent/key"),
                PathBuf::from("/u/.android/adbkey"),
                PathBuf::from("/u/adbkey"),
                PathBuf::from("/h/.android/adbkey"),
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert!(key_paths(None, None, None).is_empty());
    }
}
