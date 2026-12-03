//! Lowers the resolution of images that are placed bigger than needed, and stores black and white pictures in one bit.
//! An image is only replaced when the new data is smaller. Each image keeps its colour space, /Decode and soft mask;
//! what cannot be carried over is left as it is.

use std::collections::HashSet;

use lazy_pdf_filters::encode;
use lazy_pdf_syntax::{Dict, Document, Object, Stream};

use crate::budget::Budget;
use crate::codec::{ImageCodec, Rgba, coded_size};
use crate::edit::{name, set_stream};
use crate::graph::objects;
use crate::imaging::{Family, describe, shrink, to_rgba, unpack};
use crate::locate::{Loc, each_located, resources_of};
use crate::streams::LEVEL;
use crate::types::Options;
use crate::walk::{Placement, Walk, is_form};

const MAX_PIXELS: usize = 16_000_000;
// Unpacking holds every sample of the image; a row is limited to what the reference's sample reader accepts.
const MAX_SAMPLES: usize = 1 << 28;
const MAX_ROW_SAMPLES: usize = 1 << 26;

pub struct Images<'a> {
    options: &'a Options,
    budget: &'a Budget,
    codec: Option<&'a dyn ImageCodec>,
    done: HashSet<u32>,
    pub bilevel: usize,
    pub downsampled: usize,
    pub needs_codec: bool,
    /// Some image was left at its size because a use of it could not be measured.
    pub partial: bool,
}

impl<'a> Images<'a> {
    pub fn new(
        options: &'a Options,
        codec: Option<&'a dyn ImageCodec>,
        budget: &'a Budget,
    ) -> Images<'a> {
        Images {
            options,
            budget,
            codec,
            done: HashSet::new(),
            bilevel: 0,
            downsampled: 0,
            needs_codec: false,
            partial: false,
        }
    }

    pub fn run(&mut self, doc: &mut Document) {
        let mut images: Vec<u32> = Vec::new();
        for (number, value) in objects(doc) {
            if let Object::Stream(s) = &*value
                && name(doc, &s.dict, "Subtype").as_deref() == Some("Image")
                && doc.bool_of(&s.dict, "ImageMask") != Some(true)
            {
                images.push(number);
            }
        }
        if self.options.bilevel_tolerance >= 0 {
            for &number in &images {
                if self.try_bilevel(doc, number) {
                    self.bilevel += 1;
                }
            }
        }
        if self.options.image_dpi == 0 {
            return;
        }
        let walk = Walk::run(doc, self.budget);
        if !walk.complete {
            self.partial = images.iter().any(|n| match walk.images.get(n) {
                Some(seen) => self.exceeds(seen),
                None => true,
            });
            return;
        }
        let unseen = unseen(doc, &walk);
        for &number in &images {
            let Some(placement) = walk.images.get(&number) else {
                continue;
            };
            if unseen.contains(&number) {
                self.partial |= self.exceeds(placement);
            } else if self.try_shrink(doc, number, placement) {
                self.downsampled += 1;
            }
        }
    }

    fn exceeds(&self, placement: &Placement) -> bool {
        let above = f64::from(self.options.image_dpi_above.max(self.options.image_dpi));
        placement.dpi_x > above || placement.dpi_y > above
    }

    fn stream_of(doc: &mut Document, number: u32) -> Option<Stream> {
        match &*doc.get(number)? {
            Object::Stream(s) => Some(s.clone()),
            _ => None,
        }
    }

    fn try_bilevel(&mut self, doc: &mut Document, number: u32) -> bool {
        let Some(stream) = Self::stream_of(doc, number) else {
            return false;
        };
        let dict = &stream.dict;
        let Some((width, height)) = size_of(doc, dict) else {
            return false;
        };
        let mask_array = matches!(
            doc.lookup(dict, "Mask").map(|v| v.into_shared()).as_deref(),
            Some(Object::Array(_))
        );
        if dict.contains_key("Decode")
            || mask_array
            || dict.contains_key("SMaskInData")
            || has_matte(doc, dict)
        {
            return false;
        }
        let (family, _) = describe(doc, dict.get("ColorSpace"));
        let bpc = doc.integer_of(dict, "BitsPerComponent").unwrap_or(8);
        if matches!(family, Family::Unknown | Family::Spot | Family::Lab)
            || (bpc == 1 && family == Family::Gray)
        {
            return false;
        }
        let Some(samples) = samples_of(doc, &stream, self.budget) else {
            return false;
        };
        let mut plain = Dict::new();
        for (k, v) in dict.live_entries() {
            if !k.is("SMask") && !k.is("Mask") {
                plain.add(k.clone(), v.clone());
            }
        }
        if !self.budget.take(width * height * 4) {
            return false;
        }
        let Some(pixels) = to_rgba(doc, &plain, &samples, width, height) else {
            return false;
        };
        let low = self.options.bilevel_tolerance;
        let high = 255 - self.options.bilevel_tolerance;
        let row_bytes = width.div_ceil(8);
        let mut bits = vec![0u8; row_bytes * height];
        for y in 0..height {
            for x in 0..width {
                let at = (y * width + x) * 4;
                let (r, g, b) = (
                    i32::from(pixels.rgba[at]),
                    i32::from(pixels.rgba[at + 1]),
                    i32::from(pixels.rgba[at + 2]),
                );
                if r >= high && g >= high && b >= high {
                    bits[y * row_bytes + x / 8] |= 0x80 >> (x % 8);
                } else if r > low || g > low || b > low {
                    return false;
                }
            }
        }
        let packed = encode::flate(&bits, LEVEL);
        if packed.len() >= doc.raw_data(&stream).len() {
            return false;
        }
        let mut new = without(
            dict,
            &["ColorSpace", "BitsPerComponent", "Filter", "DecodeParms"],
        );
        new.insert("ColorSpace", Object::name("DeviceGray"));
        new.insert("BitsPerComponent", Object::int(1));
        new.insert("Filter", Object::name("FlateDecode"));
        set_stream(doc, number, new, packed);
        true
    }

    fn try_shrink(&mut self, doc: &mut Document, number: u32, placement: &Placement) -> bool {
        let Some(stream) = Self::stream_of(doc, number) else {
            return false;
        };
        let dict = stream.dict.clone();
        let Some((width, height)) = size_of(doc, &dict) else {
            return false;
        };
        if !self.exceeds(placement) {
            return false;
        }
        let dpi = f64::from(self.options.image_dpi);
        let new_width = ((width as f64 * (dpi / placement.dpi_x).min(1.0)).round() as usize).max(1);
        let new_height =
            ((height as f64 * (dpi / placement.dpi_y).min(1.0)).round() as usize).max(1);
        if (new_width as f64) * (new_height as f64) > 0.9 * (width as f64) * (height as f64) {
            return false;
        }
        if dict.contains_key("SMaskInData") || doc.lookup(&dict, "Mask").is_some() {
            return false;
        }
        let soft = match doc
            .lookup(&dict, "SMask")
            .map(|v| v.into_shared())
            .as_deref()
        {
            Some(Object::Stream(s)) => Some(s.clone()),
            _ => None,
        };
        // A mask with no size of its own is left to the image; one with an impossible size stops the shrink.
        let (mask_width, mask_height) = match &soft {
            None => (0, 0),
            Some(m) => match size_of(doc, &m.dict) {
                Some(size) => size,
                None if doc.integer_of(&m.dict, "Width").unwrap_or(0) >= 1
                    && doc.integer_of(&m.dict, "Height").unwrap_or(0) >= 1 =>
                {
                    return false;
                }
                None => (0, 0),
            },
        };
        // A matte only fits a mask of the image's own size, which a failed mask shrink would break.
        if soft.is_some() && has_matte(doc, &dict) {
            return false;
        }
        if !self.done.insert(number) {
            return false;
        }
        let replaced = self.shrink(
            doc,
            number,
            &stream,
            (width, height),
            (new_width, new_height),
            false,
        );
        if replaced
            && let Some(soft) = soft
            && mask_width > 0
            && mask_height > 0
            && self.done.insert(soft.number)
        {
            let scaled = |mask: usize, new: usize, old: usize| {
                ((mask as u64 * new as u64 / old as u64) as usize).max(1)
            };
            let size = (
                scaled(mask_width, new_width, width),
                scaled(mask_height, new_height, height),
            );
            let number = soft.number;
            self.shrink(doc, number, &soft, (mask_width, mask_height), size, true);
        }
        replaced
    }

    fn shrink(
        &mut self,
        doc: &mut Document,
        number: u32,
        stream: &Stream,
        (width, height): (usize, usize),
        (new_width, new_height): (usize, usize),
        mask: bool,
    ) -> bool {
        let dict = &stream.dict;
        // A bilevel picture, JBIG2 coded or not, is kept as it is; decoding it first would only be thrown away.
        if doc.integer_of(dict, "BitsPerComponent") == Some(1) {
            return false;
        }
        let Ok(decoded) = doc.stream_data_to_codec(stream, self.budget.limit()) else {
            return false;
        };
        self.budget.spend(decoded.data.len());
        let (family, mut components) = describe(doc, dict.get("ColorSpace"));
        let bpc = doc.integer_of(dict, "BitsPerComponent").unwrap_or(8);
        // The coded writer makes RGB, which a soft mask must not be, so a coded one stays as stored.
        if let Some(stage) = &decoded.codec {
            let codec_name = String::from_utf8_lossy(&stage.filter).into_owned();
            let codec_name = if codec_name == "DCT" {
                "DCTDecode".to_string()
            } else {
                codec_name
            };
            return !mask
                && self.shrink_coded(
                    doc,
                    number,
                    stream,
                    &decoded.data,
                    &codec_name,
                    family,
                    components,
                    (width, height),
                    (new_width, new_height),
                );
        }
        if bpc == 1 || !matches!(bpc, 2 | 4 | 8 | 16) {
            return false;
        }
        let bpc = bpc as usize;
        let pixels: Vec<u8>;
        if family == Family::Indexed {
            let mut plain = Dict::new();
            for (k, v) in dict.live_entries() {
                if !k.is("SMask") {
                    plain.add(k.clone(), v.clone());
                }
            }
            if !self.budget.take(width * height * 4) {
                return false;
            }
            let Some(image) = to_rgba(doc, &plain, &decoded.data, width, height) else {
                return false;
            };
            pixels = rgb_of(&image);
            components = 3;
        } else if components > 0
            && family != Family::Unknown
            && width
                .checked_mul(components)
                .is_some_and(|n| n <= MAX_ROW_SAMPLES)
            && width
                .checked_mul(height)
                .and_then(|n| n.checked_mul(components))
                .is_some_and(|n| n <= MAX_SAMPLES)
        {
            pixels = unpack(&decoded.data, width, height, components, bpc);
        } else {
            return false;
        }
        let smaller = encode::flate(
            &shrink(&pixels, width, height, components, new_width, new_height),
            LEVEL,
        );
        if smaller.len() >= doc.raw_data(stream).len() {
            return false;
        }
        let mut new = stored(dict, new_width, new_height, "FlateDecode");
        if family == Family::Indexed {
            new.insert("ColorSpace", Object::name("DeviceRGB"));
            new.remove("Decode");
        }
        set_stream(doc, number, new, smaller);
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn shrink_coded(
        &mut self,
        doc: &mut Document,
        number: u32,
        stream: &Stream,
        data: &[u8],
        codec_name: &str,
        family: Family,
        components: usize,
        source: (usize, usize),
        (new_width, new_height): (usize, usize),
    ) -> bool {
        let dict = &stream.dict;
        let jpx = codec_name == "JPXDecode";
        let mask_array = matches!(
            doc.lookup(dict, "Mask").map(|v| v.into_shared()).as_deref(),
            Some(Object::Array(_))
        );
        if dict.contains_key("Decode")
            || mask_array
            || (!jpx && !matches!(family, Family::Gray | Family::Rgb))
        {
            return false;
        }
        if jpx {
            self.needs_codec |= self.codec.is_none();
            return false;
        }
        let Some(codec) = self.codec else {
            self.needs_codec = true;
            return false;
        };
        // The pixels are charged by the size the data declares when that is bigger than the dictionary's.
        let declared = coded_size(data, codec_name).map_or(source.0 * source.1, |(w, h)| {
            (w.saturating_mul(h)).max(source.0 * source.1)
        });
        if declared > MAX_PIXELS || !self.budget.take(declared * 4) {
            return false;
        }
        let Some(image) = codec.decode(data, codec_name, 0) else {
            return false;
        };
        if image.width < 1 || image.height < 1 || image.width * image.height > MAX_PIXELS {
            return false;
        }
        // The three-byte copy of the pixels and its shrunk twin.
        if !self
            .budget
            .take(image.width * image.height * 3 + new_width * new_height * 3)
        {
            return false;
        }
        let rgb = rgb_of(&image);
        let small = shrink(&rgb, image.width, image.height, 3, new_width, new_height);
        let mut rgba = vec![255u8; new_width * new_height * 4];
        for i in 0..new_width * new_height {
            rgba[4 * i..4 * i + 3].copy_from_slice(&small[3 * i..3 * i + 3]);
        }
        if !self.budget.take(new_width * new_height * 4) {
            return false;
        }
        let quality = self.options.jpeg_quality.clamp(1, 100);
        let Some(jpeg) = codec.encode_jpeg(
            &Rgba {
                width: new_width,
                height: new_height,
                rgba,
            },
            quality,
        ) else {
            return false;
        };
        if jpeg.len() >= doc.raw_data(stream).len() {
            return false;
        }
        let mut new = stored(dict, new_width, new_height, "DCTDecode");
        if family != Family::Rgb || components != 3 {
            new.insert("ColorSpace", Object::name("DeviceRGB"));
        }
        set_stream(doc, number, new, jpeg);
        true
    }
}

/// The width and height an image declares, when both are at least 1 and the pixels fit what the optimizer reads.
fn size_of(doc: &mut Document, dict: &Dict) -> Option<(usize, usize)> {
    let width = doc.integer_of(dict, "Width")?;
    let height = doc.integer_of(dict, "Height")?;
    let limit = MAX_PIXELS as i64;
    if !(1..=limit).contains(&width) || !(1..=limit).contains(&height) {
        return None;
    }
    let (width, height) = (width as usize, height as usize);
    (width.checked_mul(height)? <= MAX_PIXELS).then_some((width, height))
}

fn rgb_of(image: &Rgba) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(image.width * image.height * 3);
    for p in image
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .take(image.width * image.height)
    {
        rgb.extend_from_slice(&p[..3]);
    }
    rgb
}

fn without(dict: &Dict, keys: &[&str]) -> Dict {
    let mut copy = Dict::new();
    for (k, v) in dict.live_entries() {
        if !keys.iter().any(|key| k.is(key)) {
            copy.add(k.clone(), v.clone());
        }
    }
    copy
}

fn stored(dict: &Dict, width: usize, height: usize, filter: &str) -> Dict {
    let mut new = without(
        dict,
        &[
            "Width",
            "Height",
            "BitsPerComponent",
            "Filter",
            "DecodeParms",
        ],
    );
    new.insert("Width", Object::int(width as i64));
    new.insert("Height", Object::int(height as i64));
    new.insert("BitsPerComponent", Object::int(8));
    new.insert("Filter", Object::name(filter));
    new
}

fn has_matte(doc: &mut Document, image: &Dict) -> bool {
    match doc
        .lookup(image, "SMask")
        .map(|v| v.into_shared())
        .as_deref()
    {
        Some(Object::Stream(soft)) => soft.dict.contains_key("Matte"),
        _ => false,
    }
}

// The data with every filter undone; none for an image codec, which the caller handles.
fn samples_of(doc: &mut Document, stream: &Stream, budget: &Budget) -> Option<Vec<u8>> {
    let decoded = doc.stream_data_to_codec(stream, budget.limit()).ok()?;
    budget.spend(decoded.data.len());
    decoded.codec.is_none().then_some(decoded.data)
}

// Images listed by resources the walk never reached, and by the forms, patterns and soft mask groups those use, may
// be painted somewhere nobody measured (a Type 3 glyph, an appearance state not shown).
fn unseen(doc: &mut Document, walk: &Walk) -> HashSet<u32> {
    let mut set = HashSet::new();
    let mut visited: HashSet<u32> = HashSet::new();
    let mut forms: Vec<Stream> = Vec::new();
    let mut owners: Vec<(Loc, Dict)> = Vec::new();
    for (number, value) in objects(doc) {
        each_located(number, &value, &mut |d, loc| {
            if d.contains_key("Resources") {
                owners.push((loc.clone(), d.clone()));
            }
        });
    }
    let mut lists: Vec<Dict> = Vec::new();
    for (loc, dict) in owners {
        if let Some((rloc, resources)) = resources_of(doc, &loc, &dict)
            && !walk.reached(&rloc)
        {
            lists.push(resources);
        }
    }
    let mut enter = |doc: &mut Document, value: &Object, forms: &mut Vec<Stream>| {
        if let Some(found) = doc.resolve(value).map(|v| v.into_shared())
            && let Object::Stream(stream) = &*found
            && is_form(doc, stream)
            && visited.insert(stream.number)
        {
            forms.push(stream.clone());
        }
    };
    let mut list =
        |doc: &mut Document, resources: &Dict, set: &mut HashSet<u32>, forms: &mut Vec<Stream>| {
            if let Some(table) = doc.dict_of(resources, "XObject") {
                for (_, value) in table.live_entries() {
                    if let Some(found) = doc.resolve(value).map(|v| v.into_shared())
                        && let Object::Stream(x) = &*found
                    {
                        set.insert(x.number);
                        enter(doc, value, forms);
                    }
                }
            }
            if let Some(table) = doc.dict_of(resources, "Pattern") {
                for (_, value) in table.live_entries() {
                    enter(doc, value, forms);
                }
            }
            if let Some(table) = doc.dict_of(resources, "ExtGState") {
                for (_, value) in table.live_entries() {
                    let state = match doc.resolve(value).map(|v| v.into_shared()).as_deref() {
                        Some(Object::Dict(d)) => Some(d.clone()),
                        _ => None,
                    };
                    if let Some(state) = state
                        && let Some(mask) = doc.dict_of(&state, "SMask")
                        && let Some(group) = mask.get("G")
                    {
                        enter(doc, group, forms);
                    }
                }
            }
        };
    for resources in &lists {
        list(doc, resources, &mut set, &mut forms);
    }
    while let Some(form) = forms.pop() {
        if let Some(resources) = doc.dict_of(&form.dict, "Resources") {
            list(doc, &resources, &mut set, &mut forms);
        }
    }
    set
}
