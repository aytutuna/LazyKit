//! The picture codec the optimizer uses for JPEG data: decoding to pixels and writing a new JPEG. The app may pass its
//! own; [`JpegCodec`] is the one built from pure Rust crates.

/// Pixels of a picture, four bytes each (red, green, blue, alpha), rows packed.
#[derive(Debug, Clone)]
pub struct Rgba {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

pub trait ImageCodec {
    /// Pixels of a stream's data under `codec` (DCTDecode or JPXDecode); none when it cannot be read. `components` is
    /// the component count of the image's colour space, or 0 when it is not known.
    fn decode(&self, data: &[u8], codec: &str, components: usize) -> Option<Rgba>;

    /// A JPEG of the picture; `quality` runs from 1 to 100.
    fn encode_jpeg(&self, image: &Rgba, quality: u8) -> Option<Vec<u8>>;
}

/// JPEG through jpeg-decoder and jpeg-encoder. JPEG 2000 and four-component (CMYK) JPEG are not read.
pub struct JpegCodec;

/// The most pixels a picture may have for the codec to read it.
const MAX_PIXELS: usize = 16_000_000;

impl ImageCodec for JpegCodec {
    fn decode(&self, data: &[u8], codec: &str, _components: usize) -> Option<Rgba> {
        if codec != "DCTDecode" {
            return None;
        }
        let mut decoder = jpeg_decoder::Decoder::new(std::io::Cursor::new(data));
        decoder.read_info().ok()?;
        let info = decoder.info()?;
        let (width, height) = (usize::from(info.width), usize::from(info.height));
        if width == 0 || height == 0 || width * height > MAX_PIXELS {
            return None;
        }
        let pixels = decoder.decode().ok()?;
        let mut rgba = Vec::with_capacity(width * height * 4);
        match info.pixel_format {
            jpeg_decoder::PixelFormat::L8 if pixels.len() >= width * height => {
                for &g in &pixels[..width * height] {
                    rgba.extend_from_slice(&[g, g, g, 255]);
                }
            }
            jpeg_decoder::PixelFormat::RGB24 if pixels.len() >= width * height * 3 => {
                for p in pixels[..width * height * 3].as_chunks::<3>().0 {
                    rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
                }
            }
            _ => return None,
        }
        Some(Rgba {
            width,
            height,
            rgba,
        })
    }

    fn encode_jpeg(&self, image: &Rgba, quality: u8) -> Option<Vec<u8>> {
        let (width, height) = (
            u16::try_from(image.width).ok()?,
            u16::try_from(image.height).ok()?,
        );
        let mut out = Vec::new();
        let encoder = jpeg_encoder::Encoder::new(&mut out, quality.clamp(1, 100));
        encoder
            .encode(&image.rgba, width, height, jpeg_encoder::ColorType::Rgba)
            .ok()?;
        Some(out)
    }
}
