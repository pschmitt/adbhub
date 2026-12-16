//! The ADB connection handshake as far as a scan needs it: build the host's
//! `CNXN` packet and read what the device answers.
//!
//! * `CNXN` with a banner (`device::ro.product.name=...;ro.product.model=...;`):
//!   the device accepts the connection without asking for a key.
//! * `AUTH`: the device wants a signed token. The scan signs it with the adb key
//!   of the user running adbhub; a device that trusts the key answers `CNXN`
//!   ("authorized"), otherwise this host's key has to be authorized on the device
//!   first ("needs authorization").
//! * `STLS`: the device speaks ADB over TLS (Android 11+ wireless debugging).

/// `AUTH` argument 0: the device's token to sign / our signature of it.
pub const AUTH_TOKEN: u32 = 1;
pub const AUTH_SIGNATURE: u32 = 2;

/// `CNXN`, `AUTH` and `STLS` as little-endian command words.
pub const A_CNXN: u32 = 0x4e58_4e43;
pub const A_AUTH: u32 = 0x4854_5541;
pub const A_STLS: u32 = 0x534c_5453;

/// Protocol version with no payload checksum (`A_VERSION_SKIP_CHECKSUM`).
const VERSION: u32 = 0x0100_0001;
const MAX_PAYLOAD: u32 = 256 * 1024;
/// The longest banner read: real ones are a few hundred bytes.
pub const MAX_BANNER: usize = 4096;
pub const HEADER_LEN: usize = 24;

/// The host side of the handshake: a `CNXN` packet announcing a plain host.
pub fn cnxn_packet() -> Vec<u8> {
    let data = b"host::\0";
    let checksum: u32 = data.iter().map(|b| u32::from(*b)).sum();
    let mut out = Vec::with_capacity(HEADER_LEN + data.len());
    for word in [
        A_CNXN,
        VERSION,
        MAX_PAYLOAD,
        data.len() as u32,
        checksum,
        A_CNXN ^ 0xffff_ffff,
    ] {
        out.extend_from_slice(&word.to_le_bytes());
    }
    out.extend_from_slice(data);
    out
}

/// The host's answer to an `AUTH TOKEN`: the token signed with an adb key. The
/// public key is never offered (it would ask the user of the device to approve us).
pub fn auth_signature_packet(signature: &[u8]) -> Vec<u8> {
    let checksum: u32 = signature.iter().map(|b| u32::from(*b)).sum();
    let mut out = Vec::with_capacity(HEADER_LEN + signature.len());
    for word in [
        A_AUTH,
        AUTH_SIGNATURE,
        0,
        signature.len() as u32,
        checksum,
        A_AUTH ^ 0xffff_ffff,
    ] {
        out.extend_from_slice(&word.to_le_bytes());
    }
    out.extend_from_slice(signature);
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub command: u32,
    pub arg0: u32,
    pub arg1: u32,
    pub len: u32,
}

/// The header of a reply; `None` when it is too short or its magic is wrong.
pub fn parse_header(raw: &[u8]) -> Option<Header> {
    if raw.len() < HEADER_LEN {
        return None;
    }
    let word = |i: usize| u32::from_le_bytes([raw[i], raw[i + 1], raw[i + 2], raw[i + 3]]);
    let header = Header {
        command: word(0),
        arg0: word(4),
        arg1: word(8),
        len: word(12),
    };
    (word(20) == header.command ^ 0xffff_ffff).then_some(header)
}

/// What a `CNXN` banner says about the device.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Banner {
    /// `device`, `bootloader`, `recovery`, ... (the part before `::`).
    pub kind: String,
    pub product: Option<String>,
    pub model: Option<String>,
    pub device: Option<String>,
    pub features: Option<String>,
}

pub fn parse_banner(text: &str) -> Banner {
    let text = text.trim_end_matches('\0').trim();
    let (kind, props) = text.split_once("::").unwrap_or((text, ""));
    let mut banner = Banner {
        kind: kind.to_owned(),
        ..Banner::default()
    };
    for prop in props.split(';') {
        let Some((key, value)) = prop.split_once('=') else {
            continue;
        };
        let value = (!value.is_empty()).then(|| value.to_owned());
        match key {
            "ro.product.name" => banner.product = value,
            "ro.product.model" => banner.model = value,
            "ro.product.device" => banner.device = value,
            "features" => banner.features = value,
            _ => {}
        }
    }
    banner
}

/// What a probed port answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Banner(Banner),
    /// A banner the device only gave after accepting our signature.
    Authorized(Banner),
    Auth,
    Tls,
}

/// Read a reply: the header, and for `CNXN` the banner in `payload`. `None`: not ADB.
pub fn classify(header: Header, payload: &[u8]) -> Option<Reply> {
    match header.command {
        A_CNXN => Some(Reply::Banner(parse_banner(&String::from_utf8_lossy(
            payload,
        )))),
        A_AUTH => Some(Reply::Auth),
        A_STLS => Some(Reply::Tls),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn cnxn_packet_is_well_formed() {
        let p = cnxn_packet();
        let h = parse_header(&p).unwrap();
        assert_eq!(h.command, A_CNXN);
        assert_eq!(h.len as usize, p.len() - HEADER_LEN);
        assert_eq!(&p[..4], b"CNXN");
        assert_eq!(&p[HEADER_LEN..], b"host::\0");
    }

    #[test]
    fn banner_gives_product_model_device() {
        let b = parse_banner(
            "device::ro.product.name=sailfish;ro.product.model=Pixel;ro.product.device=sailfish;features=cmd,shell_v2\0",
        );
        assert_eq!(b.kind, "device");
        assert_eq!(b.product.as_deref(), Some("sailfish"));
        assert_eq!(b.model.as_deref(), Some("Pixel"));
        assert_eq!(b.device.as_deref(), Some("sailfish"));
        assert_eq!(b.features.as_deref(), Some("cmd,shell_v2"));
        let bare = parse_banner("device::");
        assert_eq!(bare.kind, "device");
        assert_eq!(bare.model, None);
        let empty = parse_banner("recovery::ro.product.model=;x");
        assert_eq!((empty.kind.as_str(), empty.model), ("recovery", None));
    }

    #[test]
    fn replies_are_told_apart() {
        let cnxn = packet(A_CNXN, b"device::ro.product.model=P");
        let h = parse_header(&cnxn).unwrap();
        match classify(h, &cnxn[HEADER_LEN..]) {
            Some(Reply::Banner(b)) => assert_eq!(b.model.as_deref(), Some("P")),
            other => panic!("{other:?}"),
        }
        let auth = packet(A_AUTH, &[0; 20]);
        assert_eq!(
            classify(parse_header(&auth).unwrap(), &[]),
            Some(Reply::Auth)
        );
        let stls = packet(A_STLS, b"");
        assert_eq!(
            classify(parse_header(&stls).unwrap(), &[]),
            Some(Reply::Tls)
        );
        let other = packet(0x1234_5678, b"");
        assert_eq!(classify(parse_header(&other).unwrap(), &[]), None);
    }

    #[test]
    fn the_signature_packet_carries_only_a_signature() {
        let p = auth_signature_packet(&[9; 256]);
        let h = parse_header(&p).unwrap();
        assert_eq!((h.command, h.arg0, h.len), (A_AUTH, AUTH_SIGNATURE, 256));
        assert_eq!(p.len(), HEADER_LEN + 256);
    }

    #[test]
    fn bad_headers_are_rejected() {
        assert_eq!(parse_header(b"short"), None);
        let mut p = packet(A_CNXN, b"");
        p[20] ^= 1;
        assert_eq!(parse_header(&p), None);
        assert_eq!(
            parse_header(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"),
            None
        );
    }
}
