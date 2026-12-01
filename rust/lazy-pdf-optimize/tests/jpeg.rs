// JPEG pictures go through the codec: decoded, averaged down and written again. The pixels of a JPEG differ between
// encoders, so what is checked is the size, the colour space and how close the new picture is to the average of the
// old one.

mod common;

use common::open;
use common::pdf::TestPdf;
use lazy_pdf_optimize::{JpegCodec, Note, Options, Preset, optimize};
use lazy_pdf_syntax::Object;

fn gradient(width: usize, height: usize) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        for x in 0..width {
            rgb.extend_from_slice(&[
                (x * 255 / (width - 1)) as u8,
                (y * 255 / (height - 1)) as u8,
                128,
            ]);
        }
    }
    rgb
}

fn jpeg(width: usize, height: usize, gray: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let encoder = jpeg_encoder::Encoder::new(&mut out, 90);
    if gray {
        let pixels: Vec<u8> = (0..width * height)
            .map(|i| (i % width * 255 / (width - 1)) as u8)
            .collect();
        encoder
            .encode(
                &pixels,
                width as u16,
                height as u16,
                jpeg_encoder::ColorType::Luma,
            )
            .unwrap();
    } else {
        encoder
            .encode(
                &gradient(width, height),
                width as u16,
                height as u16,
                jpeg_encoder::ColorType::Rgb,
            )
            .unwrap();
    }
    out
}

fn file(data: &[u8], space: &str, width: usize, height: usize) -> Vec<u8> {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</XObject <</Im0 5 0 R>>>>>>",
    );
    pdf.stream(4, "", b"q 100 0 0 75 10 10 cm /Im0 Do Q");
    pdf.stream(
        5,
        &format!(
            "/Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /{space} /BitsPerComponent 8 /Filter /DCTDecode"
        ),
        data,
    );
    pdf.finish()
}

fn image_of(bytes: Vec<u8>) -> (lazy_pdf_syntax::Document, lazy_pdf_syntax::Stream) {
    let mut doc = open(bytes);
    let pages = doc.pages();
    let resources = pages[0].resources(&mut doc).unwrap();
    let xobjects = doc.dict_of(&resources, "XObject").unwrap();
    let entry = xobjects.get("Im0").unwrap().clone();
    let found = doc.resolve(&entry).unwrap().into_shared();
    let Object::Stream(stream) = &*found else {
        panic!("not a stream");
    };
    let stream = stream.clone();
    (doc, stream)
}

#[test]
fn a_color_jpeg_is_averaged_down_and_written_again() {
    let original = file(&jpeg(400, 300, false), "DeviceRGB", 400, 300);
    let mut doc = open(original);
    let result = optimize(
        &mut doc,
        &Options::preset(Preset::Balanced),
        Some(&JpegCodec),
    )
    .unwrap();
    assert!(result.notes.is_empty());
    assert!(result.size_after < result.size_before);
    let (mut doc, stream) = image_of(result.bytes);
    assert_eq!(doc.integer_of(&stream.dict, "Width"), Some(208));
    assert_eq!(doc.integer_of(&stream.dict, "Height"), Some(156));
    assert_eq!(
        doc.name_of(&stream.dict, "Filter").as_deref(),
        Some(b"DCTDecode".as_slice())
    );
    let data = doc.raw_data(&stream);
    let mut decoder = jpeg_decoder::Decoder::new(std::io::Cursor::new(&data));
    let pixels = decoder.decode().unwrap();
    assert_eq!(pixels.len(), 208 * 156 * 3);
    // The picture is a smooth gradient, so the average of the original at a pixel is the gradient at its middle.
    let mut total = 0u64;
    for y in 0..156 {
        for x in 0..208 {
            let expected = [
                (((x as f64 + 0.5) * 400.0 / 208.0 - 0.5) * 255.0 / 399.0).clamp(0.0, 255.0),
                (((y as f64 + 0.5) * 300.0 / 156.0 - 0.5) * 255.0 / 299.0).clamp(0.0, 255.0),
                128.0,
            ];
            for c in 0..3 {
                total += (f64::from(pixels[(y * 208 + x) * 3 + c]) - expected[c]).abs() as u64;
            }
        }
    }
    let mean = total as f64 / (208.0 * 156.0 * 3.0);
    assert!(mean < 4.0, "mean error {mean}");
}

#[test]
fn a_gray_jpeg_becomes_rgb() {
    let original = file(&jpeg(400, 300, true), "DeviceGray", 400, 300);
    let mut doc = open(original);
    let result = optimize(
        &mut doc,
        &Options::preset(Preset::Balanced),
        Some(&JpegCodec),
    )
    .unwrap();
    let (mut doc, stream) = image_of(result.bytes);
    assert_eq!(doc.integer_of(&stream.dict, "Width"), Some(208));
    assert_eq!(
        doc.name_of(&stream.dict, "ColorSpace").as_deref(),
        Some(b"DeviceRGB".as_slice())
    );
}

#[test]
fn without_a_codec_the_picture_stays_and_the_run_says_so() {
    let data = jpeg(400, 300, false);
    let original = file(&data, "DeviceRGB", 400, 300);
    let mut doc = open(original);
    let result = optimize(&mut doc, &Options::preset(Preset::Balanced), None).unwrap();
    assert_eq!(result.notes, vec![Note::NeedsCodec]);
    let (mut doc, stream) = image_of(result.bytes);
    assert_eq!(doc.integer_of(&stream.dict, "Width"), Some(400));
    assert_eq!(doc.raw_data(&stream), data);
}

#[test]
fn a_picture_that_does_not_decode_is_left() {
    let original = file(&[0xFF, 0xD8, 0xFF, 0xC0, 0, 0], "DeviceRGB", 400, 300);
    let mut doc = open(original);
    let result = optimize(
        &mut doc,
        &Options::preset(Preset::Balanced),
        Some(&JpegCodec),
    )
    .unwrap();
    let (mut doc, stream) = image_of(result.bytes);
    assert_eq!(doc.integer_of(&stream.dict, "Width"), Some(400));
}
