use crate::geometry::Point;
use crate::photo_detector::{self, Options, extract_photo};
use crate::region::PhotoRegion;
use crate::resample::resized;
use lazy_image::Rgba;

// The ID card task: finding the card on a flatbed scan among what the photo detector finds, laying the sides out on a page at their
// real size (ID-1 is 85.60 x 53.98 mm) and composing that page. Lazy Scan's IdCardDetector, IdCardLayout and IdCardComposer.

/// Long side of an ID-1 card: 85.60 mm.
pub const CARD_LONG_SIDE_INCHES: f64 = 3.370;
/// Short side of an ID-1 card: 53.98 mm.
pub const CARD_SHORT_SIDE_INCHES: f64 = 2.125;
/// Long side over short side of an ID-1 card (1.586).
pub const CARD_ASPECT: f64 = CARD_LONG_SIDE_INCHES / CARD_SHORT_SIDE_INCHES;
/// A card-sized region's long side is at least this long...
pub const MIN_LONG_SIDE_INCHES: f64 = 2.5;
/// ...and at most this long (a passport page fits).
pub const MAX_LONG_SIDE_INCHES: f64 = 6.0;
/// Smaller things on the glass are ignored.
pub const MIN_SIDE_INCHES: f64 = 1.5;
/// The largest regions considered.
pub const MAX_REGIONS: usize = 4;

/// The front's top edge is this far below the top of the page.
pub const TOP_MARGIN_INCHES: f64 = 1.0;
/// Space between the front and the back.
pub const GAP_INCHES: f64 = 0.5;
/// Nothing comes closer to the paper's edges than this.
pub const EDGE_MARGIN_INCHES: f64 = 0.25;

/// The highest resolution the page is composed and saved at: a Letter page at 600 dpi is already 5100 x 6600 pixels.
pub const MAX_PAGE_DPI: u32 = 600;
/// The most pixels a composed page may have: Letter and A4 at MAX_PAGE_DPI are about 34 million.
const MAX_CANVAS_PIXELS: u64 = 60_000_000;
/// The longest side of the paper a page is composed for, in inches.
pub const MAX_PAPER_INCHES: f64 = 20.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

impl Size {
    pub fn new(width: f64, height: f64) -> Self {
        Size { width, height }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// A scan a side of an ID card was found on: its resolution, its size in pixels and the part of the glass it covers (the
/// selection, 0 to 1 of the glass; `None` for the whole glass).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScanArea {
    pub dpi: u32,
    pub pixel_size: Size,
    pub selection: Option<Rect>,
}

/// How the card was found on a scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickKind {
    /// A region the size and shape of a card.
    Card,
    /// Nothing card-sized: the largest region found.
    LargestRegion,
    /// Nothing card-sized on the back: the place of the front, the card turned over where it lay.
    FrontPlace,
    /// Nothing found: the whole scan, to be cropped by hand.
    WholeScan,
}

/// Where the card is on a scan, and how sure that is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pick {
    pub region: PhotoRegion,
    pub kind: PickKind,
}

impl Pick {
    /// Nothing was found: the crop has to be fixed by hand.
    pub fn needs_manual_crop(&self) -> bool {
        self.kind == PickKind::WholeScan
    }
}

/// How the detector is run on a card scan.
pub fn detection_options() -> Options {
    Options {
        min_photo_side_inches: MIN_SIDE_INCHES,
        max_photo_count: MAX_REGIONS,
        edge_inset_pixels: 0,
    }
}

/// The region's long side, in inches.
pub fn long_side_inches(region: &PhotoRegion, dpi: u32) -> f64 {
    region.width.max(region.height) / dpi.max(1) as f64
}

/// How far a region is from a card: |aspect - 1.586| / 1.586 + |long side - 3.370 in| / 3.370 (0 for an exact card; lower is closer).
pub fn score(region: &PhotoRegion, dpi: u32) -> f64 {
    let long = region.width.max(region.height);
    let short = region.width.min(region.height);
    if short <= 0.0 {
        return f64::MAX;
    }
    let long_inches = long / dpi.max(1) as f64;
    (long / short - CARD_ASPECT).abs() / CARD_ASPECT
        + (long_inches - CARD_LONG_SIDE_INCHES).abs() / CARD_LONG_SIDE_INCHES
}

/// The region's long side is between MIN_LONG_SIDE_INCHES and MAX_LONG_SIDE_INCHES.
pub fn qualifies(region: &PhotoRegion, dpi: u32) -> bool {
    let long = long_side_inches(region, dpi);
    (MIN_LONG_SIDE_INCHES..=MAX_LONG_SIDE_INCHES).contains(&long)
}

/// The card among `regions` (full-resolution pixels of a scan `image_size` large at `dpi`): the qualifying region with the lowest
/// `score` (the first of equals). When none qualifies: the `fallback` when given (the front's place, for the back of a card turned
/// over where it lay), else the largest region; with no regions either, the whole scan.
pub fn pick_card(
    regions: &[PhotoRegion],
    dpi: u32,
    image_size: Size,
    fallback: Option<PhotoRegion>,
) -> Pick {
    let mut best: Option<&PhotoRegion> = None;
    let mut best_score = f64::MAX;
    for region in regions.iter().filter(|r| qualifies(r, dpi)) {
        let s = score(region, dpi);
        if s < best_score {
            best = Some(region);
            best_score = s;
        }
    }
    if let Some(region) = best {
        return Pick {
            region: *region,
            kind: PickKind::Card,
        };
    }
    if let Some(region) = fallback {
        return Pick {
            region,
            kind: PickKind::FrontPlace,
        };
    }
    let mut largest: Option<&PhotoRegion> = None;
    for region in regions {
        if largest.is_none_or(|l| region.width * region.height > l.width * l.height) {
            largest = Some(region);
        }
    }
    match largest {
        Some(region) => Pick {
            region: *region,
            kind: PickKind::LargestRegion,
        },
        None => Pick {
            region: whole_scan(image_size),
            kind: PickKind::WholeScan,
        },
    }
}

/// The whole scan as a region.
pub fn whole_scan(image_size: Size) -> PhotoRegion {
    PhotoRegion::new(
        Point::new(image_size.width / 2.0, image_size.height / 2.0),
        image_size.width,
        image_size.height,
        0.0,
    )
}

/// Where a card lies after being turned over where it lay: the same place and size, its tilt mirrored.
pub fn flipped_in_place(region: &PhotoRegion) -> PhotoRegion {
    let angle = if region.angle_degrees == 0.0 {
        0.0
    } else {
        -region.angle_degrees
    };
    PhotoRegion::new(region.center, region.width, region.height, angle)
}

/// The front's place on the back's scan, for a back that does not stand out (the card turned over where it lay): `flipped_in_place`,
/// moved to the back's resolution. `None` when the two scans do not cover the same part of the glass (another selection, or sizes
/// that differ once the resolution is allowed for).
pub fn front_place_on_back(
    front_region: &PhotoRegion,
    front: &ScanArea,
    back: &ScanArea,
) -> Option<PhotoRegion> {
    if front.dpi == 0 || back.dpi == 0 || front.selection != back.selection {
        return None;
    }
    let scale = back.dpi as f64 / front.dpi as f64;
    if !same_length(front.pixel_size.width * scale, back.pixel_size.width)
        || !same_length(front.pixel_size.height * scale, back.pixel_size.height)
    {
        return None;
    }
    let flipped = flipped_in_place(front_region);
    Some(PhotoRegion::new(
        Point::new(flipped.center.x * scale, flipped.center.y * scale),
        flipped.width * scale,
        flipped.height * scale,
        flipped.angle_degrees,
    ))
}

/// Two lengths in pixels agree but for a scanner's rounding: within 2 pixels or 1 %.
fn same_length(expected: f64, actual: f64) -> bool {
    (expected - actual).abs() <= 2.0_f64.max(0.01 * actual.abs())
}

/// The card on a scan: the photo detector's regions, then `pick_card`.
pub fn detect(image: &Rgba, dpi: u32, fallback: Option<PhotoRegion>) -> Pick {
    let regions = photo_detector::detect_regions(image, dpi, &detection_options());
    pick_card(
        &regions,
        dpi,
        Size::new(image.width as f64, image.height as f64),
        fallback,
    )
}

/// The card cut out of the scan and turned straight; the scan itself when that fails.
pub fn extract(image: &Rgba, pick: &Pick) -> Rgba {
    extract_photo(image, &pick.region, true).unwrap_or_else(|| image.clone())
}

/// Where the sides go on the page, in inches from the top-left corner. `scale` is 1 at real size, below 1 when the sides were made
/// smaller to fit the page; `back_on_own_page` says the back lies on a second page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub front: Rect,
    pub back: Option<Rect>,
    pub scale: f64,
    pub back_on_own_page: bool,
}

impl Layout {
    /// The sides were made smaller to fit: the copy is not at real size.
    pub fn scaled_to_fit(&self) -> bool {
        self.scale < 1.0
    }
}

/// One side is landscape and the other portrait (as they lie now): the back is a quarter turn off. A square side matches either.
pub fn back_needs_turn(front: Size, back: Size) -> bool {
    (front.width > front.height && back.height > back.width)
        || (front.height > front.width && back.width > back.height)
}

/// The places of a front `front` and back `back` (inches) on `paper`: centred across, the front 1 in from the top, the back 0.5 in
/// under it, both at real size. When they would not fit one under the other, the back goes on a page of its own, also 1 in from the
/// top. Only a side that does not fit a page alone is made smaller, both by the same factor.
pub fn place(front: Size, back: Option<Size>, paper: Size) -> Layout {
    let back_width = back.map_or(0.0, |b| b.width);
    let back_height = back.map_or(0.0, |b| b.height);
    let widest = front.width.max(back_width);
    let stacked = front.height + back_height;
    let available_width = paper.width - 2.0 * EDGE_MARGIN_INCHES;
    let single_height = paper.height - EDGE_MARGIN_INCHES - TOP_MARGIN_INCHES;
    let mut scale = 1.0;
    if widest > 0.0 && widest > available_width {
        scale = available_width / widest;
    }
    let back_on_own_page = back.is_some() && stacked * scale > single_height - GAP_INCHES;
    let tallest = front.height.max(back_height);
    if tallest > 0.0 && tallest * scale > single_height {
        scale = single_height / tallest;
    }
    scale = scale.max(0.01);

    let (front_width, front_height) = (front.width * scale, front.height * scale);
    let front_rect = Rect {
        x: (paper.width - front_width) / 2.0,
        y: TOP_MARGIN_INCHES,
        width: front_width,
        height: front_height,
    };
    let back_rect = back.map(|b| {
        let (w, h) = (b.width * scale, b.height * scale);
        let y = if back_on_own_page {
            TOP_MARGIN_INCHES
        } else {
            TOP_MARGIN_INCHES + front_height + GAP_INCHES
        };
        Rect {
            x: (paper.width - w) / 2.0,
            y,
            width: w,
            height: h,
        }
    });
    Layout {
        front: front_rect,
        back: back_rect,
        scale,
        back_on_own_page,
    }
}

/// One side of a card as cut out of its scan, at the resolution it was scanned at.
#[derive(Clone, Debug)]
pub struct Side {
    pub image: Rgba,
    pub dpi: u32,
}

impl Side {
    /// Its size on paper, in inches.
    pub fn inches(&self) -> Size {
        let dpi = self.dpi.max(1) as f64;
        Size::new(
            self.image.width as f64 / dpi,
            self.image.height as f64 / dpi,
        )
    }

    fn is_whole(&self) -> bool {
        self.image.width > 0
            && self.image.height > 0
            && self.image.data.len()
                >= self
                    .image
                    .width
                    .saturating_mul(self.image.height)
                    .saturating_mul(4)
    }
}

/// How a side was scanned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorMode {
    Color,
    Grayscale,
    BlackWhite,
}

/// The resolution of the page for sides scanned at `side_dpi`: theirs, at most MAX_PAGE_DPI.
pub fn page_dpi(side_dpi: u32) -> u32 {
    side_dpi.clamp(1, MAX_PAGE_DPI)
}

/// The color mode of the page for sides scanned in `front` and `back` (`None`: no back), which is what the page's pixels are: the
/// sides' mode when they agree, color when either is color, else grayscale (black and white beside gray).
pub fn page_color_mode(front: ColorMode, back: Option<ColorMode>) -> ColorMode {
    match back {
        None => front,
        Some(b) if b == front => front,
        Some(b) if front == ColorMode::Color || b == ColorMode::Color => ColorMode::Color,
        Some(_) => ColorMode::Grayscale,
    }
}

fn pixels(inches: f64, dpi: u32) -> i64 {
    (inches * dpi as f64).round() as i64
}

/// The page in pixels: round(paper x dpi), for example 2550 x 3300 for Letter at 300 dpi.
pub fn canvas_size(paper_inches: Size, dpi: u32) -> (usize, usize) {
    (
        pixels(paper_inches.width, dpi).max(1) as usize,
        pixels(paper_inches.height, dpi).max(1) as usize,
    )
}

/// The pages at `dpi`: white, `paper_inches` large, with each side copied into its place; one page, or two when the back goes on a
/// page of its own. A side is resampled only when its place in pixels differs from its own size (another resolution, or made smaller
/// to fit). Saved with `dpi`, a page is exactly the paper size, so the sides print at real size. `None` when a side's pixels do not
/// match its size, the paper is not a size, or the page would be unreasonably large.
pub fn compose(
    front: &Side,
    back: Option<&Side>,
    dpi: u32,
    paper_inches: Size,
) -> Option<Vec<Rgba>> {
    if !front.is_whole()
        || back.is_some_and(|b| !b.is_whole())
        || !(paper_inches.width.is_finite() && paper_inches.height.is_finite())
        || paper_inches.width <= 0.0
        || paper_inches.height <= 0.0
        || paper_inches.width > MAX_PAPER_INCHES
        || paper_inches.height > MAX_PAPER_INCHES
    {
        return None;
    }
    let (width, height) = canvas_size(paper_inches, dpi);
    if (width as u64).saturating_mul(height as u64) > MAX_CANVAS_PIXELS {
        return None;
    }
    let layout = place(front.inches(), back.map(Side::inches), paper_inches);
    let mut first = Rgba::filled(width, height, 255, 255, 255);
    copy(&front.image, &layout.front, dpi, &mut first)?;
    let (Some(back), Some(back_rect)) = (back, layout.back) else {
        return Some(vec![first]);
    };
    if layout.back_on_own_page {
        let mut second = Rgba::filled(width, height, 255, 255, 255);
        copy(&back.image, &back_rect, dpi, &mut second)?;
        return Some(vec![first, second]);
    }
    copy(&back.image, &back_rect, dpi, &mut first)?;
    Some(vec![first])
}

/// The pages of `compose` for the review: side by side on one gray sheet when there are two, so both sides show.
pub fn compose_preview(
    front: &Side,
    back: Option<&Side>,
    dpi: u32,
    paper_inches: Size,
) -> Option<Rgba> {
    // the sheet holds two pages and a gap, so it is counted against the same limit as a page, twice over
    let (width, height) = canvas_size(paper_inches, dpi);
    let gap = pixels(EDGE_MARGIN_INCHES, dpi).max(1) as u64;
    let sheet = (2 * width as u64 + gap).saturating_mul(height as u64);
    if sheet > 2 * MAX_CANVAS_PIXELS {
        return None;
    }
    let pages = compose(front, back, dpi, paper_inches)?;
    if pages.len() == 1 {
        return pages.into_iter().next();
    }
    let gap = pixels(EDGE_MARGIN_INCHES, dpi).max(1) as usize;
    let width = pages[0].width + gap + pages[1].width;
    let mut sheet = Rgba::filled(width, pages[0].height, 200, 200, 200);
    for (i, page) in pages.iter().enumerate() {
        let x0 = if i == 0 { 0 } else { pages[0].width + gap };
        for y in 0..page.height {
            let from = y * page.width * 4;
            let to = (y * width + x0) * 4;
            sheet.data[to..to + page.width * 4]
                .copy_from_slice(&page.data[from..from + page.width * 4]);
        }
    }
    Some(sheet)
}

/// The name of a side's own file next to the page's: "ID card 2026-10-19 front".
pub fn side_file_base(base_name: &str, front: bool) -> String {
    format!("{base_name} {}", if front { "front" } else { "back" })
}

/// The name of the second page's file: "ID card 2026-10-19 page 2". Not " 2", which is what a taken name gets.
pub fn page_file_base(base_name: &str) -> String {
    format!("{base_name} page 2")
}

fn copy(side: &Rgba, rect: &Rect, dpi: u32, canvas: &mut Rgba) -> Option<()> {
    let x0 = pixels(rect.x, dpi);
    let y0 = pixels(rect.y, dpi);
    let w = pixels(rect.width, dpi).max(1) as usize;
    let h = pixels(rect.height, dpi).max(1) as usize;
    let scaled;
    let source = if w == side.width && h == side.height {
        side
    } else {
        scaled = resized(side, w, h)?;
        &scaled
    };
    let left = x0.max(0);
    let right = (canvas.width as i64).min(x0 + w as i64);
    if right <= left {
        return Some(());
    }
    let count = (right - left) as usize * 4;
    for y in 0..h {
        let cy = y0 + y as i64;
        if cy < 0 || cy >= canvas.height as i64 {
            continue;
        }
        let from = (y * w + (left - x0) as usize) * 4;
        let to = (cy as usize * canvas.width + left as usize) * 4;
        canvas.data[to..to + count].copy_from_slice(&source.data[from..from + count]);
    }
    Some(())
}
