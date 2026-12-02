use crate::geometry::Point;
use crate::mask_ops::{connected_components, dilate, erode};
use crate::region::{PhotoRegion, clip_polygon, convex_hull, min_area_rect, polygon_area};
use crate::resample::{cropped, extract_rotated, resized};
use lazy_image::Rgba;

// Finds the distinct photos lying on a flatbed scan: Lazy Scan's PhotoDetector, stage for stage (its numbered stages are noted
// below). It works on the picture's own pixels, as the C# copy does.

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub min_photo_side_inches: f64,
    pub max_photo_count: usize,
    /// Pixels (at full scan resolution) shaved off each edge of the detected rectangle.
    pub edge_inset_pixels: usize,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            min_photo_side_inches: 1.0,
            max_photo_count: 20,
            edge_inset_pixels: 0,
        }
    }
}

/// The long side the picture is searched at.
const SEARCH_LONG_SIDE: f64 = 1000.0;
/// The most pixels the edge refinement renders for one region.
const MAX_REFINE_PIXELS: usize = 60_000_000;

/// The photos on `image`, scanned at `dpi`, in the picture's pixels, top to bottom and left to right.
pub fn detect_regions(image: &Rgba, dpi: u32, options: &Options) -> Vec<PhotoRegion> {
    let (full_w, full_h) = (image.width, image.height);
    if full_w == 0
        || full_h == 0
        || options.max_photo_count == 0
        || image.data.len() < full_w.saturating_mul(full_h).saturating_mul(4)
    {
        return Vec::new();
    }

    // 1. Down to at most 1000 px on the long side; only these pixels are walked.
    let scale = (SEARCH_LONG_SIDE / full_w.max(full_h) as f64).min(1.0);
    let dw = ((full_w as f64 * scale).round() as usize).max(1);
    let dh = ((full_h as f64 * scale).round() as usize).max(1);
    let (sx, sy) = (dw as f64 / full_w as f64, dh as f64 / full_h as f64);
    let Some(small) = resized(image, dw, dh) else {
        return Vec::new();
    };

    // 2. Luminance and saturation of every pixel, 0 to 1 (single precision, as the apps do).
    let count = dw * dh;
    let mut lum = vec![0f32; count];
    let mut sat = vec![0f32; count];
    for i in 0..count {
        let r = small.data[i * 4] as f32 / 255.0;
        let g = small.data[i * 4 + 1] as f32 / 255.0;
        let b = small.data[i * 4 + 2] as f32 / 255.0;
        lum[i] = 0.299 * r + 0.587 * g + 0.114 * b;
        sat[i] = r.max(g).max(b) - r.min(g).min(b);
    }

    // 3. The background: the median luminance of the outer ring, 2 % of the short side.
    let ring = ((dw.min(dh) as f64 * 0.02).round() as usize).max(1);
    let mut border: Vec<f32> = Vec::new();
    for y in 0..dh {
        let edge_row = y < ring || y + ring >= dh;
        for x in 0..dw {
            if edge_row || x < ring || x + ring >= dw {
                border.push(lum[y * dw + x]);
            }
        }
    }
    border.sort_by(|a, b| a.total_cmp(b));
    let background = if border.is_empty() {
        1.0
    } else {
        border[border.len() / 2]
    };

    // 4. The foreground.
    let mut mask = vec![0u8; count];
    for i in 0..count {
        if (lum[i] - background).abs() > 0.09 || sat[i] > 0.13 {
            mask[i] = 1;
        }
    }

    // 5. Close (seals photo interiors that match the background), then a light open (drops speckle).
    mask = erode(&dilate(&mask, dw, dh, 2), dw, dh, 2, false);
    mask = dilate(&erode(&mask, dw, dh, 1, false), dw, dh, 1);

    // 6, 7 and 8. The components that are big enough and fill their rectangle, as minimum-area rectangles.
    let min_side = options.min_photo_side_inches * dpi.max(1) as f64 * scale;
    let min_area = min_side * min_side * 0.5;
    let mut fitted: Vec<PhotoRegion> = Vec::new();
    for component in connected_components(&mask, dw, dh) {
        if (component.area as f64) < min_area {
            continue;
        }
        let mut pts: Vec<Point> = Vec::with_capacity(component.rows.len() * 4);
        for (&y, &(min_x, max_x)) in &component.rows {
            let (y, x0, x1) = (y as f64, min_x as f64, (max_x + 1) as f64);
            pts.extend([
                Point::new(x0, y),
                Point::new(x0, y + 1.0),
                Point::new(x1, y),
                Point::new(x1, y + 1.0),
            ]);
        }
        let rect = min_area_rect(&convex_hull(&pts));
        let rect_area = rect.width * rect.height;
        if rect_area <= 0.0 || component.area as f64 / rect_area < 0.45 {
            continue;
        }
        fitted.push(rect);
    }

    // 9. Back to full resolution, and the biggest `max_photo_count`.
    let size_scale = (sx + sy) / 2.0;
    let mut regions: Vec<PhotoRegion> = fitted
        .iter()
        .map(|r| {
            PhotoRegion::new(
                Point::new(r.center.x / sx, r.center.y / sy),
                r.width / size_scale,
                r.height / size_scale,
                r.angle_degrees,
            )
        })
        .collect();
    regions.sort_by(|a, b| (b.width * b.height).total_cmp(&(a.width * a.height)));
    regions.truncate(options.max_photo_count);

    // 10. Near duplicates merged.
    regions = merge_overlapping(regions);

    // 11. Each region snapped to the true photo edges at full resolution.
    let bg = background as f64;
    for region in &mut regions {
        if let Some(refined) = refine_region(region, image, bg) {
            *region = refined;
        }
    }

    // 12. The edge inset, and row-major order.
    if options.edge_inset_pixels > 0 {
        let shrink = options.edge_inset_pixels as f64 * 2.0;
        for region in &mut regions {
            region.width = (region.width - shrink).max(1.0);
            region.height = (region.height - shrink).max(1.0);
        }
    }
    sort_row_major(regions)
}

/// One region cut out of the scan: the box around it, or, with `deskew`, the rectangle turned upright. `None` when nothing is left.
pub fn extract_photo(image: &Rgba, region: &PhotoRegion, deskew: bool) -> Option<Rgba> {
    let finite = region.center.x.is_finite()
        && region.center.y.is_finite()
        && region.width.is_finite()
        && region.height.is_finite()
        && region.angle_degrees.is_finite();
    if image.width == 0 || image.height == 0 || !finite {
        return None;
    }
    if !deskew {
        let (x, y, w, h) = region.bounding_box();
        return cropped(image, x, y, w, h);
    }
    // A region of the scan is no bigger than the scan's diagonal; the cut is held to that and to a few times the scan's area.
    let diagonal = (image.width as f64).hypot(image.height as f64).ceil() + 2.0;
    let area_limit = 4.0 * image.width as f64 * image.height as f64 + 1e6;
    if region.width.round() > diagonal
        || region.height.round() > diagonal
        || region.width.round() * region.height.round() > area_limit
    {
        return None;
    }
    extract_rotated(
        image,
        region.center,
        region.width,
        region.height,
        region.angle_degrees,
        [255; 3],
        false,
    )
}

/// `region` fitted again against the full-resolution pixels. The region and a margin are rendered upright, and each side is
/// scanned from outside for the first line that is not background. The test is much tighter than the detection's: a photo's
/// white print border differs little from the glass, the faint shadow a lying photo casts clearly, so borders are kept and the bed
/// is trimmed exactly. `None` (keep the region as it is) when the result would be degenerate.
pub fn refine_region(
    region: &PhotoRegion,
    image: &Rgba,
    background_luminance: f64,
) -> Option<PhotoRegion> {
    let bg = background_luminance;
    let margin = (0.05 * region.width.min(region.height)).max(24.0);
    let cw_f = (region.width + 2.0 * margin).round();
    let ch_f = (region.height + 2.0 * margin).round();
    if !(cw_f >= 8.0 && ch_f >= 8.0 && cw_f * ch_f <= MAX_REFINE_PIXELS as f64) {
        return None;
    }
    let (cw, ch) = (cw_f as usize, ch_f as usize);
    let gray = (bg * 255.0).round().clamp(0.0, 255.0) as u8;
    let upright = extract_rotated(
        image,
        region.center,
        cw as f64,
        ch as f64,
        region.angle_degrees,
        [gray; 3],
        true,
    )?;
    let rgba = &upright.data;

    let (lum_tolerance, sat_tolerance) = (0.035, 0.06);
    let is_background = |index: usize| {
        let r = rgba[index * 4] as f64 / 255.0;
        let g = rgba[index * 4 + 1] as f64 / 255.0;
        let b = rgba[index * 4 + 2] as f64 / 255.0;
        let lum = 0.299 * r + 0.587 * g + 0.114 * b;
        let sat = r.max(g.max(b)) - r.min(g.min(b));
        (lum - bg).abs() < lum_tolerance && sat < sat_tolerance
    };
    // A line is still background while 92 % of its pixels are (dust is tolerated).
    let share = 0.92;
    let row_is_background = |y: usize| {
        (0..cw).filter(|&x| is_background(y * cw + x)).count() as f64 >= share * cw as f64
    };
    let column_is_background = |x: usize| {
        (0..ch).filter(|&y| is_background(y * cw + x)).count() as f64 >= share * ch as f64
    };

    // Each side starts at the detected edge (m from the buffer's border): inward over background lines, then outward across
    // contiguous lines that are not (print borders, edge shadows). Growth stops at the first background line, so a neighbour
    // across the gap is never taken in.
    let m = margin.round() as usize;
    let mut top = m.min(ch - 1);
    while top < ch - 1 && row_is_background(top) {
        top += 1;
    }
    while top > 0 && !row_is_background(top - 1) {
        top -= 1;
    }
    let mut bottom = (ch - 1).saturating_sub(m).max(top);
    while bottom > top && row_is_background(bottom) {
        bottom -= 1;
    }
    while bottom < ch - 1 && !row_is_background(bottom + 1) {
        bottom += 1;
    }
    let mut left = m.min(cw - 1);
    while left < cw - 1 && column_is_background(left) {
        left += 1;
    }
    while left > 0 && !column_is_background(left - 1) {
        left -= 1;
    }
    let mut right = (cw - 1).saturating_sub(m).max(left);
    while right > left && column_is_background(right) {
        right -= 1;
    }
    while right < cw - 1 && !column_is_background(right + 1) {
        right += 1;
    }

    let new_w = (right - left + 1) as f64;
    let new_h = (bottom - top + 1) as f64;
    // If the refinement collapsed (glare, an unusual bed) keep the detection: a loose crop is better than a ruined one.
    if new_w < 8.0 || new_h < 8.0 || new_w * new_h < 0.3 * region.width * region.height {
        return None;
    }
    let dx = (left + right + 1) as f64 / 2.0 - cw as f64 / 2.0;
    let dy = (top + bottom + 1) as f64 / 2.0 - ch as f64 / 2.0;
    let a = region.angle_degrees * std::f64::consts::PI / 180.0;
    let (s, c) = a.sin_cos();
    Some(PhotoRegion::new(
        Point::new(
            region.center.x + dx * c - dy * s,
            region.center.y + dx * s + dy * c,
        ),
        new_w,
        new_h,
        region.angle_degrees,
    ))
}

/// Any two regions whose intersection is more than 0.6 of the smaller one's area become the smallest rectangle around both.
pub fn merge_overlapping(input: Vec<PhotoRegion>) -> Vec<PhotoRegion> {
    merge_overlapping_origins(input)
        .into_iter()
        .map(|(region, _)| region)
        .collect()
}

/// `merge_overlapping`, with each region's place among `input` when it came through unmerged (`None` for a rectangle made around
/// two or more): the identity the apps' copies read off the objects.
pub fn merge_overlapping_origins(input: Vec<PhotoRegion>) -> Vec<(PhotoRegion, Option<usize>)> {
    let mut regions: Vec<(PhotoRegion, Option<usize>)> = input
        .into_iter()
        .enumerate()
        .map(|(i, r)| (r, Some(i)))
        .collect();
    let mut merged = true;
    while merged && regions.len() > 1 {
        merged = false;
        'outer: for i in 0..regions.len() {
            for j in (i + 1)..regions.len() {
                let (a, b) = (regions[i].0, regions[j].0);
                let smaller = (a.width * a.height).min(b.width * b.height);
                if smaller <= 0.0 {
                    continue;
                }
                let inter = polygon_area(&clip_polygon(&a.corners(), &b.corners()));
                if inter / smaller <= 0.6 {
                    continue;
                }
                let mut joint = a.corners().to_vec();
                joint.extend(b.corners());
                regions[i] = (min_area_rect(&convex_hull(&joint)), None);
                regions.remove(j);
                merged = true;
                break 'outer;
            }
        }
    }
    regions
}

/// Top to bottom, then left to right, in rows grouped with a tolerance of half the mean height.
pub fn sort_row_major(regions: Vec<PhotoRegion>) -> Vec<PhotoRegion> {
    sort_row_major_by(regions, |r| *r)
}

/// `sort_row_major` for items that carry a region, which stay attached to it.
pub fn sort_row_major_by<T>(items: Vec<T>, region_of: impl Fn(&T) -> PhotoRegion) -> Vec<T> {
    if items.len() <= 1 {
        return items;
    }
    let mean_height = items.iter().map(|t| region_of(t).height).sum::<f64>() / items.len() as f64;
    let tolerance = (mean_height / 2.0).max(1.0);
    let mut by_y = items;
    by_y.sort_by(|a, b| region_of(a).center.y.total_cmp(&region_of(b).center.y));
    let mut rows: Vec<Vec<T>> = Vec::new();
    let mut current: Vec<T> = Vec::new();
    let mut row_y = 0.0;
    for item in by_y {
        let y = region_of(&item).center.y;
        if current.is_empty() || y - row_y <= tolerance {
            if current.is_empty() {
                row_y = y;
            }
            current.push(item);
        } else {
            rows.push(std::mem::take(&mut current));
            current.push(item);
            row_y = y;
        }
    }
    if !current.is_empty() {
        rows.push(current);
    }
    rows.into_iter()
        .flat_map(|mut row| {
            row.sort_by(|a, b| region_of(a).center.x.total_cmp(&region_of(b).center.x));
            row
        })
        .collect()
}
