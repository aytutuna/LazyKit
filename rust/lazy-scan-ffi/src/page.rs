//! The steps Lazy Scan runs on a page it already holds: clean-up, cutting out along corners, the blank and separator checks,
//! the spine's shadow, glare, flattening and the adjustments.

use crate::book::BookAxis;
use crate::{Pixels, ScanError, ScanImage, ScanQuad, image, invalid, rgba};
use lazy_image::Rgba;
use lazy_scan::adjust::{self, Adjustments, ColorMode};
use lazy_scan::blank_page::{self, Sensitivity};
use lazy_scan::gray_image::GrayImage;
use lazy_scan::patch_code::{self, PatchCode};
use lazy_scan::spine_shadow::{self, PageEdge};
use lazy_scan::text_split;
use lazy_scan::warp::{self, Options as WarpOptions};
use lazy_scan::{EnhanceMode, Quad, enhance as enhance_page, glare_measure, page_flatten};
use std::sync::{Arc, OnceLock};

/// The most pixels a cut-out page may have.
const MAX_WARP_PIXELS: usize = 1 << 28;

/// The most pixels a page may have to be split into text and background.
const MAX_SPLIT_PIXELS: usize = 1 << 28;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum EnhanceKind {
    /// As Color, then gray when the page has no color left.
    Auto,
    Color,
    Gray,
    BlackAndWhite,
    /// Its levels stretched as a whole, nothing evened out.
    Photo,
    Whiteboard,
}

impl From<EnhanceKind> for EnhanceMode {
    fn from(k: EnhanceKind) -> Self {
        match k {
            EnhanceKind::Auto => EnhanceMode::Auto,
            EnhanceKind::Color => EnhanceMode::Color,
            EnhanceKind::Gray => EnhanceMode::Gray,
            EnhanceKind::BlackAndWhite => EnhanceMode::BlackAndWhite,
            EnhanceKind::Photo => EnhanceMode::Photo,
            EnhanceKind::Whiteboard => EnhanceMode::Whiteboard,
        }
    }
}

impl From<EnhanceMode> for EnhanceKind {
    fn from(m: EnhanceMode) -> Self {
        match m {
            EnhanceMode::Auto => EnhanceKind::Auto,
            EnhanceMode::Color => EnhanceKind::Color,
            EnhanceMode::Gray => EnhanceKind::Gray,
            EnhanceMode::BlackAndWhite => EnhanceKind::BlackAndWhite,
            EnhanceMode::Photo => EnhanceKind::Photo,
            EnhanceMode::Whiteboard => EnhanceKind::Whiteboard,
        }
    }
}

#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct EnhanceOptions {
    /// Where black and white cuts, 0 to 1.
    #[uniffi(default = 0.5)]
    pub threshold: f64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct EnhancedPage {
    pub image: ScanImage,
    /// The mode that ran: Auto comes back as Color or Gray.
    pub applied: EnhanceKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum BlankSensitivity {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct BlankOptions {
    pub sensitivity: BlankSensitivity,
    /// The band along every edge that is not looked at.
    #[uniffi(default = 0.3)]
    pub margin_inches: f64,
}

#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct BlankReading {
    pub ink_coverage: f64,
    pub ink_components: u32,
    pub has_large_dark_area: bool,
    pub is_blank: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SeparatorCode {
    Patch1,
    Patch2,
    Patch3,
    Patch4,
    Patch6,
    PatchT,
}

impl From<PatchCode> for SeparatorCode {
    fn from(c: PatchCode) -> Self {
        match c {
            PatchCode::Patch1 => SeparatorCode::Patch1,
            PatchCode::Patch2 => SeparatorCode::Patch2,
            PatchCode::Patch3 => SeparatorCode::Patch3,
            PatchCode::Patch4 => SeparatorCode::Patch4,
            PatchCode::Patch6 => SeparatorCode::Patch6,
            PatchCode::PatchT => SeparatorCode::PatchT,
        }
    }
}

/// A patch code found on a page; the bars' box is in analysis pixels, top left origin.
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct PatchFound {
    pub code: SeparatorCode,
    /// The bars run down the page (the sheet lay sideways).
    pub vertical_bars: bool,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub length: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SpineEdge {
    Left,
    Top,
    Right,
    Bottom,
}

impl From<SpineEdge> for PageEdge {
    fn from(e: SpineEdge) -> Self {
        match e {
            SpineEdge::Left => PageEdge::Left,
            SpineEdge::Top => PageEdge::Top,
            SpineEdge::Right => PageEdge::Right,
            SpineEdge::Bottom => PageEdge::Bottom,
        }
    }
}

impl From<PageEdge> for SpineEdge {
    fn from(e: PageEdge) -> Self {
        match e {
            PageEdge::Left => SpineEdge::Left,
            PageEdge::Top => SpineEdge::Top,
            PageEdge::Right => SpineEdge::Right,
            PageEdge::Bottom => SpineEdge::Bottom,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct SpineSoftened {
    pub image: ScanImage,
    pub edge: SpineEdge,
    /// How much the shadow darkened the paper where it was deepest, 0 to 1.
    pub depth: f64,
    pub width_inches: f64,
    pub max_gain: f64,
    pub protected_fraction: f64,
}

#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct GlareFound {
    pub clipped_share: f64,
    pub largest_blob_share: f64,
    pub has_glare: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum AdjustColor {
    Color,
    Grayscale,
    BlackWhite,
}

#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct PageAdjustments {
    #[uniffi(default = false)]
    pub auto_enhance: bool,
    /// -1 to 1.
    #[uniffi(default = 0.0)]
    pub brightness: f64,
    /// 0.25 to 4.
    #[uniffi(default = 1.0)]
    pub contrast: f64,
    /// 0 to 2.
    #[uniffi(default = 1.0)]
    pub saturation: f64,
    /// -2 to 2; positive sharpens, negative softens.
    #[uniffi(default = 0.0)]
    pub sharpness: f64,
    #[uniffi(default = false)]
    pub descreen: bool,
    #[uniffi(default = false)]
    pub restore_faded_colors: bool,
    /// Where black and white cuts, 0 to 1.
    #[uniffi(default = 0.5)]
    pub black_white_threshold: f64,
    #[uniffi(default = false)]
    pub remove_specks: bool,
}

/// A page cut into the two layers of a mixed-raster PDF page.
#[derive(Debug, Clone, uniffi::Record)]
pub struct TextSplitPage {
    /// The ink, one bit a pixel (0 = ink, rows start on a byte), `width` x `height` pixels.
    pub mask: Pixels,
    pub width: u32,
    pub height: u32,
    /// The page without its ink, at about 100 dpi.
    pub background: ScanImage,
}

fn quad(corners: ScanQuad) -> Result<Quad, ScanError> {
    let q: Quad = corners.into();
    if q.0.iter().all(|p| p.x.is_finite() && p.y.is_finite()) {
        Ok(q)
    } else {
        Err(invalid("the corners are not finite"))
    }
}

/// A page the app already holds, kept once so that the calls below do not each copy it across the binding. The checks look at
/// it where it is; the steps that make a new page return it.
#[derive(uniffi::Object)]
pub struct PageScan {
    image: Rgba,
    dpi: u32,
    gray: OnceLock<GrayImage>,
    chroma: OnceLock<GrayImage>,
}

impl PageScan {
    fn analysis(&self) -> &GrayImage {
        self.gray
            .get_or_init(|| GrayImage::from_rgba(&self.image, self.dpi))
    }

    fn chroma(&self) -> &GrayImage {
        self.chroma
            .get_or_init(|| GrayImage::chroma(&self.image, self.dpi))
    }
}

#[uniffi::export]
impl PageScan {
    /// `page` scanned at `dpi` (RGBA, four bytes a pixel).
    #[uniffi::constructor]
    pub fn new(page: ScanImage, dpi: u32) -> Result<Arc<Self>, ScanError> {
        Ok(Arc::new(PageScan {
            image: rgba(page)?,
            dpi: dpi.max(1),
            gray: OnceLock::new(),
            chroma: OnceLock::new(),
        }))
    }

    /// The page cleaned up as `mode` says (the lighting evened out, the paper white, the print black).
    pub fn enhance(
        &self,
        mode: EnhanceKind,
        options: EnhanceOptions,
    ) -> Result<EnhancedPage, ScanError> {
        if !options.threshold.is_finite() {
            return Err(invalid("the threshold is not a number"));
        }
        let done = enhance_page(&self.image, mode.into(), options.threshold);
        Ok(EnhancedPage {
            image: image(done.image),
            applied: done.mode.into(),
        })
    }

    /// The page at `corners` (clockwise from the top left, in this page's pixels) made upright at exactly `width` x `height`;
    /// `None` for an outline that is not convex or a size out of range.
    pub fn warp(
        &self,
        corners: ScanQuad,
        width: u32,
        height: u32,
    ) -> Result<Option<ScanImage>, ScanError> {
        let q = quad(corners)?;
        let (w, h) = (width as usize, height as usize);
        if w.checked_mul(h).is_none_or(|n| n > MAX_WARP_PIXELS) {
            return Ok(None);
        }
        Ok(warp::warp(&self.image, &q, w, h, &WarpOptions::default()).map(image))
    }

    /// Whether the page is blank, and how much is on it.
    pub fn analyze_blank(&self, options: BlankOptions) -> Result<BlankReading, ScanError> {
        if !options.margin_inches.is_finite() {
            return Err(invalid("the margin is not a number"));
        }
        let r = blank_page::analyze(
            self.analysis(),
            Some(self.chroma()),
            &blank_page::Options {
                sensitivity: match options.sensitivity {
                    BlankSensitivity::Low => Sensitivity::Low,
                    BlankSensitivity::Medium => Sensitivity::Medium,
                    BlankSensitivity::High => Sensitivity::High,
                },
                margin_inches: options.margin_inches,
            },
        );
        Ok(BlankReading {
            ink_coverage: r.ink_coverage,
            ink_components: r.ink_components as u32,
            has_large_dark_area: r.has_large_dark_area,
            is_blank: r.is_blank,
        })
    }

    /// The separator code printed on the page, if there is one.
    pub fn detect_patch_code(&self) -> Result<Option<PatchFound>, ScanError> {
        Ok(patch_code::detect(self.analysis()).map(|h| PatchFound {
            code: h.code.into(),
            vertical_bars: h.vertical_bars,
            x: h.bounds.x as u32,
            y: h.bounds.y as u32,
            width: h.bounds.width as u32,
            height: h.bounds.height as u32,
            length: h.length as u32,
        }))
    }

    /// The page with the shadow along `edge` softened; `None` when there is no shadow to soften.
    pub fn soften_spine_shadow(&self, edge: SpineEdge) -> Result<Option<SpineSoftened>, ScanError> {
        let Some(model) = spine_shadow::estimate(self.analysis(), edge.into()) else {
            return Ok(None);
        };
        let r = model.result;
        Ok(Some(SpineSoftened {
            image: image(spine_shadow::apply(&self.image, &model)),
            edge: r.edge.into(),
            depth: r.depth,
            width_inches: r.width_inches,
            max_gain: r.max_gain,
            protected_fraction: r.protected_fraction,
        }))
    }

    /// The glare inside `region` (this page's pixels; `None`: the whole page).
    pub fn measure_glare(&self, region: Option<ScanQuad>) -> Result<GlareFound, ScanError> {
        let region = region.map(quad).transpose()?;
        let r = glare_measure(&self.image, region.as_ref());
        Ok(GlareFound {
            clipped_share: r.clipped_share,
            largest_blob_share: r.largest_blob_share,
            has_glare: r.has_glare(),
        })
    }

    /// A book page photographed open, drawn flat; `None` when its edges are not found or are straight.
    pub fn flatten(&self) -> Result<Option<ScanImage>, ScanError> {
        Ok(page_flatten::flatten(&self.image).map(image))
    }

    /// The fingers at the page's margins painted with paper; `None` when there are none.
    pub fn fill_fingers(&self) -> Result<Option<ScanImage>, ScanError> {
        Ok(page_flatten::fill_fingers(&self.image, self.dpi as f64).map(image))
    }

    /// The page cut into a one-bit text mask at its own resolution and a color background at about 100 dpi with the ink filled in
    /// from the paper around it.
    pub fn split_text(&self) -> Result<TextSplitPage, ScanError> {
        if self.image.width.saturating_mul(self.image.height) > MAX_SPLIT_PIXELS {
            return Err(invalid("the page is too large to split"));
        }
        let split = text_split::split(&self.image, self.dpi)
            .ok_or_else(|| invalid("the page has no paper to split"))?;
        Ok(TextSplitPage {
            mask: split.mask.into(),
            width: split.width as u32,
            height: split.height as u32,
            background: image(split.background),
        })
    }

    /// The page with `adjustments` applied and then `color`; `None` when nothing is asked for.
    pub fn adjust(
        &self,
        adjustments: PageAdjustments,
        color: AdjustColor,
    ) -> Result<Option<ScanImage>, ScanError> {
        let numbers = [
            adjustments.brightness,
            adjustments.contrast,
            adjustments.saturation,
            adjustments.sharpness,
            adjustments.black_white_threshold,
        ];
        if numbers.iter().any(|v| !v.is_finite()) {
            return Err(invalid("an adjustment is not a number"));
        }
        if adjustments.descreen && self.dpi > adjust::MAX_DESCREEN_DPI {
            return Err(invalid("the page is too fine to descreen"));
        }
        let settings = Adjustments {
            auto_enhance: adjustments.auto_enhance,
            brightness: adjustments.brightness,
            contrast: adjustments.contrast,
            saturation: adjustments.saturation,
            sharpness: adjustments.sharpness,
            descreen: adjustments.descreen,
            restore_faded_colors: adjustments.restore_faded_colors,
            black_white_threshold: adjustments.black_white_threshold,
            remove_specks: adjustments.remove_specks,
        };
        let mode = match color {
            AdjustColor::Color => ColorMode::Color,
            AdjustColor::Grayscale => ColorMode::Grayscale,
            AdjustColor::BlackWhite => ColorMode::BlackWhite,
        };
        Ok(adjust::apply(&settings, &self.image, mode, self.dpi).map(image))
    }
}

/// The edge of a page cut from a spread that ran along the spine, turned with the page by the book's rotation (clockwise
/// quarter turns). `part` is 0 for the first page of the cut and 1 for the second; `None` for a page not cut from a spread, or
/// a whole one, or a spread with no gutter.
#[uniffi::export]
pub fn spine_gutter_edge(
    part: Option<u8>,
    gutter: Option<BookAxis>,
    rotation_quarter_turns: i32,
) -> Result<Option<SpineEdge>, ScanError> {
    let (Some(part), Some(axis)) = (part, gutter) else {
        return Ok(None);
    };
    let edge = match (axis, part == 0) {
        (BookAxis::Vertical, true) => PageEdge::Right,
        (BookAxis::Vertical, false) => PageEdge::Left,
        (BookAxis::Horizontal, true) => PageEdge::Bottom,
        (BookAxis::Horizontal, false) => PageEdge::Top,
    };
    Ok(Some(edge.turned(rotation_quarter_turns).into()))
}
