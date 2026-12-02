use crate::background::{BackgroundMap, percentile};
use crate::blank_page::{BACKGROUND_PERCENTILE, DARK_AREA_DROP, TILE_INCHES};
use crate::geometry::Point;
use crate::gray_image::{ANALYSIS_DPI, GrayImage};
use crate::mask_ops::{MaskComponent, connected_components, dilate, erode};
use crate::photo_detector::refine_region;
use crate::region::{PhotoRegion, convex_hull, min_area_rect};
use crate::resample::{cropped, extract_rotated};
use lazy_image::Rgba;

// Crop to the sheet and straighten it: Lazy Scan's DocumentGeometry, with the same constants and steps. It works on the page's
// gray copy at the analysis resolution, so the pixel constants are 100 dpi sizes.

/// The outer ring whose median is the scanner's background, as a share of the short side...
pub const BORDER_RING_FRACTION: f64 = 0.02;
/// ...and at most this many inches.
pub const BORDER_RING_INCHES: f64 = 0.03;
/// The outermost band, in inches, that a turn in place may cut off whatever it holds.
pub const SCAN_EDGE_INCHES: f64 = 0.02;
/// A pixel belongs to something on the glass when it differs from the background by more than this (0 to 1).
pub const PAGE_CONTRAST: f64 = 0.045;
/// On a textured backdrop a pixel must differ by this many times the ring's median absolute deviation.
pub const BACKDROP_SPREAD: f64 = 3.7;
pub const CLOSE_RADIUS: usize = 3;
pub const OPEN_RADIUS: usize = 2;
pub const MIN_PAGE_AREA_FRACTION: f64 = 0.15;
pub const MAX_PAGE_AREA_FRACTION: f64 = 0.99;
pub const MAX_BORDER_CONTACT: f64 = 0.1;
pub const MIN_PAGE_FILL: f64 = 0.9;
pub const MAX_PAGE_ASPECT: f64 = 5.0;
pub const MIN_OUTSIDE_MARK_PIXELS: f64 = 6.0;
pub const MAX_OPPOSITE_DISTANCE: f64 = 75.0;
pub const MAX_OUTSIDE_MARKS: usize = 8;
pub const MAX_OUTSIDE_OBJECT_FRACTION: f64 = 0.02;
pub const INK_CONTRAST: f64 = 0.30;
pub const MAX_GLYPH_SIDE: f64 = 60.0;
pub const MIN_GLYPH_PIXELS: f64 = 3.0;
pub const MAX_INK_POINTS: usize = 150_000;
pub const MIN_INK_POINTS: usize = 2000;
pub const MAX_TEXT_SKEW_DEGREES: f64 = 7.0;
pub const COARSE_STEP_DEGREES: f64 = 0.5;
pub const FINE_STEP_DEGREES: f64 = 0.05;
pub const MIN_CONFIDENCE: f64 = 0.15;
pub const AXIS_MARGIN: f64 = 1.25;
pub const MIN_CORRECTION_DEGREES: f64 = 0.2;
pub const MAX_PAGE_ANGLE_DEGREES: f64 = 15.0;
pub const MAX_LOST_CONTENT_PIXELS: f64 = 4.0;
pub const REFINE_TOLERANCE: f64 = 4.0;
pub const EDGE_TRIM_INCHES: f64 = 0.04;
pub const EDGE_TRIM_DROP: f64 = 0.03;

/// The most pixels the analyses walk; a larger gray image is left as it is (the apps work at 100 dpi, so this is far above any page).
const MAX_ANALYSIS_PIXELS: usize = 64_000_000;

/// The most pixels of a full-resolution scan `correct` takes: above a 1200 dpi A3 page (278 million).
const MAX_SCAN_PIXELS: usize = 400_000_000;

/// Which way the lines of text run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAxis {
    Unknown,
    Horizontal,
    Vertical,
}

/// What the lines of text say about how the page lies. `skew_degrees` is clockwise positive: turning the page back by it
/// straightens the lines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextLayout {
    pub axis: TextAxis,
    pub skew_degrees: f64,
    pub confidence: f64,
    pub ink_points: usize,
}

impl TextLayout {
    pub const NOTHING: TextLayout = TextLayout {
        axis: TextAxis::Unknown,
        skew_degrees: 0.0,
        confidence: 0.0,
        ink_points: 0,
    };

    /// A direction, enough ink and a clear best angle.
    pub fn is_confident(&self) -> bool {
        self.axis != TextAxis::Unknown
            && self.ink_points >= MIN_INK_POINTS
            && self.confidence >= MIN_CONFIDENCE
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeometryBasis {
    PageEdges,
    TextLines,
    Perspective,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeometryAction {
    /// The sheet is cut out and turned upright.
    CropStraightened,
    /// The sheet is cut out along the rectangle around it, not turned.
    CropBox,
    /// The whole scan is turned about its center, on a canvas big enough to lose nothing.
    Rotate,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageGeometry {
    pub cropped: bool,
    pub angle_degrees: f64,
    pub basis: GeometryBasis,
}

impl PageGeometry {
    pub fn straightened(&self) -> bool {
        self.angle_degrees != 0.0
    }
}

/// What crop and straighten would do to a page, worked out on its analysis image.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeometryPlan {
    pub action: GeometryAction,
    pub angle_degrees: f64,
    pub basis: GeometryBasis,
    /// The sheet found, in analysis pixels; `None` when the angle comes from the text alone.
    pub page: Option<PhotoRegion>,
    /// For `Rotate`: the size of the turned scan in analysis pixels. Otherwise the size of the cut.
    pub canvas: (f64, f64),
    pub text: Option<TextLayout>,
}

impl GeometryPlan {
    pub fn geometry(&self) -> PageGeometry {
        PageGeometry {
            cropped: self.action != GeometryAction::Rotate,
            angle_degrees: self.angle_degrees,
            basis: self.basis,
        }
    }
}

#[derive(Clone, Debug)]
pub struct GeometryCorrection {
    pub image: Rgba,
    pub geometry: PageGeometry,
    pub plan: GeometryPlan,
    /// The area of the scan taken, in its pixels.
    pub region: PhotoRegion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageRejection {
    None,
    NothingFound,
    TooSmall,
    FillsScan,
    NotRectangular,
    TextAround,
    OtherObjects,
}

#[derive(Clone, Debug)]
pub struct PageSearch {
    pub page: Option<PhotoRegion>,
    pub rejection: PageRejection,
    pub candidate: Option<PhotoRegion>,
    pub area_fraction: f64,
    pub fill: f64,
    pub outside_marks: usize,
    /// More than MAX_BORDER_CONTACT of the region's outline is the scan's own edge.
    pub touches_border: bool,
    pub hull: Vec<Point>,
}

impl PageSearch {
    fn nothing() -> Self {
        PageSearch {
            page: None,
            rejection: PageRejection::NothingFound,
            candidate: None,
            area_fraction: 0.0,
            fill: 0.0,
            outside_marks: 0,
            touches_border: false,
            hull: Vec::new(),
        }
    }
}

/// The limits a sheet is held to when it is looked for; the default is the constants above.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageSearchOptions {
    pub page_contrast: f64,
    pub min_page_area_fraction: f64,
    pub max_page_area_fraction: f64,
    pub min_page_fill: f64,
    pub max_page_aspect: f64,
}

impl Default for PageSearchOptions {
    fn default() -> Self {
        PageSearchOptions {
            page_contrast: PAGE_CONTRAST,
            min_page_area_fraction: MIN_PAGE_AREA_FRACTION,
            max_page_area_fraction: MAX_PAGE_AREA_FRACTION,
            min_page_fill: MIN_PAGE_FILL,
            max_page_aspect: MAX_PAGE_ASPECT,
        }
    }
}

/// C#'s Math.Floor(x + 0.5), which is how the apps round sizes.
fn half_up(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

fn dpi_of(gray: &GrayImage) -> f64 {
    if gray.dpi > 0.0 {
        gray.dpi
    } else {
        ANALYSIS_DPI as f64
    }
}

fn too_big(w: usize, h: usize) -> bool {
    w.checked_mul(h).is_none_or(|n| n > MAX_ANALYSIS_PIXELS)
}

/// `image`, scanned at `dpi`, cropped to the sheet and straightened; `None` when the page stays as it is (nothing asked, nothing
/// found, or not sure).
pub fn correct(image: &Rgba, dpi: u32, crop: bool, straighten: bool) -> Option<GeometryCorrection> {
    if (!crop && !straighten)
        || image.width == 0
        || image.height == 0
        || image
            .width
            .checked_mul(image.height)
            .is_none_or(|n| n > MAX_SCAN_PIXELS)
    {
        return None;
    }
    let gray = GrayImage::from_rgba(image, dpi);
    let plan = plan(&gray, crop, straighten)?;
    let scale = if gray.scale > 0.0 { gray.scale } else { 1.0 };
    let fill = border_color(image, dpi);
    if plan.action == GeometryAction::Rotate {
        let region = PhotoRegion::new(
            Point::new(image.width as f64 / 2.0, image.height as f64 / 2.0),
            (image.width as f64).max((plan.canvas.0 / scale).ceil()),
            (image.height as f64).max((plan.canvas.1 / scale).ceil()),
            plan.angle_degrees,
        );
        let turned = extract_rotated(
            image,
            region.center,
            region.width,
            region.height,
            region.angle_degrees,
            fill,
            false,
        )?;
        return Some(GeometryCorrection {
            image: turned,
            geometry: plan.geometry(),
            plan,
            region,
        });
    }
    let page = plan.page?;
    let coarse = PhotoRegion::new(
        Point::new(page.center.x / scale, page.center.y / scale),
        page.width / scale,
        page.height / scale,
        page.angle_degrees,
    );
    let background = background_luminance(&gray) as f64 / 255.0;
    let mut region = refined(&coarse, image, background, REFINE_TOLERANCE / scale + 2.0);
    let upright = plan.action == GeometryAction::CropStraightened
        || region.angle_degrees.abs() < MIN_CORRECTION_DEGREES;
    let mut cut = if plan.action == GeometryAction::CropStraightened {
        extract_rotated(
            image,
            region.center,
            region.width,
            region.height,
            region.angle_degrees,
            fill,
            false,
        )?
    } else {
        let (x, y, w, h) = region.bounding_box();
        cropped(image, x, y, w, h)?
    };
    // The sheet's edges lie along the cut: trim the shadow or backdrop left along them.
    if upright {
        let (left, top, right, bottom) = edge_insets(&cut, dpi);
        if left + top + right + bottom > 0 {
            let (w, h) = (
                cut.width.saturating_sub(left + right),
                cut.height.saturating_sub(top + bottom),
            );
            if let Some(trimmed) = cropped(&cut, left as f64, top as f64, w as f64, h as f64) {
                cut = trimmed;
                let a = region.angle_degrees * std::f64::consts::PI / 180.0;
                let (s, c) = a.sin_cos();
                let du = (left as f64 - right as f64) / 2.0;
                let dv = (top as f64 - bottom as f64) / 2.0;
                region = PhotoRegion::new(
                    Point::new(
                        region.center.x + du * c - dv * s,
                        region.center.y + du * s + dv * c,
                    ),
                    region.width - (left + right) as f64,
                    region.height - (top + bottom) as f64,
                    region.angle_degrees,
                );
            }
        }
    }
    Some(GeometryCorrection {
        image: cut,
        geometry: plan.geometry(),
        plan,
        region,
    })
}

/// What to do with the page whose analysis image is `gray`; `None` to leave it. A sheet found on the background is cropped (turned
/// upright when asked and it lies at up to MAX_PAGE_ANGLE_DEGREES, else cut out along its box), or, without cropping, the scan is
/// turned by the sheet's angle. A sheet that runs off the scan has an edge that is the scan's own, so its angle comes from the
/// text. Without a sheet the text lines give the angle.
pub fn plan(gray: &GrayImage, crop: bool, straighten: bool) -> Option<GeometryPlan> {
    if !crop && !straighten {
        return None;
    }
    let search = find_page(gray);
    let mut text: Option<TextLayout> = None;
    let text_skew = |text: &mut Option<TextLayout>| -> Option<f64> {
        let layout = *text.get_or_insert_with(|| estimate_text_layout(gray));
        if !layout.is_confident() {
            return None;
        }
        let skew = layout.skew_degrees;
        (skew.abs() >= MIN_CORRECTION_DEGREES && skew.abs() <= MAX_TEXT_SKEW_DEGREES)
            .then_some(skew)
    };
    if let Some(page) = search.page {
        let mut angle = page.angle_degrees;
        let mut basis = GeometryBasis::PageEdges;
        let mut region = page;
        if search.touches_border {
            angle = 0.0;
            if straighten && let Some(skew) = text_skew(&mut text) {
                angle = skew;
                basis = GeometryBasis::TextLines;
                region = rect_at_angle(&search.hull, skew);
            }
        }
        let turn = straighten
            && angle.abs() <= MAX_PAGE_ANGLE_DEGREES
            && angle.abs() >= MIN_CORRECTION_DEGREES;
        if crop {
            if turn {
                return Some(GeometryPlan {
                    action: GeometryAction::CropStraightened,
                    angle_degrees: angle,
                    basis,
                    page: Some(region),
                    canvas: (region.width, region.height),
                    text,
                });
            }
            let (_, _, w, h) = region.bounding_box();
            return Some(GeometryPlan {
                action: GeometryAction::CropBox,
                angle_degrees: 0.0,
                basis: GeometryBasis::PageEdges,
                page: Some(region),
                canvas: (w, h),
                text,
            });
        }
        if !turn {
            return None;
        }
        return Some(GeometryPlan {
            action: GeometryAction::Rotate,
            angle_degrees: angle,
            basis,
            page: Some(region),
            canvas: safe_canvas(gray, angle),
            text,
        });
    }
    if !straighten {
        return None;
    }
    let skew = text_skew(&mut text)?;
    Some(GeometryPlan {
        action: GeometryAction::Rotate,
        angle_degrees: skew,
        basis: GeometryBasis::TextLines,
        page: None,
        canvas: safe_canvas(gray, skew),
        text,
    })
}

/// The smallest rectangle at `angle_degrees` around `points`.
pub fn rect_at_angle(points: &[Point], angle_degrees: f64) -> PhotoRegion {
    let a = angle_degrees * std::f64::consts::PI / 180.0;
    let (s, c) = a.sin_cos();
    let (mut min_u, mut max_u, mut min_v, mut max_v) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for p in points {
        let u = p.x * c + p.y * s;
        let v = -p.x * s + p.y * c;
        min_u = min_u.min(u);
        max_u = max_u.max(u);
        min_v = min_v.min(v);
        max_v = max_v.max(v);
    }
    if min_u > max_u {
        return PhotoRegion::new(Point::default(), 0.0, 0.0, angle_degrees);
    }
    let (cu, cv) = ((min_u + max_u) / 2.0, (min_v + max_v) / 2.0);
    PhotoRegion::new(
        Point::new(cu * c - cv * s, cu * s + cv * c),
        max_u - min_u,
        max_v - min_v,
        angle_degrees,
    )
}

/// The sheet lying on the scanner's background, in `gray`'s pixels; `None` when there is no clear sheet.
pub fn detect_page(gray: &GrayImage) -> Option<PhotoRegion> {
    find_page(gray).page
}

pub fn find_page(gray: &GrayImage) -> PageSearch {
    find_page_with(gray, &PageSearchOptions::default())
}

/// The search for the sheet held to `options` instead of the constants.
pub fn find_page_with(gray: &GrayImage, options: &PageSearchOptions) -> PageSearch {
    let (w, h) = (gray.width(), gray.height());
    if w < 16 || h < 16 || too_big(w, h) {
        return PageSearch::nothing();
    }
    let k = dpi_of(gray) / ANALYSIS_DPI as f64;

    // 1. The background: the median of the outer ring. 2. What differs from it, after a 3 x 3 median.
    let smooth = median_3x3(gray);
    let (background, limit) = backdrop(&smooth, w, h, gray.dpi, options.page_contrast);
    let content = content_mask(&smooth, background, limit);

    // 3. Close the outline (outside the scan counts as set), fill what the background cannot reach, then cut thin strands.
    let close = half_up(CLOSE_RADIUS as f64 * k).max(1) as usize;
    let open = half_up(OPEN_RADIUS as f64 * k).max(1) as usize;
    let mut mask = erode(&dilate(&content, w, h, close), w, h, close, true);
    mask = fill_holes(&mask, w, h);
    mask = dilate(&erode(&mask, w, h, open, true), w, h, open);

    // 4. The largest region and the smallest rectangle around it.
    let mut largest: Option<MaskComponent> = None;
    for component in connected_components(&mask, w, h) {
        if largest.as_ref().is_none_or(|l| component.area > l.area) {
            largest = Some(component);
        }
    }
    let Some(largest) = largest else {
        return PageSearch::nothing();
    };
    let mut points = Vec::with_capacity(largest.rows.len() * 4);
    for (&y, &(min_x, max_x)) in &largest.rows {
        let (y, x0, x1) = (y as f64, min_x as f64, (max_x + 1) as f64);
        points.extend([
            Point::new(x0, y),
            Point::new(x0, y + 1.0),
            Point::new(x1, y),
            Point::new(x1, y + 1.0),
        ]);
    }
    let hull = convex_hull(&points);
    let rect = min_area_rect(&hull);
    let rect_area = rect.width * rect.height;
    if rect_area <= 0.0 {
        return PageSearch::nothing();
    }
    let region = rect;
    // How much of its outline is the scan's edge.
    let mut on_border = 0usize;
    for (&y, &(min_x, max_x)) in &largest.rows {
        if y == 0 || y == h - 1 {
            on_border += max_x - min_x + 1;
        } else {
            if min_x == 0 {
                on_border += 1;
            }
            if max_x == w - 1 {
                on_border += 1;
            }
        }
    }
    let touches = on_border as f64 > MAX_BORDER_CONTACT * 2.0 * (rect.width + rect.height);

    // 5. A sheet: a sensible size and shape, filling its rectangle.
    let area_fraction = rect_area / (w as f64 * h as f64);
    let fill = largest.area as f64 / rect_area;
    let rejected = |why: PageRejection, marks: usize| PageSearch {
        page: None,
        rejection: why,
        candidate: Some(region),
        area_fraction,
        fill,
        outside_marks: marks,
        touches_border: touches,
        hull: hull.clone(),
    };
    if area_fraction < options.min_page_area_fraction {
        return rejected(PageRejection::TooSmall, 0);
    }
    if area_fraction > options.max_page_area_fraction {
        return rejected(PageRejection::FillsScan, 0);
    }
    if fill < options.min_page_fill {
        return rejected(PageRejection::NotRectangular, 0);
    }
    let aspect = rect.width.max(rect.height) / rect.width.min(rect.height).max(1e-9);
    if aspect > options.max_page_aspect {
        return rejected(PageRejection::NotRectangular, 0);
    }

    // 6. Around it, the background: a few objects at most, not the many small marks of text, nor another sheet or photo.
    let (raw_background, raw_limit) =
        backdrop(&gray.gray.data, w, h, gray.dpi, options.page_contrast);
    let marks = content_mask(&gray.gray.data, raw_background, raw_limit);
    let min_mark = half_up(MIN_OUTSIDE_MARK_PIXELS * k * k).max(1) as usize;
    let near = (MAX_OPPOSITE_DISTANCE * k).round_ties_even() as i64;
    let (outside, largest_outside, opposite) =
        marks_outside(&marks, w, h, &region, 2 * close, min_mark, near);
    if outside > MAX_OUTSIDE_MARKS || opposite {
        return rejected(PageRejection::TextAround, outside);
    }
    if largest_outside as f64 >= MAX_OUTSIDE_OBJECT_FRACTION * rect_area {
        return rejected(PageRejection::OtherObjects, outside);
    }
    PageSearch {
        page: Some(region),
        rejection: PageRejection::None,
        candidate: Some(region),
        area_fraction,
        fill,
        outside_marks: outside,
        touches_border: touches,
        hull,
    }
}

/// The thickness of the outer ring, in pixels, of a w x h image at `dpi`.
pub fn ring_width(w: usize, h: usize, dpi: f64) -> usize {
    half_up((w.min(h) as f64 * BORDER_RING_FRACTION).min(BORDER_RING_INCHES * dpi)).max(1) as usize
}

fn ring_histogram(pixels: &[u8], w: usize, h: usize, ring: usize) -> ([i32; 256], usize) {
    let mut histogram = [0i32; 256];
    let mut count = 0;
    for y in 0..h {
        let edge_row = y < ring || y + ring >= h;
        for x in 0..w {
            if !edge_row && x >= ring && x + ring < w {
                continue;
            }
            histogram[pixels[y * w + x] as usize] += 1;
            count += 1;
        }
    }
    (histogram, count)
}

/// The median of the outer ring of the image, 0 to 255.
pub fn background_luminance(gray: &GrayImage) -> usize {
    let (w, h) = (gray.width(), gray.height());
    let ring = ring_width(w, h, dpi_of(gray));
    let (histogram, count) = ring_histogram(&gray.gray.data, w, h, ring);
    percentile(&histogram, count, 0.5)
}

/// The backdrop's luminance (the ring's median) and how far a pixel must differ from it to stand out: `contrast`, or more on a
/// textured backdrop (BACKDROP_SPREAD times the ring's median absolute deviation).
pub(crate) fn backdrop(pixels: &[u8], w: usize, h: usize, dpi: f64, contrast: f64) -> (usize, f64) {
    let ring = ring_width(w, h, if dpi > 0.0 { dpi } else { ANALYSIS_DPI as f64 });
    let (histogram, count) = ring_histogram(pixels, w, h, ring);
    let median = percentile(&histogram, count, 0.5);
    let mut deviations = [0i32; 256];
    for (v, n) in histogram.iter().enumerate() {
        deviations[v.abs_diff(median)] += n;
    }
    let mad = percentile(&deviations, count, 0.5);
    (median, (contrast * 255.0).max(BACKDROP_SPREAD * mad as f64))
}

/// Each pixel replaced by the median of itself and its 8 neighbours (edges repeated).
pub fn median_3x3(gray: &GrayImage) -> Vec<u8> {
    let (w, h) = (gray.width(), gray.height());
    let src = &gray.gray.data;
    let mut out = vec![0u8; w * h];
    for y in 0..h {
        let (y0, y2) = (y.saturating_sub(1), (y + 1).min(h - 1));
        for x in 0..w {
            let (x0, x2) = (x.saturating_sub(1), (x + 1).min(w - 1));
            let mut window = [
                src[y0 * w + x0],
                src[y0 * w + x],
                src[y0 * w + x2],
                src[y * w + x0],
                src[y * w + x],
                src[y * w + x2],
                src[y2 * w + x0],
                src[y2 * w + x],
                src[y2 * w + x2],
            ];
            window.sort_unstable();
            out[y * w + x] = window[4];
        }
    }
    out
}

fn content_mask(pixels: &[u8], background: usize, limit: f64) -> Vec<u8> {
    pixels
        .iter()
        .map(|&p| (p.abs_diff(background as u8) as f64 > limit) as u8)
        .collect()
}

/// The mask with every clear area the border cannot reach (4-connected) set.
fn fill_holes(mask: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut reached = vec![false; mask.len()];
    let mut stack: Vec<usize> = Vec::new();
    let seed = |i: usize, reached: &mut Vec<bool>, stack: &mut Vec<usize>| {
        if mask[i] == 0 && !reached[i] {
            reached[i] = true;
            stack.push(i);
        }
    };
    for x in 0..w {
        seed(x, &mut reached, &mut stack);
        seed((h - 1) * w + x, &mut reached, &mut stack);
    }
    for y in 0..h {
        seed(y * w, &mut reached, &mut stack);
        seed(y * w + w - 1, &mut reached, &mut stack);
    }
    while let Some(i) = stack.pop() {
        let (x, y) = (i % w, i / w);
        if x > 0 {
            seed(i - 1, &mut reached, &mut stack);
        }
        if x < w - 1 {
            seed(i + 1, &mut reached, &mut stack);
        }
        if y > 0 {
            seed(i - w, &mut reached, &mut stack);
        }
        if y < h - 1 {
            seed(i + w, &mut reached, &mut stack);
        }
    }
    reached.iter().map(|&r| (!r) as u8).collect()
}

/// The marks of at least `min_area` pixels (4-connected) of `content` lying wholly outside `region` grown by `margin`, the area
/// of the largest, and whether there are marks on opposite sides of it within `near` pixels of it.
fn marks_outside(
    content: &[u8],
    w: usize,
    h: usize,
    region: &PhotoRegion,
    margin: usize,
    min_area: usize,
    near: i64,
) -> (usize, usize, bool) {
    let a = region.angle_degrees * std::f64::consts::PI / 180.0;
    let (s, c) = a.sin_cos();
    let hw = region.width / 2.0 + margin as f64;
    let hh = region.height / 2.0 + margin as f64;
    let inside = |x: usize, y: usize| {
        let (dx, dy) = (
            x as f64 + 0.5 - region.center.x,
            y as f64 + 0.5 - region.center.y,
        );
        let u = dx * c + dy * s;
        let v = -dx * s + dy * c;
        u.abs() <= hw && v.abs() <= hh
    };
    let near = near as f64;
    let (mut marks, mut largest) = (0usize, 0usize);
    let (mut above, mut below, mut left, mut right) = (false, false, false, false);
    for component in connected_components(content, w, h) {
        if component.area < min_area {
            continue;
        }
        let touches = component
            .rows
            .iter()
            .any(|(&y, &(a, b))| inside(a, y) || inside(b, y) || inside((a + b) / 2, y));
        if touches {
            continue;
        }
        marks += 1;
        largest = largest.max(component.area);
        let (mut sum_x, mut sum_y) = (0u64, 0u64);
        for (&y, &(a, b)) in &component.rows {
            sum_x += ((a + b) / 2) as u64;
            sum_y += y as u64;
        }
        let rows = component.rows.len() as f64;
        let (dx, dy) = (
            sum_x as f64 / rows + 0.5 - region.center.x,
            sum_y as f64 / rows + 0.5 - region.center.y,
        );
        let u = dx * c + dy * s;
        let v = -dx * s + dy * c;
        above |= v < -hh && v >= -hh - near;
        below |= v > hh && v <= hh + near;
        left |= u < -hw && u >= -hw - near;
        right |= u > hw && u <= hw + near;
    }
    (marks, largest, (above && below) || (left && right))
}

/// `coarse` snapped to the sheet's edges at full resolution, when no edge moves by more than `tolerance` pixels; otherwise `coarse`.
pub fn refined(coarse: &PhotoRegion, image: &Rgba, background: f64, tolerance: f64) -> PhotoRegion {
    let Some(fine) = refine_region(coarse, image, background) else {
        return *coarse;
    };
    let a = coarse.angle_degrees * std::f64::consts::PI / 180.0;
    let (s, c) = a.sin_cos();
    let (dx, dy) = (
        fine.center.x - coarse.center.x,
        fine.center.y - coarse.center.y,
    );
    let du = dx * c + dy * s;
    let dv = -dx * s + dy * c;
    let dw = (fine.width - coarse.width) / 2.0;
    let dh = (fine.height - coarse.height) / 2.0;
    let steady = (du - dw).abs() <= tolerance
        && (du + dw).abs() <= tolerance
        && (dv - dh).abs() <= tolerance
        && (dv + dh).abs() <= tolerance;
    if steady { fine } else { *coarse }
}

fn luma(px: &[u8], i: usize) -> u32 {
    (299 * px[i] as u32 + 587 * px[i + 1] as u32 + 114 * px[i + 2] as u32 + 500) / 1000
}

/// The lines along the edges of `cut` (an upright crop of a sheet scanned at `dpi`) that are darker than the paper just inside:
/// the sheet's shadow on a light lid, or a sliver of a dark backdrop. Returns (left, top, right, bottom).
pub fn edge_insets(cut: &Rgba, dpi: u32) -> (usize, usize, usize, usize) {
    let (w, h) = (cut.width, cut.height);
    let band = half_up(EDGE_TRIM_INCHES * dpi.max(1) as f64).max(1) as usize;
    if w < 4 * band + 4 || h < 4 * band + 4 {
        return (0, 0, 0, 0);
    }
    let px = &cut.data;
    let row = |y: usize| {
        let (x0, x1) = (w / 10, w - w / 10);
        let sum: u64 = (x0..x1).map(|x| luma(px, (y * w + x) * 4) as u64).sum();
        sum as f64 / (x1 - x0) as f64
    };
    let column = |x: usize| {
        let (y0, y1) = (h / 10, h - h / 10);
        let sum: u64 = (y0..y1).map(|y| luma(px, (y * w + x) * 4) as u64).sum();
        sum as f64 / (y1 - y0) as f64
    };
    let trim = |line: &dyn Fn(usize) -> f64| {
        let mut inside: Vec<f64> = (0..band).map(|i| line(band + i)).collect();
        inside.sort_by(|a, b| a.total_cmp(b));
        let limit = inside[band / 2] - EDGE_TRIM_DROP * 255.0;
        let mut t = 0;
        while t < band && line(t) < limit {
            t += 1;
        }
        t
    };
    (
        trim(&|i| column(i)),
        trim(&|i| row(i)),
        trim(&|i| column(w - 1 - i)),
        trim(&|i| row(h - 1 - i)),
    )
}

/// The color of the outer ring (each channel's median) of `image`, scanned at `dpi`, to fill what a turn uncovers.
pub fn border_color(image: &Rgba, dpi: u32) -> [u8; 3] {
    let (w, h) = (image.width, image.height);
    if w == 0 || h == 0 {
        return [255; 3];
    }
    let ring = ring_width(w, h, dpi.max(1) as f64);
    let mut hist = [[0i32; 256]; 3];
    let mut count = 0;
    for y in 0..h {
        let edge_row = y < ring || y + ring >= h;
        for x in 0..w {
            if !edge_row && x >= ring && x + ring < w {
                continue;
            }
            let i = (y * w + x) * 4;
            for (c, hc) in hist.iter_mut().enumerate() {
                hc[image.data[i + c] as usize] += 1;
            }
            count += 1;
        }
    }
    hist.map(|hc| percentile(&hc, count, 0.5) as u8)
}

/// The size of the scan turned by `angle_degrees` about its center: its own size when what turning in place cuts off from its
/// corners is background, otherwise grown until nothing is cut off. In analysis pixels.
pub fn safe_canvas(gray: &GrayImage, angle_degrees: f64) -> (f64, f64) {
    let (w, h) = (gray.width(), gray.height());
    if w == 0 || h == 0 || too_big(w, h) {
        return (w as f64, h as f64);
    }
    let smooth = median_3x3(gray);
    let (background, limit) = backdrop(&smooth, w, h, gray.dpi, PAGE_CONTRAST);
    let a = angle_degrees * std::f64::consts::PI / 180.0;
    let (s, c) = a.sin_cos();
    let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
    let (hw, hh) = (w as f64 / 2.0, h as f64 / 2.0);
    let (mut need_w, mut need_h) = (hw, hh);
    let k = dpi_of(gray) / ANALYSIS_DPI as f64;
    let edge = half_up(SCAN_EDGE_INCHES * k * ANALYSIS_DPI as f64).max(1) as usize;
    let mut lost = 0usize;
    for y in edge..h.saturating_sub(edge) {
        for x in edge..w.saturating_sub(edge) {
            if smooth[y * w + x].abs_diff(background as u8) as f64 <= limit {
                continue;
            }
            let (dx, dy) = (x as f64 + 0.5 - cx, y as f64 + 0.5 - cy);
            let u = (dx * c + dy * s).abs() + 0.5;
            let v = (-dx * s + dy * c).abs() + 0.5;
            if u <= hw && v <= hh {
                continue;
            }
            lost += 1;
            need_w = need_w.max(u);
            need_h = need_h.max(v);
        }
    }
    if lost as i64 <= half_up(MAX_LOST_CONTENT_PIXELS * k * k).max(1) {
        return (w as f64, h as f64);
    }
    ((2.0 * need_w).ceil(), (2.0 * need_h).ceil())
}

/// Which way the text on the page runs and how far it is turned, from projection profiles of its ink: the ink (darker than
/// 1 - INK_CONTRAST of the paper around it), less marks touching the border, dust and pictures, is projected across lines turned by
/// each angle within the skew limit; the sum of squared line counts peaks where the lines of text line up.
pub fn estimate_text_layout(gray: &GrayImage) -> TextLayout {
    let (w, h) = (gray.width(), gray.height());
    if w == 0 || h == 0 || too_big(w, h) {
        return TextLayout::NOTHING;
    }
    let dpi = dpi_of(gray);
    let k = dpi / ANALYSIS_DPI as f64;
    let tile_size = (half_up(TILE_INCHES * dpi).max(4)) as usize;
    let Some(raw) = BackgroundMap::estimate(&gray.gray, tile_size, BACKGROUND_PERCENTILE) else {
        return TextLayout::NOTHING;
    };
    let floor = (raw.median_tile() as i32 - DARK_AREA_DROP).max(0);
    let ink = raw
        .max_smoothed()
        .clamped_below(floor as u8)
        .ink_mask(&gray.gray, INK_CONTRAST);

    // The glyphs: marks that do not touch the border, are not dust and are not pictures.
    let max_side = half_up(MAX_GLYPH_SIDE * k).max(1) as usize;
    let min_pixels = half_up(MIN_GLYPH_PIXELS * k * k).max(1) as usize;
    let (labels, marks) = label_marks(&ink, w, h);
    let mut keep = vec![false; marks.len() + 1];
    let mut total = 0usize;
    for (m, mark) in marks.iter().enumerate() {
        let border =
            mark.min_x == 0 || mark.min_y == 0 || mark.max_x == w - 1 || mark.max_y == h - 1;
        let picture =
            mark.max_x - mark.min_x + 1 > max_side && mark.max_y - mark.min_y + 1 > max_side;
        if border || picture || mark.area < min_pixels {
            continue;
        }
        keep[m + 1] = true;
        total += mark.area;
    }
    if total < MIN_INK_POINTS {
        return TextLayout {
            axis: TextAxis::Unknown,
            skew_degrees: 0.0,
            confidence: 0.0,
            ink_points: total,
        };
    }

    // Evenly picked ink pixels, centered on the image.
    let stride = total.div_ceil(MAX_INK_POINTS);
    let n = total.div_ceil(stride);
    let mut xs = Vec::with_capacity(n);
    let mut ys = Vec::with_capacity(n);
    let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
    let mut seen = 0usize;
    for (i, &label) in labels.iter().enumerate() {
        if xs.len() >= n {
            break;
        }
        if !keep[label as usize] {
            continue;
        }
        if seen.is_multiple_of(stride) {
            xs.push((i % w) as f64 + 0.5 - cx);
            ys.push((i / w) as f64 + 0.5 - cy);
        }
        seen += 1;
    }
    let n = xs.len();
    let offset = (cx * cx + cy * cy).sqrt().ceil() as i64 + 2;
    let mut bins = vec![0i32; (2 * offset + 2) as usize];

    let horizontal = sweep(&xs, &ys, false, &mut bins, offset);
    let vertical = sweep(&xs, &ys, true, &mut bins, offset);
    let (h_sharp, v_sharp) = (horizontal.sharpness, vertical.sharpness);
    let axis = if h_sharp >= AXIS_MARGIN * v_sharp {
        TextAxis::Horizontal
    } else if v_sharp >= AXIS_MARGIN * h_sharp {
        TextAxis::Vertical
    } else {
        TextAxis::Unknown
    };
    let best = if axis == TextAxis::Vertical {
        vertical
    } else {
        horizontal
    };
    let mut confidence = best.confidence;
    // A best angle at the end of the sweep may lie beyond it: not sure.
    if best.coarse_angle.abs() >= MAX_TEXT_SKEW_DEGREES - 1e-9 {
        confidence = 0.0;
    }
    if axis == TextAxis::Unknown {
        return TextLayout {
            axis,
            skew_degrees: 0.0,
            confidence,
            ink_points: n,
        };
    }
    let skew = refine_angle(
        &xs,
        &ys,
        axis == TextAxis::Vertical,
        &mut bins,
        offset,
        best.coarse_angle,
    );
    TextLayout {
        axis,
        skew_degrees: skew,
        confidence,
        ink_points: n,
    }
}

#[derive(Clone, Copy)]
struct Sweep {
    coarse_angle: f64,
    sharpness: f64,
    confidence: f64,
}

/// The coarse sweep for one direction: the best angle, how sharp its profile is against an even spread, and the confidence.
fn sweep(xs: &[f64], ys: &[f64], vertical: bool, bins: &mut [i32], offset: i64) -> Sweep {
    let steps = (MAX_TEXT_SKEW_DEGREES / COARSE_STEP_DEGREES).round_ties_even() as i64;
    let (mut best_score, mut best_angle, mut sum) = (f64::MIN, 0.0, 0.0);
    let mut best_span = 1usize;
    for i in -steps..=steps {
        let angle = i as f64 * COARSE_STEP_DEGREES;
        let (score, span) = score(xs, ys, angle, vertical, bins, offset);
        sum += score;
        if score > best_score {
            best_score = score;
            best_angle = angle;
            best_span = span;
        }
    }
    let n = xs.len() as f64;
    let mean = sum / (2 * steps + 1) as f64;
    Sweep {
        coarse_angle: best_angle,
        sharpness: if n > 0.0 {
            best_score * best_span as f64 / (n * n)
        } else {
            0.0
        },
        confidence: if mean > 0.0 {
            (best_score - mean) / mean
        } else {
            0.0
        },
    }
}

/// The fine sweep around `coarse` (plus and minus one coarse step), then the peak placed between the best fine angle and its
/// neighbours (a parabola through the three scores).
fn refine_angle(
    xs: &[f64],
    ys: &[f64],
    vertical: bool,
    bins: &mut [i32],
    offset: i64,
    coarse: f64,
) -> f64 {
    let steps = (COARSE_STEP_DEGREES / FINE_STEP_DEGREES).round_ties_even() as i64;
    let mut scores = vec![0.0; (2 * steps + 1) as usize];
    let mut best = 0usize;
    for i in -steps..=steps {
        let (s, _) = score(
            xs,
            ys,
            coarse + i as f64 * FINE_STEP_DEGREES,
            vertical,
            bins,
            offset,
        );
        scores[(i + steps) as usize] = s;
        if s > scores[best] {
            best = (i + steps) as usize;
        }
    }
    let mut angle = coarse + (best as i64 - steps) as f64 * FINE_STEP_DEGREES;
    if best > 0 && best < scores.len() - 1 {
        let (left, mid, right) = (scores[best - 1], scores[best], scores[best + 1]);
        let denominator = left - 2.0 * mid + right;
        if denominator < 0.0 {
            let shift = 0.5 * (left - right) / denominator;
            angle += shift.clamp(-0.5, 0.5) * FINE_STEP_DEGREES;
        }
    }
    angle.clamp(-MAX_TEXT_SKEW_DEGREES, MAX_TEXT_SKEW_DEGREES)
}

/// The sum of squared counts of the points projected, at `angle_degrees`, on the page's vertical axis (rows of text) or its
/// horizontal one (columns), in 1-pixel bins; and the number of bins between the first and the last one used.
fn score(
    xs: &[f64],
    ys: &[f64],
    angle_degrees: f64,
    vertical: bool,
    bins: &mut [i32],
    offset: i64,
) -> (f64, usize) {
    let a = angle_degrees * std::f64::consts::PI / 180.0;
    let (s, c) = a.sin_cos();
    bins.fill(0);
    let last = bins.len() as i64 - 1;
    let (mut lo, mut hi) = (i64::MAX, i64::MIN);
    for (x, y) in xs.iter().zip(ys) {
        let p = if vertical {
            x * c + y * s
        } else {
            y * c - x * s
        };
        let b = (p.floor() as i64 + offset).clamp(0, last);
        bins[b as usize] += 1;
        lo = lo.min(b);
        hi = hi.max(b);
    }
    let span = if hi >= lo { (hi - lo + 1) as usize } else { 1 };
    let mut sum = 0.0;
    if hi >= lo {
        for b in lo.max(0)..=hi {
            let n = bins[b as usize] as f64;
            sum += n * n;
        }
    }
    (sum, span)
}

struct Mark {
    area: usize,
    min_x: usize,
    min_y: usize,
    max_x: usize,
    max_y: usize,
}

/// The 8-connected marks of `mask`: a label per pixel (0 = none, else mark index + 1) and each mark's area and box.
fn label_marks(mask: &[u8], w: usize, h: usize) -> (Vec<u32>, Vec<Mark>) {
    let mut labels = vec![0u32; mask.len()];
    let mut marks: Vec<Mark> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    for start in 0..mask.len() {
        if mask[start] != 1 || labels[start] != 0 {
            continue;
        }
        marks.push(Mark {
            area: 0,
            min_x: usize::MAX,
            min_y: usize::MAX,
            max_x: 0,
            max_y: 0,
        });
        let label = marks.len() as u32;
        let mark = marks.last_mut().expect("just pushed");
        labels[start] = label;
        stack.push(start);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            mark.area += 1;
            mark.min_x = mark.min_x.min(x);
            mark.max_x = mark.max_x.max(x);
            mark.min_y = mark.min_y.min(y);
            mark.max_y = mark.max_y.max(y);
            for ny in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                for nx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    let j = ny * w + nx;
                    if mask[j] == 1 && labels[j] == 0 {
                        labels[j] = label;
                        stack.push(j);
                    }
                }
            }
        }
    }
    (labels, marks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_scan_has_no_sheet_and_no_text() {
        let gray = GrayImage::filled(200, 300, 240);
        assert_eq!(find_page(&gray).rejection, PageRejection::NothingFound);
        assert!(plan(&gray, true, true).is_none());
        assert_eq!(estimate_text_layout(&gray).axis, TextAxis::Unknown);
    }

    #[test]
    fn nothing_asked_leaves_the_page() {
        let image = Rgba::filled(120, 160, 255, 255, 255);
        assert!(correct(&image, 100, false, false).is_none());
    }

    #[test]
    fn the_ring_is_a_share_of_the_short_side_or_thirty_thousandths_of_an_inch() {
        assert_eq!(ring_width(1000, 800, 100.0), 3);
        assert_eq!(ring_width(100, 100, 1000.0), 2);
        assert_eq!(ring_width(10, 10, 100.0), 1);
    }
}
