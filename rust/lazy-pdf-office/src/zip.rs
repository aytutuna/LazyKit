//! Reads the entries of a zip file by name, from the central directory, stored or deflated, zip64 sizes and offsets
//! included. Limits are checked from the sizes the directory declares before anything is inflated, and an entry is
//! inflated no further than its declared size, so a bomb is refused whatever it claims. Part names are
//! case-insensitive, as in OPC packages. Bytes outside the entries are ignored.

use std::collections::HashMap;

use crate::error::{Error, Result};

/// What a zip package may hold. The ratio applies to entries from `RATIO_FLOOR` bytes up, since tiny parts pack oddly.
#[derive(Debug, Clone, Copy)]
pub struct ZipLimits {
    pub max_entries: usize,
    pub max_total: u64,
    pub max_entry: u64,
    pub max_ratio: u64,
}

pub const RATIO_FLOOR: u64 = 1 << 20;

impl Default for ZipLimits {
    fn default() -> ZipLimits {
        ZipLimits {
            max_entries: 20_000,
            max_total: 256 << 20,
            max_entry: 128 << 20,
            max_ratio: 200,
        }
    }
}

struct Entry {
    local: u64,
    packed: u64,
    size: u64,
    crc: u32,
    method: u16,
}

pub struct ZipReader<'a> {
    data: &'a [u8],
    entries: HashMap<String, Entry>,
    names: Vec<String>,
}

fn cut() -> Error {
    Error::damaged("The zip file is cut short or its directory is damaged.")
}

fn over(what: &str) -> Error {
    Error::unsupported(format!("The zip file is refused: {what}."))
}

fn u16_at(d: &[u8], at: u64) -> Result<u64> {
    let at = usize::try_from(at).map_err(|_| cut())?;
    d.get(at..at + 2)
        .map(|b| u64::from(u16::from_le_bytes([b[0], b[1]])))
        .ok_or_else(cut)
}

fn u32_at(d: &[u8], at: u64) -> Result<u64> {
    let at = usize::try_from(at).map_err(|_| cut())?;
    d.get(at..at + 4)
        .map(|b| u64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])))
        .ok_or_else(cut)
}

fn u64_at(d: &[u8], at: u64) -> Result<u64> {
    let low = u32_at(d, at)?;
    let high = u32_at(d, at + 4)?;
    if high >= 1 << 31 {
        return Err(cut());
    }
    Ok(low | high << 32)
}

fn key(name: &str) -> String {
    name.to_lowercase()
}

impl<'a> ZipReader<'a> {
    pub fn open(data: &'a [u8], limits: &ZipLimits) -> Result<ZipReader<'a>> {
        let mut zip = ZipReader {
            data,
            entries: HashMap::new(),
            names: Vec::new(),
        };
        zip.read_directory(limits)?;
        Ok(zip)
    }

    /// The names of the files in the package (not folders), in directory order, with / as separator.
    #[cfg(test)]
    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn contains(&self, name: &str) -> bool {
        self.entries.contains_key(&key(name))
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>> {
        let e = self
            .entries
            .get(&key(name))
            .ok_or_else(|| Error::damaged(format!("The package has no part {name}.")))?;
        let d = self.data;
        if u32_at(d, e.local)? != 0x0403_4B50 {
            return Err(Error::damaged(format!("The entry {name} has no header.")));
        }
        let start = e.local + 30 + u16_at(d, e.local + 26)? + u16_at(d, e.local + 28)?;
        if start > d.len() as u64 || e.packed > d.len() as u64 - start {
            return Err(Error::damaged(format!("The entry {name} is cut short.")));
        }
        let packed = &d[start as usize..(start + e.packed) as usize];
        let bytes = if e.method == 0 {
            if e.packed != e.size {
                return Err(Error::damaged(format!("The entry {name} has two sizes.")));
            }
            packed.to_vec()
        } else if e.packed == 0 {
            Vec::new()
        } else {
            lazy_pdf_filters::flate::inflate_raw(packed, e.size)
                .map_err(|e| Error::damaged(e.to_string()))?
        };
        if bytes.len() as u64 != e.size || lazy_office_zip::crc32(&bytes) != e.crc {
            return Err(Error::damaged(format!(
                "The entry {name} does not match its checksum."
            )));
        }
        Ok(bytes)
    }

    fn read_directory(&mut self, limits: &ZipLimits) -> Result<()> {
        let d = self.data;
        let mut end = None;
        let mut i = d.len() as i64 - 22;
        let floor = d.len() as i64 - 22 - 0xFFFF;
        while i >= 0 && i >= floor {
            let at = i as usize;
            if d[at] == 0x50 && d[at + 1] == 0x4B && d[at + 2] == 5 && d[at + 3] == 6 {
                end = Some(at as u64);
                break;
            }
            i -= 1;
        }
        let end = end.ok_or_else(|| Error::damaged("There is no zip directory."))?;
        if u16_at(d, end + 4)? != 0 || u16_at(d, end + 6)? != 0 {
            return Err(Error::unsupported(
                "A zip file in several parts is not supported.",
            ));
        }
        let (mut count, mut size, mut offset) = (
            u16_at(d, end + 10)?,
            u32_at(d, end + 12)?,
            u32_at(d, end + 16)?,
        );
        if (count == 0xFFFF || size == 0xFFFF_FFFF || offset == 0xFFFF_FFFF)
            && end >= 20
            && u32_at(d, end - 20)? == 0x0706_4B50
        {
            let record = u64_at(d, end - 12)?;
            if u32_at(d, record)? != 0x0606_4B50 {
                return Err(cut());
            }
            count = u64_at(d, record + 32)?;
            size = u64_at(d, record + 40)?;
            offset = u64_at(d, record + 48)?;
        }
        if count > limits.max_entries as u64 {
            return Err(over("too many entries"));
        }
        let len = d.len() as u64;
        if offset > len || size > len - offset {
            return Err(cut());
        }

        let mut at = offset;
        let mut total = 0u64;
        for _ in 0..count {
            if u32_at(d, at)? != 0x0201_4B50 {
                return Err(cut());
            }
            let flags = u16_at(d, at + 8)?;
            let method = u16_at(d, at + 10)?;
            let crc = u32_at(d, at + 16)?;
            let mut packed = u32_at(d, at + 20)?;
            let mut plain = u32_at(d, at + 24)?;
            let mut local = u32_at(d, at + 42)?;
            let name_length = u16_at(d, at + 28)?;
            let extra_length = u16_at(d, at + 30)?;
            let comment_length = u16_at(d, at + 32)?;
            let name_at = at + 46;
            let extra_at = name_at + name_length;
            at = extra_at + extra_length + comment_length;
            if at > offset + size {
                return Err(cut());
            }
            if plain == 0xFFFF_FFFF || packed == 0xFFFF_FFFF || local == 0xFFFF_FFFF {
                (plain, packed, local) = zip64(d, extra_at, extra_length, plain, packed, local)?;
            }
            if flags & 0x41 != 0 {
                return Err(Error::unsupported(
                    "An encrypted zip file is not supported.",
                ));
            }
            let raw = d
                .get(name_at as usize..(name_at + name_length) as usize)
                .ok_or_else(cut)?;
            let name = String::from_utf8_lossy(raw).replace('\\', "/");
            if name.starts_with('/') || name.split('/').any(|s| s == "..") {
                return Err(Error::damaged(format!(
                    "The entry name {name} leaves the package."
                )));
            }
            if name.ends_with('/') {
                continue;
            }
            if method != 0 && method != 8 {
                return Err(Error::unsupported(format!(
                    "The entry {name} uses a compression method this reader lacks."
                )));
            }
            if plain > limits.max_entry {
                return Err(over("an entry is too large"));
            }
            if plain >= RATIO_FLOOR && plain > packed.saturating_mul(limits.max_ratio) {
                return Err(over("an entry is packed too tightly"));
            }
            total += plain;
            if total > limits.max_total {
                return Err(over("the entries are too large together"));
            }
            let entry = Entry {
                local,
                packed,
                size: plain,
                crc: crc as u32,
                method: method as u16,
            };
            if self.entries.insert(key(&name), entry).is_some() {
                return Err(Error::damaged(format!(
                    "The entry {name} is in the package twice."
                )));
            }
            self.names.push(name);
        }
        Ok(())
    }
}

fn zip64(
    d: &[u8],
    mut at: u64,
    length: u64,
    mut plain: u64,
    mut packed: u64,
    mut local: u64,
) -> Result<(u64, u64, u64)> {
    let stop = at + length;
    while at + 4 <= stop {
        let id = u16_at(d, at)?;
        let field = u16_at(d, at + 2)?;
        at += 4;
        if id == 1 {
            if plain == 0xFFFF_FFFF {
                plain = u64_at(d, at)?;
                at += 8;
            }
            if packed == 0xFFFF_FFFF {
                packed = u64_at(d, at)?;
                at += 8;
            }
            if local == 0xFFFF_FFFF {
                local = u64_at(d, at)?;
            }
            return Ok((plain, packed, local));
        }
        at += field;
    }
    Err(cut())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lazy_office_zip::Entry;

    fn package(entries: &[Entry]) -> Vec<u8> {
        lazy_office_zip::make(entries).unwrap()
    }

    #[test]
    fn reads_stored_entries_by_any_case() {
        let data = package(&[
            Entry::new("a/B.xml", b"<x/>".to_vec()),
            Entry::new("c.txt", b"hi".to_vec()),
        ]);
        let zip = ZipReader::open(&data, &ZipLimits::default()).unwrap();
        assert_eq!(zip.read("A/b.XML").unwrap(), b"<x/>");
        assert_eq!(zip.names(), ["a/B.xml", "c.txt"]);
        assert!(!zip.contains("d"));
    }

    #[test]
    fn refuses_limits_and_damage() {
        let data = package(&[Entry::new("a", vec![1; 10]), Entry::new("b", vec![2; 10])]);
        let few = ZipLimits {
            max_entries: 1,
            ..ZipLimits::default()
        };
        assert!(ZipReader::open(&data, &few).is_err());
        let small = ZipLimits {
            max_entry: 5,
            ..ZipLimits::default()
        };
        assert!(ZipReader::open(&data, &small).is_err());
        assert!(ZipReader::open(&data[..data.len() - 5], &ZipLimits::default()).is_err());
        let mut broken = data.clone();
        broken[40] ^= 0xFF;
        let zip = ZipReader::open(&broken, &ZipLimits::default()).unwrap();
        assert!(zip.read("a").is_err());
        let twice = package(&[Entry::new("a", vec![1]), Entry::new("A", vec![1])]);
        assert!(ZipReader::open(&twice, &ZipLimits::default()).is_err());
        let leaving = package(&[Entry::new("../a", vec![1])]);
        assert!(ZipReader::open(&leaving, &ZipLimits::default()).is_err());
    }
}
