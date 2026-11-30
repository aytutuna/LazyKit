//! Makes a private copy of an image with the pixels under the marks overwritten in the samples, so the covered picture
//! is gone rather than hidden. The copy is stored with Flate. A picture in a lossy codec (DCT, JPX) cannot be decoded
//! and written back here, and one whose samples do not add up cannot be placed: nothing is returned for those and the
//! caller removes the picture whole.

use lazy_pdf_fonts::Matrix;
use lazy_pdf_syntax::{Dict, Document, Object, Ref, Stream};

use super::geometry::{self, Pt};
use super::syntax;

const MAX_SAMPLES: usize = 256 << 20;
const MAX_PIXELS: i64 = 1 << 28;
const MAX_MASK_DEPTH: usize = 2;

// What describes the picture itself (ISO 32000-1 8.9.5); anything else on the dictionary can lead back to the original.
const KEPT: [&str; 16] = [
    "Type",
    "Subtype",
    "Width",
    "Height",
    "ColorSpace",
    "BitsPerComponent",
    "Intent",
    "ImageMask",
    "Mask",
    "Decode",
    "Interpolate",
    "SMask",
    "SMaskInData",
    "Matte",
    "StructParent",
    "OC",
];

pub fn redact(
    doc: &mut Document,
    image: &Stream,
    areas: &[super::geometry::MarkArea],
    placement: &Matrix,
) -> Option<Ref> {
    let back = placement.invert()?;
    let unit: Vec<Vec<Pt>> = areas
        .iter()
        .map(|a| a.points.iter().map(|p| back.transform(p.0, p.1)).collect())
        .collect();
    copy(doc, image, &unit, 0)
}

fn copy(doc: &mut Document, image: &Stream, unit: &[Vec<Pt>], depth: usize) -> Option<Ref> {
    // A mask has no masks of its own to speak of; a loop of them is a trap.
    if depth > MAX_MASK_DEPTH {
        return None;
    }
    let d = image.dict.clone();
    let mut copy_dict = Dict::new();
    for key in KEPT {
        if let Some(value) = d.get(key) {
            copy_dict.insert(key, value.clone());
        }
    }
    copy_dict.insert("Filter", Object::name("FlateDecode"));
    for key in ["SMask", "Mask"] {
        let Some(found) = d
            .get(key)
            .and_then(|m| doc.resolve(m))
            .map(|v| v.into_shared())
        else {
            continue;
        };
        if let Object::Stream(mask) = &*found {
            let made = self::copy(doc, mask, unit, depth + 1)?;
            copy_dict.insert(key, Object::Ref(made));
        }
    }
    let decoded = doc.stream_data_to_codec(image, MAX_SAMPLES).ok()?;
    if decoded.codec.is_some() {
        return None;
    }
    let width = doc.integer_of(&d, "Width")?;
    let height = doc.integer_of(&d, "Height")?;
    if width <= 0 || height <= 0 || width.checked_mul(height)? > MAX_PIXELS {
        return None;
    }
    let mask = doc.bool_of(&d, "ImageMask") == Some(true);
    let bits = if mask {
        1
    } else {
        doc.integer_of(&d, "BitsPerComponent").unwrap_or(8)
    };
    let components = if mask {
        1
    } else {
        let space = d.get("ColorSpace")?;
        let found = syntax::component_count(doc, space);
        if found <= 0 {
            return None;
        }
        found
    };
    if !matches!(bits, 1 | 2 | 4 | 8 | 16) {
        return None;
    }
    let mut samples = decoded.data;
    let used = ((width * components * bits + 7) / 8) * height;
    // A JBIG2 page is fitted to the picture's size, but not to a depth or colour space it does not have; other rows
    // would put the marks in the wrong place.
    let jbig2 = doc
        .filter_chain(image)
        .ok()?
        .iter()
        .any(|s| s.filter == b"JBIG2Decode");
    if jbig2 && samples.len() as i64 != used {
        return None;
    }
    if samples.len() as i64 > used {
        samples.truncate(used as usize);
    }
    zero(
        &mut samples,
        width as usize,
        height as usize,
        (components * bits) as usize,
        unit,
    );
    let data = miniz_oxide::deflate::compress_to_vec_zlib(&samples, 6);
    doc.add(Object::Stream(Stream::in_memory(copy_dict, data)))
        .ok()
}

fn zero(data: &mut [u8], width: usize, height: usize, bits_per_pixel: usize, unit: &[Vec<Pt>]) {
    let stride = (width * bits_per_pixel).div_ceil(8);
    let rows = height.min(data.len().div_ceil(stride.max(1)));
    for (row, from, to) in cells(width, rows, height, unit) {
        let start = row * stride;
        if start >= data.len() {
            continue;
        }
        let (bit_from, bit_to) = (from * bits_per_pixel, to * bits_per_pixel);
        for b in bit_from / 8..=(bit_to - 1) / 8 {
            if start + b >= data.len() {
                break;
            }
            let lo = bit_from.max(b * 8) - b * 8;
            let hi = bit_to.min(b * 8 + 8) - b * 8;
            let keep_mask = ((0xFFu32 >> lo) & (0xFFu32 << (8 - hi))) as u8;
            data[start + b] &= !keep_mask;
        }
    }
}

/// The runs of pixels, per row, that any part of a marked polygon touches. The polygons are in the unit square, y up.
fn cells(width: usize, rows: usize, height: usize, unit: &[Vec<Pt>]) -> Vec<(usize, usize, usize)> {
    let mut out = Vec::new();
    for polygon in unit {
        let pixels: Vec<Pt> = polygon
            .iter()
            .map(|p| (p.0 * width as f64, (1.0 - p.1) * height as f64))
            .collect();
        let top = pixels
            .iter()
            .map(|p| p.1)
            .fold(f64::MAX, f64::min)
            .floor()
            .max(0.0);
        let bottom = pixels
            .iter()
            .map(|p| p.1)
            .fold(f64::MIN, f64::max)
            .ceil()
            .min(rows as f64);
        if !(top.is_finite() && bottom.is_finite()) {
            continue;
        }
        for row in top as usize..bottom.max(0.0) as usize {
            let r = row as f64;
            let strip = half(&half(&pixels, |p| p.1 - r), |p| r + 1.0 - p.1);
            if strip.len() < 3 || geometry::area(&strip) < 1e-6 {
                continue;
            }
            let from = strip
                .iter()
                .map(|p| p.0)
                .fold(f64::MAX, f64::min)
                .floor()
                .max(0.0) as usize;
            let to = (strip
                .iter()
                .map(|p| p.0)
                .fold(f64::MIN, f64::max)
                .ceil()
                .min(width as f64))
            .max(0.0) as usize;
            if to > from {
                out.push((row, from, to));
            }
        }
    }
    out
}

// The part of a polygon on the side where the measure is not negative.
fn half(polygon: &[Pt], measure: impl Fn(Pt) -> f64) -> Vec<Pt> {
    let mut output = Vec::new();
    for i in 0..polygon.len() {
        let (cur, prev) = (polygon[i], polygon[(i + polygon.len() - 1) % polygon.len()]);
        let (mc, mp) = (measure(cur), measure(prev));
        if (mc >= 0.0) != (mp >= 0.0) {
            let t = mp / (mp - mc);
            output.push((prev.0 + t * (cur.0 - prev.0), prev.1 + t * (cur.1 - prev.1)));
        }
        if mc >= 0.0 {
            output.push(cur);
        }
    }
    output
}
