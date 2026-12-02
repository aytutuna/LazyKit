//! Empties the outlines of the glyphs a font is not used for. Glyph numbers, the cmap and the metrics stay as they
//! were, so no code in a PDF has to change; that is why this is not the renumbering subsetter in lazy-pdf-fonts.

use std::collections::{BTreeMap, HashSet, VecDeque};

const KEPT: [&str; 13] = [
    "OS/2", "cmap", "cvt ", "fpgm", "glyf", "head", "hhea", "hmtx", "loca", "maxp", "name", "post",
    "prep",
];
const MAX_COMPONENTS: usize = 256;

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

pub fn trim(font: &[u8], glyphs: &HashSet<i64>) -> Option<Vec<u8>> {
    let version = u32_at(font, 0)?;
    if version != 0x0001_0000 && version != 0x7472_7565 {
        return None;
    }
    let count = usize::from(u16_at(font, 4)?);
    if 12 + 16 * count > font.len() {
        return None;
    }
    let mut tables: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for i in 0..count {
        let entry = &font[12 + 16 * i..12 + 16 * i + 16];
        let tag: String = entry[..4].iter().map(|b| *b as char).collect();
        let offset = u32_at(entry, 8)? as usize;
        let length = u32_at(entry, 12)? as usize;
        if offset.checked_add(length)? > font.len() {
            return None;
        }
        if KEPT.contains(&tag.as_str()) {
            tables.insert(tag, font[offset..offset + length].to_vec());
        }
    }
    let head = tables.get("head")?.clone();
    let maxp = tables.get("maxp")?;
    let loca = tables.get("loca")?.clone();
    let glyf = tables.get("glyf")?.clone();
    if head.len() < 54 || maxp.len() < 6 {
        return None;
    }
    let num_glyphs = usize::from(u16_at(maxp, 4)?);
    if num_glyphs == 0 {
        return None;
    }
    let long_loca = u16_at(&head, 50)? != 0;
    if loca.len() < (num_glyphs + 1) * if long_loca { 4 } else { 2 } {
        return None;
    }
    let start = |glyph: usize| -> usize {
        if long_loca {
            u32_at(&loca, 4 * glyph).unwrap_or(0) as usize
        } else {
            2 * usize::from(u16_at(&loca, 2 * glyph).unwrap_or(0))
        }
    };
    let range = |glyph: usize| -> (usize, usize) {
        let (from, to) = (start(glyph), start(glyph + 1));
        if to <= from || to > glyf.len() {
            (0, 0)
        } else {
            (from, to - from)
        }
    };

    let mut keep: HashSet<usize> = HashSet::from([0]);
    let mut queue: VecDeque<usize> = VecDeque::from([0]);
    for &g in glyphs {
        if g > 0 && (g as usize) < num_glyphs && keep.insert(g as usize) {
            queue.push_back(g as usize);
        }
    }
    while let Some(glyph) = queue.pop_front() {
        let (from, length) = range(glyph);
        if length < 10 || (u16_at(&glyf, from).unwrap_or(0) as i16) >= 0 {
            continue;
        }
        let mut p = from + 10;
        let end = from + length;
        for _ in 0..MAX_COMPONENTS {
            if p + 4 > end {
                break;
            }
            let flags = usize::from(u16_at(&glyf, p).unwrap_or(0));
            let part = usize::from(u16_at(&glyf, p + 2).unwrap_or(0));
            if part < num_glyphs && keep.insert(part) {
                queue.push_back(part);
            }
            p += 4
                + if flags & 1 != 0 { 4 } else { 2 }
                + if flags & 8 != 0 {
                    2
                } else if flags & 0x40 != 0 {
                    4
                } else if flags & 0x80 != 0 {
                    8
                } else {
                    0
                };
            if flags & 0x20 == 0 {
                break;
            }
        }
    }

    let mut new_glyf: Vec<u8> = Vec::new();
    let mut new_loca = vec![0u8; 4 * (num_glyphs + 1)];
    for g in 0..num_glyphs {
        new_loca[4 * g..4 * g + 4].copy_from_slice(&(new_glyf.len() as u32).to_be_bytes());
        if !keep.contains(&g) {
            continue;
        }
        let (from, length) = range(g);
        new_glyf.extend_from_slice(&glyf[from..from + length]);
        while !new_glyf.len().is_multiple_of(4) {
            new_glyf.push(0);
        }
    }
    new_loca[4 * num_glyphs..].copy_from_slice(&(new_glyf.len() as u32).to_be_bytes());
    tables.insert("glyf".into(), new_glyf);
    tables.insert("loca".into(), new_loca);
    let mut head = head;
    head[50..52].copy_from_slice(&1u16.to_be_bytes());
    tables.insert("head".into(), head);
    Some(assemble(version, &tables))
}

fn assemble(version: u32, tables: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let n = tables.len();
    let entry_selector = (usize::BITS - 1 - n.leading_zeros()) as usize;
    let mut header = vec![0u8; 12 + 16 * n];
    header[..4].copy_from_slice(&version.to_be_bytes());
    header[4..6].copy_from_slice(&(n as u16).to_be_bytes());
    header[6..8].copy_from_slice(&((16usize << entry_selector) as u16).to_be_bytes());
    header[8..10].copy_from_slice(&(entry_selector as u16).to_be_bytes());
    header[10..12].copy_from_slice(&((16 * n - (16 << entry_selector)) as u16).to_be_bytes());
    let mut body: Vec<u8> = Vec::new();
    let mut position = header.len();
    let mut adjust_at = None;
    for (entry, (tag, data)) in tables.iter().enumerate() {
        if tag == "head" {
            adjust_at = Some(position + 8);
        }
        let record = &mut header[12 + 16 * entry..12 + 16 * entry + 16];
        for (slot, c) in record[..4].iter_mut().zip(tag.chars()) {
            *slot = c as u8;
        }
        let sum = if tag == "head" {
            checksum(data, Some(8))
        } else {
            checksum(data, None)
        };
        record[4..8].copy_from_slice(&sum.to_be_bytes());
        record[8..12].copy_from_slice(&(position as u32).to_be_bytes());
        record[12..16].copy_from_slice(&(data.len() as u32).to_be_bytes());
        body.extend_from_slice(data);
        let pad = (4 - data.len() % 4) % 4;
        body.extend(std::iter::repeat_n(0u8, pad));
        position += data.len() + pad;
    }
    let mut file = header;
    file.extend_from_slice(&body);
    if let Some(at) = adjust_at {
        file[at..at + 4].copy_from_slice(&0u32.to_be_bytes());
        let adjustment = 0xB1B0_AFBAu32.wrapping_sub(checksum(&file, None));
        file[at..at + 4].copy_from_slice(&adjustment.to_be_bytes());
    }
    file
}

// With `skip` set, the word at that offset counts as zero (the head table's checksum adjustment).
fn checksum(data: &[u8], skip: Option<usize>) -> u32 {
    let mut sum = 0u32;
    for i in (0..data.len()).step_by(4) {
        let mut word = 0u32;
        for k in 0..4 {
            word = (word << 8) | u32::from(data.get(i + k).copied().unwrap_or(0));
        }
        if Some(i) != skip {
            sum = sum.wrapping_add(word);
        }
    }
    sum
}
