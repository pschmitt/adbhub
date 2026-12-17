//! A small reader for the zip files this module meets: APKs and the split
//! bundles (`.apks`, `.xapk`, `.apkm`) that hold APKs.
//!
//! It reads the central directory (zip64 included) and then gives every entry
//! as a plain byte range of the file, so a *stored* entry (what bundletool
//! writes for the APKs inside an `.apks`) is read in place and a nested APK
//! can be parsed without copying it. A deflated entry is inflated while
//! reading. Encrypted entries are detected, never read.

use std::io::{self, Read, Seek, SeekFrom};

use flate2::read::DeflateDecoder;

const EOCD_SIG: u32 = 0x0605_4b50;
const EOCD64_LOC_SIG: u32 = 0x0706_4b50;
const EOCD64_SIG: u32 = 0x0606_4b50;
const CEN_SIG: u32 = 0x0201_4b50;
const LOC_SIG: u32 = 0x0403_4b50;

/// Ceiling for the number of entries (a malicious directory could claim 2^32).
const MAX_ENTRIES: u64 = 200_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub method: u16,
    pub flags: u16,
    pub compressed: u64,
    pub size: u64,
    header_offset: u64,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.name.ends_with('/')
    }

    pub fn encrypted(&self) -> bool {
        self.flags & 1 != 0 || self.method == 99
    }

    pub fn stored(&self) -> bool {
        self.method == 0
    }
}

#[derive(Debug, Clone, Default)]
pub struct ZipIndex {
    pub entries: Vec<Entry>,
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(a)
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_owned())
}

impl ZipIndex {
    pub fn read<R: Read + Seek>(r: &mut R) -> io::Result<Self> {
        let len = r.seek(SeekFrom::End(0))?;
        if len < 22 {
            return Err(bad("not a zip file"));
        }
        // The end-of-central-directory record sits in the last 64 KiB + 22 bytes.
        let tail_len = len.min(65_557);
        r.seek(SeekFrom::Start(len - tail_len))?;
        let mut tail = vec![0u8; tail_len as usize];
        r.read_exact(&mut tail)?;
        let eocd = (0..=tail.len() - 22)
            .rev()
            .find(|&i| u32_at(&tail, i) == EOCD_SIG)
            .ok_or_else(|| bad("not a zip file (no end record)"))?;
        let mut count = u64::from(u16_at(&tail, eocd + 10));
        let mut cd_size = u64::from(u32_at(&tail, eocd + 12));
        let mut cd_off = u64::from(u32_at(&tail, eocd + 16));
        if (count == 0xffff || cd_size == 0xffff_ffff || cd_off == 0xffff_ffff)
            && eocd >= 20
            && u32_at(&tail, eocd - 20) == EOCD64_LOC_SIG
        {
            let off64 = u64_at(&tail, eocd - 20 + 8);
            r.seek(SeekFrom::Start(off64))?;
            let mut h = [0u8; 56];
            r.read_exact(&mut h)?;
            if u32_at(&h, 0) != EOCD64_SIG {
                return Err(bad("broken zip64 end record"));
            }
            count = u64_at(&h, 32);
            cd_size = u64::from_le_bytes(h[40..48].try_into().expect("8 bytes"));
            cd_off = u64::from_le_bytes(h[48..56].try_into().expect("8 bytes"));
        }
        if count > MAX_ENTRIES || cd_size > len || cd_off > len {
            return Err(bad("implausible zip directory"));
        }
        r.seek(SeekFrom::Start(cd_off))?;
        let mut dir = vec![0u8; cd_size as usize];
        r.read_exact(&mut dir)?;
        let mut entries = Vec::new();
        let mut at = 0usize;
        for _ in 0..count {
            if at + 46 > dir.len() || u32_at(&dir, at) != CEN_SIG {
                return Err(bad("broken zip directory"));
            }
            let flags = u16_at(&dir, at + 8);
            let method = u16_at(&dir, at + 10);
            let mut compressed = u64::from(u32_at(&dir, at + 20));
            let mut size = u64::from(u32_at(&dir, at + 24));
            let name_len = u16_at(&dir, at + 28) as usize;
            let extra_len = u16_at(&dir, at + 30) as usize;
            let comment_len = u16_at(&dir, at + 32) as usize;
            let mut header_offset = u64::from(u32_at(&dir, at + 42));
            let name_at = at + 46;
            let end = name_at + name_len + extra_len + comment_len;
            if end > dir.len() {
                return Err(bad("broken zip directory entry"));
            }
            let name = String::from_utf8_lossy(&dir[name_at..name_at + name_len]).into_owned();
            // zip64 extra field: the values that did not fit, in order.
            let extra = &dir[name_at + name_len..name_at + name_len + extra_len];
            let mut e = 0;
            while e + 4 <= extra.len() {
                let id = u16_at(extra, e);
                let sz = u16_at(extra, e + 2) as usize;
                let body = &extra[(e + 4).min(extra.len())..(e + 4 + sz).min(extra.len())];
                if id == 1 {
                    let mut it = body
                        .as_chunks::<8>()
                        .0
                        .iter()
                        .map(|c| u64::from_le_bytes(*c));
                    let want = [
                        size == 0xffff_ffff,
                        compressed == 0xffff_ffff,
                        header_offset == 0xffff_ffff,
                    ];
                    for (v, wanted) in [&mut size, &mut compressed, &mut header_offset]
                        .into_iter()
                        .zip(want)
                    {
                        if wanted && let Some(n) = it.next() {
                            *v = n;
                        }
                    }
                }
                e += 4 + sz;
            }
            entries.push(Entry {
                name,
                method,
                flags,
                compressed,
                size,
                header_offset,
            });
            at = end;
        }
        Ok(Self { entries })
    }

    pub fn find(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.name == name)
    }

    /// Whether any entry is encrypted.
    pub fn encrypted(&self) -> bool {
        self.entries.iter().any(|e| !e.is_dir() && e.encrypted())
    }

    /// The absolute offset of an entry's data (after its local header).
    pub fn data_start<R: Read + Seek>(&self, r: &mut R, e: &Entry) -> io::Result<u64> {
        r.seek(SeekFrom::Start(e.header_offset))?;
        let mut h = [0u8; 30];
        r.read_exact(&mut h)?;
        if u32_at(&h, 0) != LOC_SIG {
            return Err(bad("broken zip entry header"));
        }
        Ok(e.header_offset + 30 + u64::from(u16_at(&h, 26)) + u64::from(u16_at(&h, 28)))
    }

    /// The entry's uncompressed bytes. `file` is only read from.
    pub fn open<R: Read + Seek + Send + 'static>(
        &self,
        mut file: R,
        e: &Entry,
    ) -> io::Result<Box<dyn Read + Send>> {
        if e.encrypted() {
            return Err(bad("the entry is encrypted"));
        }
        let start = self.data_start(&mut file, e)?;
        file.seek(SeekFrom::Start(start))?;
        match e.method {
            0 => Ok(Box::new(file.take(e.size))),
            8 => Ok(Box::new(
                DeflateDecoder::new(file.take(e.compressed)).take(e.size),
            )),
            m => Err(bad(&format!("unsupported zip compression method {m}"))),
        }
    }

    /// Reads an entry whole, at most `limit` bytes of it (a bomb guard).
    pub fn read_entry<R: Read + Seek>(
        &self,
        r: &mut R,
        e: &Entry,
        limit: u64,
    ) -> io::Result<Vec<u8>> {
        if e.encrypted() {
            return Err(bad("the entry is encrypted"));
        }
        if e.size > limit {
            return Err(bad(&format!("{} is too large to read", e.name)));
        }
        let start = self.data_start(r, e)?;
        r.seek(SeekFrom::Start(start))?;
        let mut out = Vec::with_capacity(e.size.min(limit) as usize);
        match e.method {
            0 => {
                r.take(e.size).read_to_end(&mut out)?;
            }
            8 => {
                DeflateDecoder::new(r.take(e.compressed))
                    .take(limit + 1)
                    .read_to_end(&mut out)?;
                if out.len() as u64 > limit {
                    return Err(bad("the entry expands beyond its limit"));
                }
            }
            m => return Err(bad(&format!("unsupported zip compression method {m}"))),
        }
        Ok(out)
    }

    /// A seekable view of a stored entry (an APK inside a bundle), or `None`
    /// when it is compressed.
    pub fn stored_range<R: Read + Seek>(
        &self,
        r: &mut R,
        e: &Entry,
    ) -> io::Result<Option<(u64, u64)>> {
        if !e.stored() || e.encrypted() {
            return Ok(None);
        }
        Ok(Some((self.data_start(r, e)?, e.size)))
    }
}

/// `inner`, limited to `start..start + len` and seekable within it.
pub struct SubReader<R> {
    inner: R,
    start: u64,
    len: u64,
    pos: u64,
}

impl<R: Read + Seek> SubReader<R> {
    pub fn new(mut inner: R, start: u64, len: u64) -> io::Result<Self> {
        inner.seek(SeekFrom::Start(start))?;
        Ok(Self {
            inner,
            start,
            len,
            pos: 0,
        })
    }
}

impl<R: Read + Seek> Read for SubReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.len.saturating_sub(self.pos);
        let n = buf.len().min(left as usize);
        if n == 0 {
            return Ok(0);
        }
        let got = self.inner.read(&mut buf[..n])?;
        self.pos += got as u64;
        Ok(got)
    }
}

impl<R: Read + Seek> Seek for SubReader<R> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(n) => i128::from(n),
            SeekFrom::End(d) => i128::from(self.len) + i128::from(d),
            SeekFrom::Current(d) => i128::from(self.pos) + i128::from(d),
        };
        if target < 0 {
            return Err(bad("seek before the start"));
        }
        let target = (target as u64).min(self.len);
        self.inner.seek(SeekFrom::Start(self.start + target))?;
        self.pos = target;
        Ok(target)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn crc(data: &[u8]) -> u32 {
        let mut c = !0u32;
        for &b in data {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    (c >> 1) ^ 0xedb8_8320
                } else {
                    c >> 1
                };
            }
        }
        !c
    }

    /// Builds a zip: `(name, bytes, deflate)`. For the tests only.
    pub fn build(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
        build_flags(files, 0)
    }

    pub fn build_flags(files: &[(&str, &[u8], bool)], flags: u16) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for (name, data, deflate) in files {
            let body = if *deflate {
                let mut enc =
                    flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
                enc.write_all(data).unwrap();
                enc.finish().unwrap()
            } else {
                data.to_vec()
            };
            let method: u16 = if *deflate { 8 } else { 0 };
            let off = out.len() as u32;
            out.extend(LOC_SIG.to_le_bytes());
            out.extend([20, 0]);
            out.extend(flags.to_le_bytes());
            out.extend(method.to_le_bytes());
            out.extend([0u8; 4]);
            out.extend(crc(data).to_le_bytes());
            out.extend((body.len() as u32).to_le_bytes());
            out.extend((data.len() as u32).to_le_bytes());
            out.extend((name.len() as u16).to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend(name.as_bytes());
            out.extend(&body);
            cd.extend(CEN_SIG.to_le_bytes());
            cd.extend([20, 0, 20, 0]);
            cd.extend(flags.to_le_bytes());
            cd.extend(method.to_le_bytes());
            cd.extend([0u8; 4]);
            cd.extend(crc(data).to_le_bytes());
            cd.extend((body.len() as u32).to_le_bytes());
            cd.extend((data.len() as u32).to_le_bytes());
            cd.extend((name.len() as u16).to_le_bytes());
            cd.extend([0u8; 12]);
            cd.extend(off.to_le_bytes());
            cd.extend(name.as_bytes());
        }
        let cd_off = out.len() as u32;
        out.extend(&cd);
        out.extend(EOCD_SIG.to_le_bytes());
        out.extend([0u8; 4]);
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((cd.len() as u32).to_le_bytes());
        out.extend(cd_off.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out
    }

    #[test]
    fn reads_stored_and_deflated() {
        let big = vec![b'x'; 5000];
        let z = build(&[("a.txt", b"hello", false), ("dir/b.bin", &big, true)]);
        let mut cur = Cursor::new(z.clone());
        let idx = ZipIndex::read(&mut cur).unwrap();
        assert_eq!(idx.entries.len(), 2);
        let a = idx.find("a.txt").unwrap();
        let mut s = String::new();
        idx.open(Cursor::new(z.clone()), a)
            .unwrap()
            .read_to_string(&mut s)
            .unwrap();
        assert_eq!(s, "hello");
        let b = idx.find("dir/b.bin").unwrap();
        assert!(!b.stored());
        let mut v = Vec::new();
        idx.open(Cursor::new(z.clone()), b)
            .unwrap()
            .read_to_end(&mut v)
            .unwrap();
        assert_eq!(v, big);
        let (start, len) = idx.stored_range(&mut cur, a).unwrap().unwrap();
        assert_eq!(&z[start as usize..(start + len) as usize], b"hello");
        assert!(idx.stored_range(&mut cur, b).unwrap().is_none());
    }

    #[test]
    fn subreader_is_seekable() {
        let mut s = SubReader::new(Cursor::new(b"0123456789".to_vec()), 2, 5).unwrap();
        let mut v = Vec::new();
        s.read_to_end(&mut v).unwrap();
        assert_eq!(v, b"23456");
        s.seek(SeekFrom::End(-2)).unwrap();
        v.clear();
        s.read_to_end(&mut v).unwrap();
        assert_eq!(v, b"56");
        assert_eq!(s.seek(SeekFrom::Start(100)).unwrap(), 5);
    }

    #[test]
    fn detects_encryption_and_garbage() {
        let z = build_flags(&[("a", b"x", false)], 1);
        let idx = ZipIndex::read(&mut Cursor::new(z.clone())).unwrap();
        assert!(idx.encrypted());
        assert!(idx.open(Cursor::new(z), &idx.entries[0]).is_err());
        assert!(ZipIndex::read(&mut Cursor::new(vec![1u8; 100])).is_err());
    }
}
