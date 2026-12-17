//! `resources.arsc`: the table that maps resource ids (`@string/app_name`,
//! `@mipmap/ic_launcher`) to values for every device configuration.
//!
//! A table holds a global string pool and packages; a package holds type
//! chunks (one per type and configuration) whose entries are looked up by
//! resource id `0xPPTTEEEE` (package, type, entry). Entries are read on
//! demand, so a big table costs nothing until asked.

use anyhow::{Result, ensure};

use super::axml::{StringPool, Value, chunk, u8_at, u16_at, u32_at};

const RES_TABLE: u16 = 0x0002;
const RES_PACKAGE: u16 = 0x0200;
const RES_TYPE: u16 = 0x0201;
const NO_ENTRY: u32 = 0xffff_ffff;

pub const DENSITY_NONE: u16 = 0xffff;
pub const DENSITY_ANY: u16 = 0xfffe;

/// The qualifiers of one set of resources that the hub cares about.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    pub density: u16,
    pub language: String,
    pub country: String,
    pub sdk: u16,
    /// Some other qualifier (night mode, screen size, orientation, ...).
    pub other: bool,
}

impl Config {
    fn parse(d: &[u8], at: usize) -> Result<Self> {
        let size = u32_at(d, at)? as usize;
        ensure!(size >= 28, "short configuration");
        let two = |off: usize| -> Result<String> {
            let (a, b) = (u8_at(d, at + off)?, u8_at(d, at + off + 1)?);
            Ok(if a == 0 {
                String::new()
            } else {
                String::from_utf8_lossy(&[a, b][..if b == 0 { 1 } else { 2 }]).to_ascii_lowercase()
            })
        };
        let mut c = Config {
            density: u16_at(d, at + 14)?,
            language: two(8)?,
            country: two(10)?.to_ascii_uppercase(),
            sdk: u16_at(d, at + 24)?,
            other: false,
        };
        c.other = u16_at(d, at + 4)? != 0 // mcc
            || u16_at(d, at + 6)? != 0 // mnc
            || u8_at(d, at + 12)? != 0 // orientation
            || u8_at(d, at + 13)? != 0 // touchscreen
            || u8_at(d, at + 16)? != 0 // keyboard
            || u8_at(d, at + 17)? != 0 // navigation
            || u16_at(d, at + 20)? != 0 // screen width
            || u16_at(d, at + 22)? != 0; // screen height
        if size >= 32 {
            c.other = c.other
                || u8_at(d, at + 28)? != 0 // screen layout
                || u8_at(d, at + 29)? != 0 // ui mode
                || u16_at(d, at + 30)? != 0; // smallest width
        }
        Ok(c)
    }

    /// The effective density for ranking: unqualified and nodpi count as mdpi.
    pub fn dpi(&self) -> u32 {
        match self.density {
            0 | DENSITY_NONE => 160,
            d => u32::from(d),
        }
    }
}

#[derive(Debug)]
struct TypeBlock {
    type_id: u8,
    config: Config,
    at: usize,
    entry_count: usize,
    entries_start: usize,
    flags: u8,
    header: usize,
}

#[derive(Debug)]
struct Package {
    id: u8,
    types: Vec<TypeBlock>,
}

#[derive(Debug)]
pub struct Arsc {
    data: Vec<u8>,
    pool: StringPool,
    packages: Vec<Package>,
}

impl Arsc {
    pub fn parse(data: Vec<u8>) -> Result<Self> {
        let (ty, head, size) = chunk(&data, 0)?;
        ensure!(ty == RES_TABLE, "not a resource table");
        let end = size.min(data.len());
        let mut at = head;
        let mut pool = StringPool::default();
        let mut packages = Vec::new();
        while at + 8 <= end {
            let (ty, _, size) = chunk(&data, at)?;
            match ty {
                0x0001 if pool.is_empty() => pool = StringPool::parse(&data, at)?,
                RES_PACKAGE => packages.push(parse_package(&data, at, size)?),
                _ => {}
            }
            at += size;
        }
        Ok(Self {
            data,
            pool,
            packages,
        })
    }

    /// Every value of resource `id`, one per configuration that defines it.
    /// Complex (bag) entries are skipped.
    pub fn candidates(&self, id: u32) -> Vec<(Config, Value)> {
        let (pkg, ty, entry) = ((id >> 24) as u8, (id >> 16) as u8, (id & 0xffff) as usize);
        let mut out = Vec::new();
        for p in self.packages.iter().filter(|p| p.id == pkg) {
            for t in p.types.iter().filter(|t| t.type_id == ty) {
                if let Some(v) = self.entry(t, entry) {
                    out.push((t.config.clone(), v));
                }
            }
        }
        out
    }

    fn entry(&self, t: &TypeBlock, entry: usize) -> Option<Value> {
        let d = &self.data;
        let off = if t.flags & 0x01 != 0 {
            // Sparse: (index u16, offset/4 u16) pairs.
            (0..t.entry_count).find_map(|i| {
                let at = t.at + t.header + i * 4;
                let idx = u16_at(d, at).ok()?;
                let off = u16_at(d, at + 2).ok()?;
                (usize::from(idx) == entry).then_some(u32::from(off) * 4)
            })?
        } else {
            if entry >= t.entry_count {
                return None;
            }
            if t.flags & 0x02 != 0 {
                let v = u16_at(d, t.at + t.header + entry * 2).ok()?;
                if v == 0xffff {
                    return None;
                }
                u32::from(v) * 4
            } else {
                let v = u32_at(d, t.at + t.header + entry * 4).ok()?;
                if v == NO_ENTRY {
                    return None;
                }
                v
            }
        };
        let at = t.at + t.entries_start + off as usize;
        let flags = u16_at(d, at + 2).ok()?;
        if flags & 0x0001 != 0 || flags & 0x0008 != 0 {
            return None;
        }
        let ty = u8_at(d, at + 8 + 3).ok()?;
        let data = u32_at(d, at + 8 + 4).ok()?;
        Some(Value::typed(ty, data, &self.pool))
    }
}

fn parse_package(d: &[u8], at: usize, size: usize) -> Result<Package> {
    let head = u16_at(d, at + 2)? as usize;
    let id = u32_at(d, at + 8)? as u8;
    let end = at + size;
    let mut pos = at + head;
    let mut types = Vec::new();
    while pos + 8 <= end {
        let (ty, thead, tsize) = chunk(d, pos)?;
        if ty == RES_TYPE {
            let type_id = u8_at(d, pos + 8)?;
            let flags = u8_at(d, pos + 9)?;
            let entry_count = u32_at(d, pos + 12)? as usize;
            let entries_start = u32_at(d, pos + 16)? as usize;
            ensure!(entry_count <= tsize, "implausible entry count");
            // Skip chunks whose config does not parse rather than fail the table.
            if let Ok(config) = Config::parse(d, pos + 20) {
                types.push(TypeBlock {
                    type_id,
                    config,
                    at: pos,
                    entry_count,
                    entries_start,
                    flags,
                    header: thead,
                });
            }
        }
        pos += tsize;
    }
    Ok(Package { id, types })
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn pool_utf8(strings: &[&str]) -> Vec<u8> {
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
        let start = 28 + 4 * strings.len() as u32;
        let mut out = Vec::new();
        out.extend(1u16.to_le_bytes());
        out.extend(28u16.to_le_bytes());
        out.extend((start + body.len() as u32).to_le_bytes());
        out.extend((strings.len() as u32).to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.extend((1u32 << 8).to_le_bytes());
        out.extend(start.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        for o in offsets {
            out.extend(o.to_le_bytes());
        }
        out.extend(body);
        out
    }

    /// One resource: `(type id, entry id, density, language, value type, data)`.
    pub type Res = (u8, u16, u16, &'static str, u8, u32);

    /// A table with package 0x7f. Entries of one type id and configuration
    /// are grouped into a type chunk each.
    pub fn table(strings: &[&str], resources: &[Res]) -> Vec<u8> {
        let mut pkg = Vec::new();
        type Group<'a> = ((u8, u16, &'a str), Vec<&'a Res>);
        let mut groups: Vec<Group> = Vec::new();
        for r in resources {
            let key = (r.0, r.2, r.3);
            match groups.iter_mut().find(|g| g.0 == key) {
                Some(g) => g.1.push(r),
                None => groups.push((key, vec![r])),
            }
        }
        for ((ty, density, lang), rs) in groups {
            let count = rs.iter().map(|r| r.1).max().unwrap() as usize + 1;
            let mut entries = Vec::new();
            let mut offsets = vec![NO_ENTRY; count];
            for r in rs {
                offsets[r.1 as usize] = entries.len() as u32;
                entries.extend(8u16.to_le_bytes());
                entries.extend(0u16.to_le_bytes());
                entries.extend(0u32.to_le_bytes());
                entries.extend(8u16.to_le_bytes());
                entries.push(0);
                entries.push(r.4);
                entries.extend(r.5.to_le_bytes());
            }
            let head = 20 + 32;
            let entries_start = head + 4 * count;
            let mut t = Vec::new();
            t.extend(RES_TYPE.to_le_bytes());
            t.extend((head as u16).to_le_bytes());
            t.extend(((entries_start + entries.len()) as u32).to_le_bytes());
            t.push(ty);
            t.push(0);
            t.extend(0u16.to_le_bytes());
            t.extend((count as u32).to_le_bytes());
            t.extend((entries_start as u32).to_le_bytes());
            let mut cfg = vec![0u8; 32];
            cfg[0..4].copy_from_slice(&32u32.to_le_bytes());
            let l = lang.as_bytes();
            if !l.is_empty() {
                cfg[8] = l[0];
                cfg[9] = l[1];
            }
            cfg[14..16].copy_from_slice(&density.to_le_bytes());
            t.extend(cfg);
            for o in offsets {
                t.extend(o.to_le_bytes());
            }
            t.extend(entries);
            pkg.extend(t);
        }
        let phead = 288usize;
        let mut p = Vec::new();
        p.extend(RES_PACKAGE.to_le_bytes());
        p.extend((phead as u16).to_le_bytes());
        p.extend(((phead + pkg.len()) as u32).to_le_bytes());
        p.extend(0x7fu32.to_le_bytes());
        p.extend(vec![0u8; phead - 12]);
        p.extend(pkg);
        let gp = pool_utf8(strings);
        let mut out = Vec::new();
        out.extend(RES_TABLE.to_le_bytes());
        out.extend(12u16.to_le_bytes());
        out.extend(((12 + gp.len() + p.len()) as u32).to_le_bytes());
        out.extend(1u32.to_le_bytes());
        out.extend(gp);
        out.extend(p);
        out
    }

    #[test]
    fn looks_up_values_per_configuration() {
        let strings = ["My App", "Meine App", "res/mipmap-hdpi/ic.png"];
        let t = table(
            &strings,
            &[
                (1, 0, 0, "", 0x03, 0),
                (1, 0, 0, "de", 0x03, 1),
                (2, 0, 240, "", 0x03, 2),
                (2, 1, 0, "", 0x10, 7),
            ],
        );
        let a = Arsc::parse(t).unwrap();
        let c = a.candidates(0x7f01_0000);
        assert_eq!(c.len(), 2);
        assert!(
            c.iter()
                .any(|(cfg, v)| cfg.language.is_empty() && v.as_str() == Some("My App"))
        );
        assert!(
            c.iter()
                .any(|(cfg, v)| cfg.language == "de" && v.as_str() == Some("Meine App"))
        );
        let i = a.candidates(0x7f02_0000);
        assert_eq!(i[0].0.density, 240);
        assert_eq!(i[0].1.as_str(), Some("res/mipmap-hdpi/ic.png"));
        assert_eq!(a.candidates(0x7f02_0001)[0].1.as_int(), Some(7));
        assert!(a.candidates(0x7f02_0009).is_empty());
        assert!(a.candidates(0x7e01_0000).is_empty());
    }

    #[test]
    fn rejects_garbage() {
        assert!(Arsc::parse(vec![]).is_err());
        assert!(Arsc::parse(vec![2, 0, 12, 0, 8, 0, 0, 0, 1, 0, 0, 0]).is_err());
    }
}
