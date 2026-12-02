use crate::background::{BackgroundMap, percentile};
use crate::blank_page::DARK_AREA_DROP;
use crate::document_geometry::{
    self, MAX_TEXT_SKEW_DEGREES, OPEN_RADIUS, PageSearchOptions, REFINE_TOLERANCE, backdrop,
    background_luminance, estimate_text_layout, find_page_with, median_3x3, rect_at_angle, refined,
};
use crate::geometry::Point;
use crate::gray_image::{ANALYSIS_DPI, GrayImage};
use crate::mask_ops::{MaskComponent, connected_components, dilate, erode};
use crate::photo_detector::{extract_photo, merge_overlapping_origins, sort_row_major_by};
use crate::region::{PhotoRegion, convex_hull, min_area_rect};
use crate::resample::resized;
use lazy_image::{Gray, Rgba};

// The receipts lying on a scan, several at once: Lazy Scan's ReceiptDetector and ReceiptEnhancer. Thermal paper on a white lid
// hardly differs from the lid, so receipts are found by their print and cut out along their paper when it shows.

/// A pixel is a mark when it differs from the lid by more than this (0 to 1).
pub const MARK_CONTRAST: f64 = 0.09;
/// Marks closer than about twice this many inches run together into a block.
pub const CLOSE_INCHES: f64 = 0.12;
/// Blocks smaller than this many square inches (dust) take no part.
pub const MIN_BLOCK_SQUARE_INCHES: f64 = 0.01;
/// Blocks one above the other overlap across by at least this share of the narrower...
pub const COLUMN_OVERLAP: f64 = 0.5;
/// ...and are less than this many inches apart to be one receipt; a small block joins a receipt this close.
pub const COLUMN_GAP_INCHES: f64 = 0.6;
/// A small block beside a receipt (most of its height within the receipt's) joins it up to this many inches away.
pub const SIDE_GAP_INCHES: f64 = 1.5;
/// A receipt is at least this many inches wide...
pub const MIN_SHORT_SIDE_INCHES: f64 = 0.5;
/// ...this many inches long...
pub const MIN_LONG_SIDE_INCHES: f64 = 1.0;
/// ...and covers this many square inches.
pub const MIN_AREA_SQUARE_INCHES: f64 = 0.75;
/// The most receipts taken from one scan.
pub const MAX_RECEIPTS: usize = 12;
/// A receipt cut around its print gets this margin on every side, in inches.
pub const PADDING_INCHES: f64 = 0.08;
/// The paper is looked for this far around the print, in inches, and, when it is not found there, this far.
pub const SEARCH_MARGINS_INCHES: [f64; 2] = [0.4, 1.2];
/// The paper's edges hold all the print, give or take this many inches.
pub const PAPER_TOLERANCE_INCHES: f64 = 0.05;
/// A sheet of paper that shows is at least this many square inches.
pub const MIN_PAPER_SQUARE_INCHES: f64 = 0.5;

/// The limits a receipt's paper is held to: thermal paper differs from a white lid by a few levels only, its edges curl, and a long
/// receipt is many times as long as wide.
pub const PAGE_SEARCH: PageSearchOptions = PageSearchOptions {
    page_contrast: 0.02,
    min_page_area_fraction: document_geometry::MIN_PAGE_AREA_FRACTION,
    max_page_area_fraction: document_geometry::MAX_PAGE_AREA_FRACTION,
    min_page_fill: 0.85,
    max_page_aspect: 15.0,
};

/// How a receipt's edges were found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiptBasis {
    /// The paper stands out from the lid: the receipt is cut along its own edges.
    Paper,
    /// The paper does not stand out: the receipt is cut around its print, with a margin.
    Text,
}

/// One receipt found on a scan, in the pixels of the image searched.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReceiptRegion {
    pub region: PhotoRegion,
    pub basis: ReceiptBasis,
}

/// How receipts are looked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReceiptOptions {
    /// At most this many receipts are taken from one scan (the largest).
    pub max_receipts: usize,
    /// The scan holds one receipt (a sheet from the feeder): everything printed on it is one receipt, however far apart.
    pub single_receipt: bool,
}

impl Default for ReceiptOptions {
    fn default() -> Self {
        ReceiptOptions {
            max_receipts: MAX_RECEIPTS,
            single_receipt: false,
        }
    }
}

/// Marks run together: their outline points (pixel corners of each row's ends), their box and the sheet they lie on (0 when no
/// paper shows there).
struct Block {
    points: Vec<Point>,
    min_x: i64,
    min_y: i64,
    max_x: i64,
    max_y: i64,
    paper: usize,
}

impl Block {
    fn empty() -> Self {
        Block {
            points: Vec::new(),
            min_x: i64::MAX,
            min_y: i64::MAX,
            max_x: -1,
            max_y: -1,
            paper: 0,
        }
    }

    fn of(component: &MaskComponent) -> Self {
        let mut block = Block::empty();
        for (&y, &(min_x, max_x)) in &component.rows {
            let (y, min_x, max_x) = (y as f64, min_x as f64, max_x as f64);
            block.points.push(Point::new(min_x, y));
            block.points.push(Point::new(min_x, y + 1.0));
            block.points.push(Point::new(max_x + 1.0, y));
            block.points.push(Point::new(max_x + 1.0, y + 1.0));
            block.min_x = block.min_x.min(min_x as i64);
            block.max_x = block.max_x.max(max_x as i64);
            block.min_y = block.min_y.min(y as i64);
            block.max_y = block.max_y.max(y as i64);
        }
        block
    }

    fn union(blocks: &[&Block]) -> Self {
        let mut union = Block::empty();
        for block in blocks {
            union.points.extend_from_slice(&block.points);
            union.min_x = union.min_x.min(block.min_x);
            union.max_x = union.max_x.max(block.max_x);
            union.min_y = union.min_y.min(block.min_y);
            union.max_y = union.max_y.max(block.max_y);
            if union.paper == 0 {
                union.paper = block.paper;
            }
        }
        union
    }
}

fn half_up(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

/// The receipts on `image`, scanned at `dpi`, in its pixels, top to bottom and left to right.
pub fn detect_regions(image: &Rgba, dpi: u32, options: &ReceiptOptions) -> Vec<PhotoRegion> {
    find(image, dpi, options)
        .into_iter()
        .map(|r| r.region)
        .collect()
}

/// `detect_regions`, with what each receipt's edges come from.
pub fn find(image: &Rgba, dpi: u32, options: &ReceiptOptions) -> Vec<ReceiptRegion> {
    find_counting(image, dpi, options).0
}

/// `find`, with how many receipts were left out because more than `max_receipts` were found (the smallest go first).
pub fn find_counting(
    image: &Rgba,
    dpi: u32,
    options: &ReceiptOptions,
) -> (Vec<ReceiptRegion>, usize) {
    if image.width == 0
        || image.height == 0
        || image.data.len() < image.width.saturating_mul(image.height).saturating_mul(4)
    {
        return (Vec::new(), 0);
    }
    let gray = GrayImage::from_rgba(image, dpi.max(1));
    let (found, left_out) = find_counting_gray(&gray, options);
    let scale = if gray.scale > 0.0 { gray.scale } else { 1.0 };
    let background = background_luminance(&gray) as f64 / 255.0;
    let regions = found
        .into_iter()
        .map(|receipt| {
            let r = receipt.region;
            let coarse = PhotoRegion::new(
                Point::new(r.center.x / scale, r.center.y / scale),
                r.width / scale,
                r.height / scale,
                r.angle_degrees,
            );
            // Paper edges are snapped at full resolution when that moves no edge far: on a dark lid the snap is exact, on a white one
            // it would wander into the paper and is not taken.
            let region = if receipt.basis == ReceiptBasis::Paper {
                refined(&coarse, image, background, REFINE_TOLERANCE / scale + 2.0)
            } else {
                coarse
            };
            ReceiptRegion {
                region,
                basis: receipt.basis,
            }
        })
        .collect();
    (regions, left_out)
}

/// The receipts on `gray` (a scan's gray copy, normally at the analysis resolution), in its pixels.
pub fn find_gray(gray: &GrayImage, options: &ReceiptOptions) -> Vec<ReceiptRegion> {
    find_counting_gray(gray, options).0
}

/// `find_gray`, with how many receipts were left out because more than `max_receipts` were found.
pub fn find_counting_gray(
    gray: &GrayImage,
    options: &ReceiptOptions,
) -> (Vec<ReceiptRegion>, usize) {
    let (w, h) = (gray.width(), gray.height());
    if w < 16 || h < 16 || options.max_receipts == 0 {
        return (Vec::new(), 0);
    }
    let dpi = if gray.dpi > 0.0 {
        gray.dpi
    } else {
        ANALYSIS_DPI as f64
    };

    // 1. Marks: what differs from the lid.
    let lid = background_luminance(gray) as f64;
    let limit = MARK_CONTRAST * 255.0;
    let mask: Vec<u8> = gray
        .gray
        .data
        .iter()
        .map(|&p| ((p as f64 - lid).abs() > limit) as u8)
        .collect();

    // 2. Blocks: close (letters and lines run together), then open by one pixel (specks go).
    let close = (half_up(CLOSE_INCHES * dpi)).max(2) as usize;
    let mask = erode(&dilate(&mask, w, h, close), w, h, close, false);
    let mask = dilate(&erode(&mask, w, h, 1, false), w, h, 1);
    let min_block = MIN_BLOCK_SQUARE_INCHES * dpi * dpi;
    let mut blocks: Vec<Block> = connected_components(&mask, w, h)
        .iter()
        .filter(|c| c.area as f64 >= min_block)
        .map(Block::of)
        .collect();
    if blocks.is_empty() {
        return (Vec::new(), 0);
    }
    // The sheet each block lies on, where the paper shows.
    if !options.single_receipt {
        let papers = paper_labels(gray, dpi);
        for block in &mut blocks {
            let y = ((block.min_y + block.max_y) / 2) as usize;
            let x = ((block.min_x + block.max_x) / 2) as usize;
            block.paper = papers[y * w + x];
        }
    }

    // 3. Receipts: blocks in a column are one receipt; small blocks join the receipt beside them.
    let groups = if options.single_receipt {
        vec![Block::union(&blocks.iter().collect::<Vec<_>>())]
    } else {
        group(blocks, dpi)
    };

    // 4. Each receipt's rectangle, size checked; the largest max_receipts.
    let mut candidates: Vec<(Block, PhotoRegion, Vec<Point>)> = Vec::new();
    for group in groups {
        let hull = convex_hull(&group.points);
        let rect = min_area_rect(&hull);
        if !sized_rect(&rect, dpi) {
            continue;
        }
        candidates.push((group, rect, hull));
    }
    candidates.sort_by(|a, b| (b.1.width * b.1.height).total_cmp(&(a.1.width * a.1.height)));
    let left_out = candidates.len().saturating_sub(options.max_receipts);
    candidates.truncate(options.max_receipts);

    // 5. Each receipt's edges: its paper when that shows and holds all its print, else its print.
    let receipts: Vec<ReceiptRegion> = candidates
        .iter()
        .map(|(group, rect, hull)| edges(gray, group, rect, hull, dpi))
        .collect();

    // Two blocks of one receipt (a wide blank gap between them) both find its paper: one region. A region that came through the
    // merge untouched keeps its own basis, even when a rectangle made by merging happens to equal it.
    let merged = merge_overlapping_origins(receipts.iter().map(|r| r.region).collect());
    let found = sort_row_major_by(merged, |(region, _)| *region)
        .into_iter()
        .map(|(region, origin)| {
            // A region made by merging two holds paper when either did.
            let basis = match origin {
                Some(i) => receipts[i].basis,
                None if receipts
                    .iter()
                    .any(|r| r.basis == ReceiptBasis::Paper && overlaps(&r.region, &region)) =>
                {
                    ReceiptBasis::Paper
                }
                None => ReceiptBasis::Text,
            };
            ReceiptRegion { region, basis }
        })
        .collect();
    (found, left_out)
}

/// The receipt's region: its paper, looked for around its print (and further when it is not found there: the paper may run on),
/// when the paper is found as a sheet that holds all the print; else the print at the angle of its lines (or of its outline when
/// the lines do not tell), with a margin.
fn edges(
    gray: &GrayImage,
    group: &Block,
    rect: &PhotoRegion,
    hull: &[Point],
    dpi: f64,
) -> ReceiptRegion {
    let mut first: Option<GrayImage> = None;
    for margin in SEARCH_MARGINS_INCHES {
        let m = half_up(margin * dpi);
        let x0 = (group.min_x - m).max(0);
        let y0 = (group.min_y - m).max(0);
        let x1 = (gray.width() as i64).min(group.max_x + 1 + m);
        let y1 = (gray.height() as i64).min(group.max_y + 1 + m);
        let Some(area) = crop(gray, x0, y0, x1 - x0, y1 - y0) else {
            break;
        };
        let search = find_page_with(&area, &PAGE_SEARCH);
        if let Some(page) = search.page
            && !search.touches_border
        {
            let paper = PhotoRegion::new(
                Point::new(page.center.x + x0 as f64, page.center.y + y0 as f64),
                page.width,
                page.height,
                page.angle_degrees,
            );
            if holds(&paper, hull, PAPER_TOLERANCE_INCHES * dpi) {
                return ReceiptRegion {
                    region: paper,
                    basis: ReceiptBasis::Paper,
                };
            }
        }
        // Not found, or not all of it: the paper may run past the area searched (a blank tail, wide margins), which also leaves
        // paper in the area's outer ring. Look further.
        if first.is_none() {
            first = Some(area);
        }
    }

    let mut angle = rect.angle_degrees;
    if let Some(area) = &first {
        let text = estimate_text_layout(area);
        if text.is_confident() && text.skew_degrees.abs() <= MAX_TEXT_SKEW_DEGREES {
            angle = text.skew_degrees;
        }
    }
    let around = rect_at_angle(hull, angle);
    let pad = 2.0 * PADDING_INCHES * dpi;
    ReceiptRegion {
        region: PhotoRegion::new(
            around.center,
            around.width + pad,
            around.height + pad,
            angle,
        ),
        basis: ReceiptBasis::Text,
    }
}

/// Whether every point lies inside `region` grown by `tolerance` pixels.
fn holds(region: &PhotoRegion, points: &[Point], tolerance: f64) -> bool {
    let a = region.angle_degrees * std::f64::consts::PI / 180.0;
    let (s, c) = a.sin_cos();
    let hw = region.width / 2.0 + tolerance;
    let hh = region.height / 2.0 + tolerance;
    points.iter().all(|p| {
        let (dx, dy) = (p.x - region.center.x, p.y - region.center.y);
        let u = dx * c + dy * s;
        let v = -dx * s + dy * c;
        u.abs() <= hw && v.abs() <= hh
    })
}

/// Whether the centers of the two regions lie inside each other's rectangles.
fn overlaps(a: &PhotoRegion, b: &PhotoRegion) -> bool {
    holds(b, &[a.center], 0.0) || holds(a, &[b.center], 0.0)
}

/// The sheets of paper that show on `gray` (scanned at `dpi`): a label per pixel (1, 2, ... per sheet, 0 where none shows). What
/// differs from the lid by more than the receipt page search's contrast (or the lid's own spread, on a textured lid), after a 3 x 3
/// median, opened so print and specks go, in pieces of at least MIN_PAPER_SQUARE_INCHES.
fn paper_labels(gray: &GrayImage, dpi: f64) -> Vec<usize> {
    let (w, h) = (gray.width(), gray.height());
    let smooth = median_3x3(gray);
    let (median, limit) = backdrop(&smooth, w, h, dpi, PAGE_SEARCH.page_contrast);
    let mask: Vec<u8> = smooth
        .iter()
        .map(|&p| ((p as f64 - median as f64).abs() > limit) as u8)
        .collect();
    let open = half_up(OPEN_RADIUS as f64 * dpi / ANALYSIS_DPI as f64).max(1) as usize;
    let mask = dilate(&erode(&mask, w, h, open, false), w, h, open);
    let mut labels = vec![0usize; w * h];
    let min_paper = MIN_PAPER_SQUARE_INCHES * dpi * dpi;
    let mut label = 0;
    for component in connected_components(&mask, w, h) {
        if (component.area as f64) < min_paper {
            continue;
        }
        label += 1;
        for (&y, &(min_x, max_x)) in &component.rows {
            labels[y * w + min_x..=y * w + max_x].fill(label);
        }
    }
    labels
}

/// Whether two groups may be one receipt: not when each lies on a sheet of its own.
fn same_paper(a: &Block, b: &Block) -> bool {
    a.paper == 0 || b.paper == 0 || a.paper == b.paper
}

/// The part (x, y, width, height) of `gray`; `None` when empty.
fn crop(gray: &GrayImage, x: i64, y: i64, width: i64, height: i64) -> Option<GrayImage> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let (x, y, width, height) = (x as usize, y as usize, width as usize, height as usize);
    let mut data = Vec::with_capacity(width * height);
    for row in 0..height {
        let start = (y + row) * gray.width() + x;
        data.extend_from_slice(&gray.gray.data[start..start + width]);
    }
    Some(GrayImage {
        gray: Gray {
            width,
            height,
            data,
        },
        dpi: gray.dpi,
        scale: gray.scale,
    })
}

/// The receipts among `blocks`: blocks one above the other, overlapping across by COLUMN_OVERLAP of the narrower and less than
/// COLUMN_GAP_INCHES apart, joined until nothing changes; then each group too small to be a receipt joined to the nearest
/// receipt-sized one less than COLUMN_GAP_INCHES away, or less than SIDE_GAP_INCHES away beside it with at least half its height
/// within the receipt's (a column of prices beside the items), or dropped. Groups on different sheets are never joined; a small
/// group on a sheet joins the nearest receipt on the same sheet, however far.
fn group(blocks: Vec<Block>, dpi: f64) -> Vec<Block> {
    let gap = COLUMN_GAP_INCHES * dpi;
    let side = SIDE_GAP_INCHES * dpi;
    let mut groups = blocks;
    let mut changed = true;
    while changed {
        changed = false;
        'search: for i in 0..groups.len() {
            for j in i + 1..groups.len() {
                let (a, b) = (&groups[i], &groups[j]);
                let overlap = a.max_x.min(b.max_x) - a.min_x.max(b.min_x) + 1;
                let narrower = (a.max_x - a.min_x + 1).min(b.max_x - b.min_x + 1);
                let apart = a.min_y.max(b.min_y) - a.max_y.min(b.max_y) - 1;
                if (overlap as f64) < COLUMN_OVERLAP * narrower as f64
                    || apart as f64 >= gap
                    || !same_paper(a, b)
                {
                    continue;
                }
                let joined = Block::union(&[a, b]);
                groups[i] = joined;
                groups.remove(j);
                changed = true;
                break 'search;
            }
        }
    }
    let (mut receipts, small): (Vec<Block>, Vec<Block>) =
        groups.into_iter().partition(|g| sized_block(g, dpi));
    for small in &small {
        let mut best: Option<usize> = None;
        let mut best_distance = f64::MAX;
        let on_its_sheet = small.paper != 0 && receipts.iter().any(|r| r.paper == small.paper);
        for (k, r) in receipts.iter().enumerate() {
            if !same_paper(r, small) {
                continue;
            }
            let dx = (r.min_x.max(small.min_x) - r.max_x.min(small.max_x) - 1).max(0);
            let dy = (r.min_y.max(small.min_y) - r.max_y.min(small.max_y) - 1).max(0);
            let distance = dx.max(dy) as f64;
            let alongside = r.max_y.min(small.max_y) - r.min_y.max(small.min_y) + 1;
            let beside = dy == 0 && 2 * alongside > small.max_y - small.min_y && (dx as f64) < side;
            let same_sheet = on_its_sheet && r.paper == small.paper;
            if (same_sheet || (!on_its_sheet && (distance < gap || beside)))
                && distance < best_distance
            {
                best = Some(k);
                best_distance = distance;
            }
        }
        if let Some(k) = best {
            receipts[k] = Block::union(&[&receipts[k], small]);
        }
    }
    receipts
}

fn sized_block(group: &Block, dpi: f64) -> bool {
    sized_rect(&min_area_rect(&convex_hull(&group.points)), dpi)
}

/// Whether the rectangle is the size of a receipt (MIN_SHORT_SIDE_INCHES, MIN_LONG_SIDE_INCHES, MIN_AREA_SQUARE_INCHES), measured
/// along its smallest rectangle, so a tilted column of prices is as narrow as it looks.
fn sized_rect(rect: &PhotoRegion, dpi: f64) -> bool {
    let short = rect.width.min(rect.height) / dpi;
    let long = rect.width.max(rect.height) / dpi;
    short >= MIN_SHORT_SIDE_INCHES
        && long >= MIN_LONG_SIDE_INCHES
        && short * long >= MIN_AREA_SQUARE_INCHES
}

/// The receipt cut out of `image` and turned upright; outside the scan is white. `None` when the region is empty.
pub fn extract(image: &Rgba, region: &PhotoRegion) -> Option<Rgba> {
    extract_photo(image, region, true)
}

/// Cut out, turned upright and made easy to read (`enhance`): what is saved of a receipt. `None` when the region is empty.
pub fn extract_enhanced(image: &Rgba, region: &PhotoRegion, dpi: u32) -> Option<Rgba> {
    extract(image, region).map(|cut| enhance(&cut, dpi))
}

/// The pieces of a receipt one under the other as a single image at the widest piece's width: how a joined receipt is saved in an
/// image format, which has one page. `None` when there is no piece or one is empty.
pub fn stack(pieces: &[Rgba]) -> Option<Rgba> {
    if let [only] = pieces {
        return Some(only.clone());
    }
    let width = pieces.iter().map(|p| p.width).max()?;
    let mut data = Vec::new();
    let mut height = 0;
    for piece in pieces {
        let h =
            ((piece.height as u128 * width as u128 / piece.width.max(1) as u128) as usize).max(1);
        let scaled = resized(piece, width, h)?;
        height += scaled.height;
        data.extend_from_slice(&scaled.data);
    }
    Some(Rgba::new(width, height, data))
}

/// The paper's brightness is measured in tiles of this many inches.
pub const TILE_INCHES: f64 = 0.25;
/// A tile's paper is this percentile of its pixels.
pub const BACKGROUND_PERCENTILE: f64 = 0.9;
/// The share of the paper's brightness that becomes white.
pub const WHITE_POINT: f64 = 0.90;
/// The share of pixels taken as the darkest print.
pub const BLACK_PERCENTILE: f64 = 0.01;
/// The darkest print is taken as at most this share of the paper's brightness (a receipt with little print).
pub const MAX_BLACK_POINT: f64 = 0.6;
/// The power the stretched value is raised to: below 1 lightens, above 1 darkens the print.
pub const GAMMA: f64 = 1.6;
/// The paper's brightness is taken as at least this (0 to 1), so dark areas do not blow up.
pub const MIN_BACKGROUND: f64 = 0.2;
/// The steps n is counted in.
pub const LEVELS: usize = 1024;

/// `image` (a receipt, scanned at `dpi`) made easy to read: gray (R = G = B), the same size. The paper's brightness across the
/// receipt is mapped in tiles, each pixel is set against the paper there, and the darkest print becomes black and the paper white,
/// then darkened by GAMMA.
pub fn enhance(image: &Rgba, dpi: u32) -> Rgba {
    let (w, h) = (image.width, image.height);
    if w == 0 || h == 0 || image.data.len() < w.saturating_mul(h).saturating_mul(4) {
        return image.clone();
    }
    let dpi = dpi.max(1);
    let gray = GrayImage::from_luma(image, dpi as f64);
    let tile = (half_up(TILE_INCHES * dpi as f64)).max(4) as usize;
    let Some(raw) = BackgroundMap::estimate(&gray.gray, tile, BACKGROUND_PERCENTILE) else {
        return image.clone();
    };
    let floor = (raw.median_tile() as i32 - DARK_AREA_DROP).max(0);
    let paper = raw.max_smoothed().clamped_below(floor as u8);

    let mut levels = vec![0usize; w * h];
    let mut histogram = vec![0i32; LEVELS + 1];
    let min_background = MIN_BACKGROUND * 255.0;
    for y in 0..h {
        for x in 0..w {
            let b = paper.value_at(x, y).max(min_background);
            let n = (gray.gray.data[y * w + x] as f64 / b).min(1.0);
            let k = half_up(n * LEVELS as f64) as usize;
            levels[y * w + x] = k;
            histogram[k] += 1;
        }
    }
    let lo = (percentile(&histogram, w * h, BLACK_PERCENTILE) as f64 / LEVELS as f64)
        .min(MAX_BLACK_POINT);
    let hi = WHITE_POINT;
    let lut: Vec<u8> = (0..=LEVELS)
        .map(|k| {
            let v = ((k as f64 / LEVELS as f64 - lo) / (hi - lo)).clamp(0.0, 1.0);
            half_up(v.powf(GAMMA) * 255.0) as u8
        })
        .collect();
    let mut data = Vec::with_capacity(w * h * 4);
    for &k in &levels {
        let value = lut[k];
        data.extend_from_slice(&[value, value, value, 255]);
    }
    Rgba::new(w, h, data)
}
