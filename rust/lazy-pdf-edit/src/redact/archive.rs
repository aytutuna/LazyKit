//! Reads a zip or gzip file the way the check of an attached file needs: strictly, so that a file counts as read only
//! when every byte of it is accounted for. Other tools find a directory, a member or a prefix that this reading does not,
//! so what it cannot account for is `None`, and the caller counts the file as not checked.

use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};

/// Whether the data holds the signature of a local header or of an end record, wherever it is.
pub fn has_zip_signature(d: &[u8]) -> bool {
    d.windows(4)
        .any(|w| w == b"PK\x03\x04" || w == b"PK\x05\x06")
}

fn u16_at(d: &[u8], at: i64) -> i64 {
    if at >= 0 && at as usize + 2 <= d.len() {
        i64::from(d[at as usize]) | i64::from(d[at as usize + 1]) << 8
    } else {
        -1
    }
}

fn u32_at(d: &[u8], at: i64) -> i64 {
    if at >= 0 && at as usize + 4 <= d.len() {
        let a = at as usize;
        i64::from(d[a])
            | i64::from(d[a + 1]) << 8
            | i64::from(d[a + 2]) << 16
            | i64::from(d[a + 3]) << 24
    } else {
        -1
    }
}

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xEDB8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A raw deflate stream inflated: the bytes it makes, and how many of the input it used. None when it does not end, is
/// damaged or makes more than `budget`.
fn inflate(data: &[u8], budget: usize) -> Option<(Vec<u8>, usize)> {
    let mut state = DecompressorOxide::new();
    let mut out = vec![0u8; 1 << 16];
    let (mut taken, mut made) = (0usize, 0usize);
    loop {
        let (status, used, wrote) = decompress(
            &mut state,
            &data[taken..],
            &mut out,
            made,
            inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
        );
        taken += used;
        made += wrote;
        match status {
            TINFLStatus::Done => {
                out.truncate(made);
                return Some((out, taken));
            }
            TINFLStatus::HasMoreOutput => {
                if made > budget {
                    return None;
                }
                out.resize((out.len() * 2).min(budget + (1 << 16)), 0);
            }
            _ => return None,
        }
    }
}

struct Item {
    local: i64,
    flags: i64,
    method: i64,
    crc: i64,
    packed: i64,
    size: i64,
    name: Vec<u8>,
}

/// The entries of a zip file, inflated, when the file is one and nothing in it is left unexplained: the end record
/// closes the file, the directory sits just before it and holds the entries it counts, the local entries follow one
/// another from the first byte to the directory, each with the header and the sizes its directory entry has, and each
/// inflates to exactly its size and its CRC-32 and uses exactly its packed bytes.
pub fn unzip(d: &[u8], budget: usize) -> Option<Vec<Vec<u8>>> {
    let len = d.len() as i64;
    let mut end = -1i64;
    let mut i = len - 22;
    while i >= 0 && i >= len - 22 - 0xFFFF {
        let a = i as usize;
        if d[a] == 0x50
            && d[a + 1] == 0x4B
            && d[a + 2] == 5
            && d[a + 3] == 6
            && i + 22 + u16_at(d, i + 20) == len
        {
            end = i;
            break;
        }
        i -= 1;
    }
    if end < 0 {
        return None;
    }
    let (count, size, offset) = (
        u16_at(d, end + 10),
        u32_at(d, end + 12),
        u32_at(d, end + 16),
    );
    // One disk, the classic record (zip64 is not read here), and the directory closing right before the end record.
    if u16_at(d, end + 4) != 0
        || u16_at(d, end + 6) != 0
        || u16_at(d, end + 8) != count
        || count == 0xFFFF
        || size == 0xFFFF_FFFF
        || offset == 0xFFFF_FFFF
    {
        return None;
    }
    if end >= 20 && u32_at(d, end - 20) == 0x0706_4B50 {
        return None;
    }
    if offset + size != end {
        return None;
    }
    let mut items: Vec<Item> = Vec::new();
    let mut at = offset;
    for _ in 0..count {
        let (name, extra, comment) = (u16_at(d, at + 28), u16_at(d, at + 30), u16_at(d, at + 32));
        if u32_at(d, at) != 0x0201_4B50
            || name < 0
            || extra < 0
            || comment < 0
            || u16_at(d, at + 34) != 0
        {
            return None;
        }
        let next = at + 46 + name + extra + comment;
        if next > end {
            return None;
        }
        let (flags, method, packed, plain) = (
            u16_at(d, at + 8),
            u16_at(d, at + 10),
            u32_at(d, at + 20),
            u32_at(d, at + 24),
        );
        // Encrypted, or sizes and offsets that only a zip64 record can hold.
        if (flags & 0x41) != 0
            || packed == 0xFFFF_FFFF
            || plain == 0xFFFF_FFFF
            || u32_at(d, at + 42) == 0xFFFF_FFFF
        {
            return None;
        }
        items.push(Item {
            local: u32_at(d, at + 42),
            flags,
            method,
            crc: u32_at(d, at + 16),
            packed,
            size: plain,
            name: d[(at + 46) as usize..(at + 46 + name) as usize].to_vec(),
        });
        at = next;
    }
    if at != end {
        return None;
    }
    items.sort_by_key(|i| i.local);
    let mut found = Vec::new();
    let (mut cursor, mut total) = (0i64, 0i64);
    for item in &items {
        if item.local != cursor || u32_at(d, cursor) != 0x0403_4B50 {
            return None;
        }
        let (name, extra) = (u16_at(d, cursor + 26), u16_at(d, cursor + 28));
        if name != item.name.len() as i64
            || extra < 0
            || u16_at(d, cursor + 6) != item.flags
            || u16_at(d, cursor + 8) != item.method
        {
            return None;
        }
        let start = cursor + 30 + name + extra;
        if start > offset
            || d[(cursor + 30) as usize..(cursor + 30 + name) as usize] != item.name[..]
        {
            return None;
        }
        let stop = start + item.packed;
        if stop > offset {
            return None;
        }
        let descriptor = item.flags & 8 != 0;
        if !descriptor
            && (u32_at(d, cursor + 14) != item.crc
                || u32_at(d, cursor + 18) != item.packed
                || u32_at(d, cursor + 22) != item.size)
        {
            return None;
        }
        let local_crc = u32_at(d, cursor + 14);
        if descriptor && local_crc != 0 && local_crc != item.crc {
            return None;
        }
        cursor = stop;
        if descriptor {
            let at2 = if u32_at(d, cursor) == 0x0807_4B50 {
                cursor + 4
            } else {
                cursor
            };
            if u32_at(d, at2) != item.crc
                || u32_at(d, at2 + 4) != item.packed
                || u32_at(d, at2 + 8) != item.size
            {
                return None;
            }
            cursor = at2 + 12;
        }
        if cursor > offset {
            return None;
        }
        total += item.size;
        if total as usize > budget {
            return None;
        }
        found.push(entry(
            &d[start as usize..(start + item.packed) as usize],
            item,
        )?);
    }
    (cursor == offset).then_some(found)
}

fn entry(packed: &[u8], item: &Item) -> Option<Vec<u8>> {
    let bytes = match item.method {
        0 => {
            if item.packed != item.size {
                return None;
            }
            packed.to_vec()
        }
        8 => {
            if item.packed == 0 && item.size == 0 {
                return Some(Vec::new());
            }
            // The stream ends where the size says, having used the packed bytes and no others.
            let (bytes, used) = inflate(packed, item.size as usize)?;
            if bytes.len() as i64 != item.size || used as i64 != item.packed {
                return None;
            }
            bytes
        }
        _ => return None,
    };
    (i64::from(crc32(&bytes)) == item.crc).then_some(bytes)
}

/// The members of a gzip file, inflated and joined, when each has a header that is accepted (no reserved flag, the header
/// checksum right when there is one), a deflate stream that ends, and a trailer that is its own. Zero bytes after the last
/// member are padding; anything else after one is not a member, and the file is not read.
pub fn gunzip(d: &[u8], budget: usize) -> Option<Vec<u8>> {
    let mut all: Vec<u8> = Vec::new();
    let mut at = 0usize;
    loop {
        if at + 18 > d.len()
            || d[at] != 0x1F
            || d[at + 1] != 0x8B
            || d[at + 2] != 8
            || (d[at + 3] & 0xE0) != 0
        {
            return None;
        }
        let flags = d[at + 3];
        let mut p = at as i64 + 10;
        if flags & 4 != 0 {
            let extra = u16_at(d, p);
            if extra < 0 {
                return None;
            }
            p += 2 + extra;
        }
        for bit in [8u8, 16] {
            if flags & bit == 0 {
                continue;
            }
            while (p as usize) < d.len() && d[p as usize] != 0 {
                p += 1;
            }
            p += 1;
        }
        if flags & 2 != 0 {
            if p < 0
                || p as usize + 2 > d.len()
                || u16_at(d, p) != i64::from(crc32(&d[at..p as usize]) & 0xFFFF)
            {
                return None;
            }
            p += 2;
        }
        if p < 0 || p as usize >= d.len() {
            return None;
        }
        let (bytes, used) = inflate(&d[p as usize..], budget.saturating_sub(all.len()))?;
        let trailer = p + used as i64;
        if trailer + 8 > d.len() as i64
            || u32_at(d, trailer) != i64::from(crc32(&bytes))
            || u32_at(d, trailer + 4) != (bytes.len() as i64 & 0xFFFF_FFFF)
        {
            return None;
        }
        all.extend_from_slice(&bytes);
        if all.len() > budget {
            return None;
        }
        at = trailer as usize + 8;
        if at < d.len() && d[at..].iter().all(|&b| b == 0) {
            at = d.len();
        }
        if at >= d.len() {
            return Some(all);
        }
    }
}
