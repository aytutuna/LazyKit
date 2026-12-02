//! What an image's colour space is made of, and plain pixel arithmetic over decoded samples.

use lazy_pdf_fonts::ColorSpaceInfo;
use lazy_pdf_syntax::{Dict, Document, Object};

use crate::codec::Rgba;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Gray,
    Rgb,
    Cmyk,
    Indexed,
    Lab,
    Spot,
    Unknown,
}

pub fn describe(doc: &mut Document, colorspace: Option<&Object>) -> (Family, usize) {
    let Some(value) = colorspace
        .and_then(|c| doc.resolve(c))
        .map(|v| v.into_shared())
    else {
        return (Family::Unknown, 0);
    };
    match &*value {
        Object::Name(name) => match name.as_bytes() {
            b"DeviceGray" | b"G" | b"CalGray" => (Family::Gray, 1),
            b"DeviceRGB" | b"RGB" | b"CalRGB" => (Family::Rgb, 3),
            b"DeviceCMYK" | b"CMYK" => (Family::Cmyk, 4),
            _ => (Family::Unknown, 0),
        },
        Object::Array(items) if !items.is_empty() => {
            let Some(kind) = doc.resolve(&items[0]).map(|v| v.into_shared()) else {
                return (Family::Unknown, 0);
            };
            let Object::Name(kind) = &*kind else {
                return (Family::Unknown, 0);
            };
            match kind.as_bytes() {
                b"CalGray" => (Family::Gray, 1),
                b"CalRGB" => (Family::Rgb, 3),
                b"Lab" => (Family::Lab, 3),
                b"Indexed" | b"I" => (Family::Indexed, 1),
                b"Separation" => (Family::Spot, 1),
                b"DeviceN" => match items
                    .get(1)
                    .and_then(|n| doc.resolve(n))
                    .map(|v| v.into_shared())
                    .as_deref()
                {
                    Some(Object::Array(names)) => (Family::Spot, names.len()),
                    _ => (Family::Unknown, 0),
                },
                b"ICCBased" => {
                    let n = match items
                        .get(1)
                        .and_then(|p| doc.resolve(p))
                        .map(|v| v.into_shared())
                        .as_deref()
                    {
                        Some(Object::Stream(profile)) => {
                            doc.integer_of(&profile.dict, "N").unwrap_or(0)
                        }
                        _ => 0,
                    };
                    match n {
                        1 => (Family::Gray, 1),
                        3 => (Family::Rgb, 3),
                        4 => (Family::Cmyk, 4),
                        _ => (Family::Unknown, 0),
                    }
                }
                b"DeviceGray" | b"DeviceRGB" | b"DeviceCMYK" => {
                    describe(doc, Some(&Object::Name(kind.clone())))
                }
                _ => (Family::Unknown, 0),
            }
        }
        _ => (Family::Unknown, 0),
    }
}

/// The samples of an image at 8 bits each, rows packed; 16-bit samples keep their high byte, fewer bits are scaled to
/// the full range.
pub fn unpack(data: &[u8], width: usize, height: usize, components: usize, bpc: usize) -> Vec<u8> {
    let per_row = width * components;
    let mut result = vec![0u8; per_row * height];
    let row_bytes = (per_row * bpc).div_ceil(8);
    for y in 0..height {
        let from = y * row_bytes;
        if from >= data.len() {
            break;
        }
        let row = &data[from..(from + row_bytes).min(data.len())];
        let to = &mut result[y * per_row..(y + 1) * per_row];
        match bpc {
            8 => {
                let n = per_row.min(row.len());
                to[..n].copy_from_slice(&row[..n]);
            }
            16 => {
                for i in 0..per_row {
                    if 2 * i >= row.len() {
                        break;
                    }
                    to[i] = row[2 * i];
                }
            }
            _ => {
                let max = (1usize << bpc) - 1;
                for (i, slot) in to.iter_mut().enumerate() {
                    let bit = i * bpc;
                    if bit / 8 >= row.len() {
                        break;
                    }
                    *slot = ((((row[bit / 8] as usize) >> (8 - bpc - bit % 8)) & max) * 255 / max)
                        as u8;
                }
            }
        }
    }
    result
}

/// Shrinks 8-bit samples by averaging the source pixels each new pixel covers.
pub fn shrink(
    source: &[u8],
    width: usize,
    height: usize,
    components: usize,
    new_width: usize,
    new_height: usize,
) -> Vec<u8> {
    let mut result = vec![0u8; new_width * new_height * components];
    let mut sums = vec![0u64; components];
    for y in 0..new_height {
        let y0 = y * height / new_height;
        let y1 = (y0 + 1).max((y + 1) * height / new_height);
        for x in 0..new_width {
            let x0 = x * width / new_width;
            let x1 = (x0 + 1).max((x + 1) * width / new_width);
            sums.iter_mut().for_each(|s| *s = 0);
            for sy in y0..y1 {
                let mut at = (sy * width + x0) * components;
                for _ in x0..x1 {
                    for sum in sums.iter_mut() {
                        *sum += u64::from(source.get(at).copied().unwrap_or(0));
                        at += 1;
                    }
                }
            }
            let count = ((y1 - y0) * (x1 - x0)) as u64;
            let o = (y * new_width + x) * components;
            for c in 0..components {
                result[o + c] = ((sums[c] + count / 2) / count) as u8;
            }
        }
    }
    result
}

/// The pixels of an image dictionary's samples (rows packed at its own bits per component) as red, green, blue and
/// opaque alpha. The /Decode array is honoured; a /SMask or /Mask is not looked at.
pub fn to_rgba(
    doc: &mut Document,
    dict: &Dict,
    samples: &[u8],
    width: usize,
    height: usize,
) -> Option<Rgba> {
    let bpc = doc.integer_of(dict, "BitsPerComponent").unwrap_or(8);
    if !matches!(bpc, 1 | 2 | 4 | 8 | 16) {
        return None;
    }
    let bpc = bpc as usize;
    let space = ColorSpaceInfo::create(doc, dict.get("ColorSpace")?, 0);
    let components = space.components.max(1);
    let indexed = space.family == "Indexed";
    let max = ((1u64 << bpc) - 1) as f64;
    let mut decode: Vec<f64> = match doc
        .lookup(dict, "Decode")
        .map(|v| v.into_shared())
        .as_deref()
    {
        Some(Object::Array(items)) if items.len() == 2 * components => items
            .iter()
            .map(|i| {
                doc.resolve(i)
                    .and_then(|v| v.as_number().map(|n| n.value()))
            })
            .collect::<Option<Vec<f64>>>()
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    if decode.is_empty() {
        for _ in 0..components {
            decode.push(0.0);
            decode.push(if indexed { max } else { 1.0 });
        }
    }
    let per_row = width * components;
    let row_bytes = (per_row * bpc).div_ceil(8);
    let mut rgba = vec![255u8; width * height * 4];
    let mut palette: Vec<Option<[u8; 3]>> = if indexed {
        vec![None; 1 << bpc.min(8)]
    } else {
        Vec::new()
    };
    let mut values = vec![0.0f64; components];
    for y in 0..height {
        let from = y * row_bytes;
        let row = samples.get(from..).unwrap_or(&[]);
        for x in 0..width {
            for (c, value) in values.iter_mut().enumerate() {
                let index = x * components + c;
                let raw = read_sample(row, index, bpc) as f64;
                *value = decode[2 * c] + raw * (decode[2 * c + 1] - decode[2 * c]) / max;
            }
            let color = if indexed {
                let key = values[0].round().clamp(0.0, (palette.len() - 1) as f64) as usize;
                *palette[key].get_or_insert_with(|| {
                    let c = space.to_rgb(&[key as f64]);
                    [c.r, c.g, c.b]
                })
            } else {
                let c = space.to_rgb(&values);
                [c.r, c.g, c.b]
            };
            let at = (y * width + x) * 4;
            rgba[at..at + 3].copy_from_slice(&color);
        }
    }
    Some(Rgba {
        width,
        height,
        rgba,
    })
}

fn read_sample(row: &[u8], index: usize, bpc: usize) -> u32 {
    match bpc {
        8 => row.get(index).copied().map_or(0, u32::from),
        16 => {
            let at = 2 * index;
            (u32::from(row.get(at).copied().unwrap_or(0)) << 8)
                | u32::from(row.get(at + 1).copied().unwrap_or(0))
        }
        _ => {
            let bit = index * bpc;
            let byte = row.get(bit / 8).copied().unwrap_or(0);
            (u32::from(byte) >> (8 - bpc - bit % 8)) & ((1 << bpc) - 1)
        }
    }
}
