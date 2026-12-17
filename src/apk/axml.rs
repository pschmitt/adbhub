//! Android binary XML (`AndroidManifest.xml` and the XML resources of an
//! APK) and the string pool both it and `resources.arsc` use.
//!
//! The format: a chunk is `type u16, header size u16, size u32`; the file is
//! one XML chunk holding a string pool, an optional resource map (the
//! resource id of every attribute name) and start/end element chunks with
//! 20-byte attributes. Everything is read with bounds checks: an APK is
//! untrusted input.

use anyhow::{Result, bail, ensure};

pub const ANDROID_NS: &str = "http://schemas.android.com/apk/res/android";

const RES_STRING_POOL: u16 = 0x0001;
const RES_XML: u16 = 0x0003;
const RES_XML_START_ELEMENT: u16 = 0x0102;
const RES_XML_END_ELEMENT: u16 = 0x0103;
const RES_XML_RESOURCE_MAP: u16 = 0x0180;
const UTF8_FLAG: u32 = 1 << 8;

/// The nesting of elements is bounded: a hostile file could go deeper than the stack.
const MAX_DEPTH: usize = 256;

pub fn u8_at(d: &[u8], at: usize) -> Result<u8> {
    d.get(at)
        .copied()
        .ok_or_else(|| anyhow::anyhow!("truncated"))
}

pub fn u16_at(d: &[u8], at: usize) -> Result<u16> {
    let b = d
        .get(at..at + 2)
        .ok_or_else(|| anyhow::anyhow!("truncated"))?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

pub fn u32_at(d: &[u8], at: usize) -> Result<u32> {
    let b = d
        .get(at..at + 4)
        .ok_or_else(|| anyhow::anyhow!("truncated"))?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// A chunk header: `(type, header size, total size)`.
pub fn chunk(d: &[u8], at: usize) -> Result<(u16, usize, usize)> {
    let ty = u16_at(d, at)?;
    let head = u16_at(d, at + 2)? as usize;
    let size = u32_at(d, at + 4)? as usize;
    ensure!(head >= 8 && size >= head, "bad chunk header");
    ensure!(
        at.checked_add(size).is_some_and(|e| e <= d.len()),
        "chunk exceeds the file"
    );
    Ok((ty, head, size))
}

#[derive(Debug, Clone, Default)]
pub struct StringPool {
    strings: Vec<String>,
}

impl StringPool {
    /// Parses the pool chunk at `at`; the strings are decoded up front.
    pub fn parse(d: &[u8], at: usize) -> Result<Self> {
        let (ty, head, size) = chunk(d, at)?;
        ensure!(ty == RES_STRING_POOL, "not a string pool");
        let count = u32_at(d, at + 8)? as usize;
        let flags = u32_at(d, at + 16)?;
        let strings_start = u32_at(d, at + 20)? as usize;
        // Each offset takes four bytes, so the count is bounded by the chunk.
        ensure!(count <= size / 4, "implausible string count");
        let utf8 = flags & UTF8_FLAG != 0;
        let end = at + size;
        let mut strings = Vec::with_capacity(count);
        for i in 0..count {
            let off = u32_at(d, at + head + i * 4)? as usize;
            let pos = at + strings_start + off;
            ensure!(pos < end, "string outside the pool");
            strings.push(if utf8 {
                utf8_at(d, pos, end)?
            } else {
                utf16_at(d, pos, end)?
            });
        }
        Ok(Self { strings })
    }

    pub fn get(&self, i: u32) -> Option<&str> {
        self.strings.get(i as usize).map(String::as_str)
    }

    pub fn is_empty(&self) -> bool {
        self.strings.is_empty()
    }
}

fn utf8_at(d: &[u8], mut pos: usize, end: usize) -> Result<String> {
    // Character count, then byte count; either is one byte, or two when the high bit is set.
    let len = |p: &mut usize| -> Result<usize> {
        let a = u8_at(d, *p)? as usize;
        *p += 1;
        if a & 0x80 != 0 {
            let b = u8_at(d, *p)? as usize;
            *p += 1;
            Ok(((a & 0x7f) << 8) | b)
        } else {
            Ok(a)
        }
    };
    let _chars = len(&mut pos)?;
    let bytes = len(&mut pos)?;
    ensure!(pos + bytes <= end, "string outside the pool");
    Ok(String::from_utf8_lossy(&d[pos..pos + bytes]).into_owned())
}

fn utf16_at(d: &[u8], mut pos: usize, end: usize) -> Result<String> {
    let mut n = u16_at(d, pos)? as usize;
    pos += 2;
    if n & 0x8000 != 0 {
        n = ((n & 0x7fff) << 16) | u16_at(d, pos)? as usize;
        pos += 2;
    }
    ensure!(pos + n * 2 <= end, "string outside the pool");
    let units: Vec<u16> = (0..n)
        .map(|i| u16_at(d, pos + i * 2))
        .collect::<Result<_>>()?;
    Ok(String::from_utf16_lossy(&units))
}

/// A typed attribute value (`Res_value`).
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Str(String),
    /// `@resource`: a resource id.
    Ref(u32),
    Int(i64),
    Bool(bool),
    /// `#AARRGGBB`.
    Color(u32),
    Other(u8, u32),
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            Self::Bool(b) => Some(i64::from(*b)),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            Self::Int(n) => Some(*n != 0),
            _ => None,
        }
    }

    /// Decodes a `Res_value` (type, data); `pool` resolves strings.
    pub fn typed(ty: u8, data: u32, pool: &StringPool) -> Self {
        match ty {
            0x01 => Self::Ref(data),
            0x03 => Self::Str(pool.get(data).unwrap_or_default().to_owned()),
            0x10 | 0x11 => Self::Int(i64::from(data as i32)),
            0x12 => Self::Bool(data != 0),
            0x1c..=0x1f => Self::Color(data),
            _ => Self::Other(ty, data),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Attr {
    pub ns: Option<String>,
    pub name: String,
    pub value: Value,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Element {
    pub name: String,
    pub attrs: Vec<Attr>,
    pub children: Vec<Element>,
}

impl Element {
    /// The attribute `name`, preferring the `android:` namespace.
    pub fn attr(&self, name: &str) -> Option<&Value> {
        let mut found = None;
        for a in self.attrs.iter().filter(|a| a.name == name) {
            if a.ns.as_deref() == Some(ANDROID_NS) {
                return Some(&a.value);
            }
            found.get_or_insert(&a.value);
        }
        found
    }

    pub fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.name == name)
    }

    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> {
        self.children.iter().filter(move |c| c.name == name)
    }
}

/// Parses a binary XML document into its root element.
pub fn parse(d: &[u8]) -> Result<Element> {
    let (ty, head, size) = chunk(d, 0)?;
    ensure!(ty == RES_XML, "not an Android binary XML file");
    let end = size.min(d.len());
    let mut at = head;
    let mut pool = StringPool::default();
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;
    while at + 8 <= end {
        let (ty, head, size) = chunk(d, at)?;
        match ty {
            RES_STRING_POOL => pool = StringPool::parse(d, at)?,
            RES_XML_RESOURCE_MAP => {}
            RES_XML_START_ELEMENT => {
                ensure!(stack.len() < MAX_DEPTH, "elements nested too deeply");
                let body = at + head;
                let ns_idx = u32_at(d, body)?;
                let _ = ns_idx;
                let name = pool
                    .get(u32_at(d, body + 4)?)
                    .unwrap_or_default()
                    .to_owned();
                let attr_start = u16_at(d, body + 8)? as usize;
                let attr_size = (u16_at(d, body + 10)? as usize).max(20);
                let attr_count = u16_at(d, body + 12)? as usize;
                ensure!(attr_count <= size / 20 + 1, "implausible attribute count");
                let mut attrs = Vec::with_capacity(attr_count);
                for i in 0..attr_count {
                    let a = body + attr_start + i * attr_size;
                    let ns = pool.get(u32_at(d, a)?).map(str::to_owned);
                    let aname = pool.get(u32_at(d, a + 4)?).unwrap_or_default().to_owned();
                    let raw = u32_at(d, a + 8)?;
                    let vty = u8_at(d, a + 15)?;
                    let data = u32_at(d, a + 16)?;
                    let value = if vty == 0x03 || (vty == 0 && raw != u32::MAX) {
                        Value::Str(pool.get(raw).unwrap_or_default().to_owned())
                    } else {
                        Value::typed(vty, data, &pool)
                    };
                    attrs.push(Attr {
                        ns,
                        name: aname,
                        value,
                    });
                }
                stack.push(Element {
                    name,
                    attrs,
                    children: Vec::new(),
                });
            }
            RES_XML_END_ELEMENT => {
                let Some(done) = stack.pop() else {
                    bail!("unbalanced end element");
                };
                match stack.last_mut() {
                    Some(parent) => parent.children.push(done),
                    None => root = Some(done),
                }
            }
            _ => {}
        }
        at += size;
    }
    root.ok_or_else(|| anyhow::anyhow!("the XML has no root element"))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn pool(strings: &[&str]) -> Vec<u8> {
        // UTF-8 pool.
        let mut body = Vec::new();
        let mut offsets = Vec::new();
        for s in strings {
            offsets.push(body.len() as u32);
            body.push(s.chars().count() as u8);
            body.push(s.len() as u8);
            body.extend(s.as_bytes());
            body.push(0);
        }
        while body.len() % 4 != 0 {
            body.push(0);
        }
        let head = 28u16;
        let strings_start = head as u32 + 4 * strings.len() as u32;
        let size = strings_start + body.len() as u32;
        let mut out = Vec::new();
        out.extend(RES_STRING_POOL.to_le_bytes());
        out.extend(head.to_le_bytes());
        out.extend(size.to_le_bytes());
        out.extend((strings.len() as u32).to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.extend(UTF8_FLAG.to_le_bytes());
        out.extend(strings_start.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        for o in offsets {
            out.extend(o.to_le_bytes());
        }
        out.extend(body);
        out
    }

    /// `(name idx, ns idx, value)`; `value` is `(type, data, raw)`.
    pub type TestAttr = (u32, u32, (u8, u32, u32));

    pub struct Node {
        pub name: u32,
        pub attrs: Vec<TestAttr>,
        pub children: Vec<Node>,
    }

    fn emit(n: &Node, out: &mut Vec<u8>) {
        let size = 16 + 20 + 20 * n.attrs.len() as u32;
        out.extend(RES_XML_START_ELEMENT.to_le_bytes());
        out.extend(16u16.to_le_bytes());
        out.extend(size.to_le_bytes());
        out.extend([0u8; 8]);
        out.extend(u32::MAX.to_le_bytes());
        out.extend(n.name.to_le_bytes());
        out.extend(20u16.to_le_bytes());
        out.extend(20u16.to_le_bytes());
        out.extend((n.attrs.len() as u16).to_le_bytes());
        out.extend([0u8; 6]);
        for (name, ns, (ty, data, raw)) in &n.attrs {
            out.extend(ns.to_le_bytes());
            out.extend(name.to_le_bytes());
            out.extend(raw.to_le_bytes());
            out.extend(8u16.to_le_bytes());
            out.push(0);
            out.push(*ty);
            out.extend(data.to_le_bytes());
        }
        for c in &n.children {
            emit(c, out);
        }
        out.extend(RES_XML_END_ELEMENT.to_le_bytes());
        out.extend(16u16.to_le_bytes());
        out.extend(24u32.to_le_bytes());
        out.extend([0u8; 8]);
        out.extend(u32::MAX.to_le_bytes());
        out.extend(n.name.to_le_bytes());
    }

    /// A binary XML document with `strings` and the element tree `root`.
    pub fn document(strings: &[&str], root: &Node) -> Vec<u8> {
        let mut body = pool(strings);
        emit(root, &mut body);
        let mut out = Vec::new();
        out.extend(RES_XML.to_le_bytes());
        out.extend(8u16.to_le_bytes());
        out.extend((8 + body.len() as u32).to_le_bytes());
        out.extend(body);
        out
    }

    #[test]
    fn parses_elements_and_values() {
        // 0 android ns, 1 manifest, 2 package, 3 com.x, 4 versionCode, 5 uses-sdk, 6 minSdkVersion
        let strings = [
            ANDROID_NS,
            "manifest",
            "package",
            "com.x",
            "versionCode",
            "uses-sdk",
            "minSdkVersion",
        ];
        let root = Node {
            name: 1,
            attrs: vec![(2, u32::MAX, (0x03, 3, 3)), (4, 0, (0x10, 42, u32::MAX))],
            children: vec![Node {
                name: 5,
                attrs: vec![(6, 0, (0x10, 21, u32::MAX))],
                children: vec![],
            }],
        };
        let el = parse(&document(&strings, &root)).unwrap();
        assert_eq!(el.name, "manifest");
        assert_eq!(el.attr("package").unwrap().as_str(), Some("com.x"));
        assert_eq!(el.attr("versionCode").unwrap().as_int(), Some(42));
        assert_eq!(
            el.child("uses-sdk")
                .unwrap()
                .attr("minSdkVersion")
                .unwrap()
                .as_int(),
            Some(21)
        );
    }

    #[test]
    fn rejects_garbage_without_panicking() {
        assert!(parse(&[]).is_err());
        assert!(parse(&[3, 0, 8, 0, 255, 255, 255, 255]).is_err());
        let mut d = document(
            &["a"],
            &Node {
                name: 0,
                attrs: vec![],
                children: vec![],
            },
        );
        d.truncate(d.len() - 6);
        assert!(parse(&d).is_err());
    }
}
