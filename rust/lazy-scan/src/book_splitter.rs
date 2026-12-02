use crate::document_geometry::{TextAxis, estimate_text_layout};
use crate::gray_image::GrayImage;
use crate::resample::cropped;
use crate::spine_shadow::PageEdge;
use lazy_image::{Gray, Rgba};

// Split the facing pages of an open book or magazine scanned on the glass: Lazy Scan's BookSplitter, with the same constants and
// steps. The gutter is found on a gray copy at the analysis resolution, from two profiles along each axis: the mean brightness
// and the share of neighbouring pixels that differ by an ink edge (text). The spine's shadow is a narrow, smooth dip in the
// brightness with no text in it; without one the gutter is the blank run between the text of the two pages. Anything unclear
// leaves the spread whole.

/// The longest side of the analysis image, in pixels.
pub const ANALYSIS_MAX_SIDE: usize = 1000;
/// The profiles leave out this share of the other axis at each end.
pub const BAND_FRACTION: f64 = 0.1;
pub const SMOOTH_INCHES: f64 = 0.05;
pub const MIN_SMOOTH_PIXELS: usize = 3;
pub const SEARCH_FROM: f64 = 0.25;
pub const SEARCH_TO: f64 = 0.75;
/// Two neighbouring pixels differing by more than this many gray levels are an ink edge.
pub const INK_STEP: i32 = 24;
pub const PAPER_LEVEL_PERCENTILE: f64 = 0.9;
pub const MIN_SHADOW_DEPTH: f64 = 0.08;
pub const MIN_SHADOW_WIDTH_INCHES: f64 = 0.08;
pub const MAX_SHADOW_WIDTH_FRACTION: f64 = 0.12;
pub const TEXT_LEVEL_PERCENTILE: f64 = 0.8;
pub const SHADOW_INK_FRACTION: f64 = 0.5;
pub const SHADOW_SYMMETRY_FRACTION: f64 = 0.12;
pub const ONE_SIDED_SHADOW_DEPTH: f64 = 0.15;
pub const MARGIN_INK_FRACTION: f64 = 0.25;
pub const MARGIN_BLANK_FRACTION: f64 = 0.1;
pub const MIN_MARGIN_INCHES: f64 = 0.6;
pub const MARGIN_SYMMETRY_FRACTION: f64 = 0.25;
pub const MARGIN_PAPER_FRACTION: f64 = 0.97;
pub const SIDE_INCHES: f64 = 1.5;
pub const MIN_SIDE_INK: f64 = 0.25;
pub const BOTTOM_FRACTION: f64 = 0.1;
pub const LINE_CHECK_BAND_INCHES: f64 = 0.3;
/// A gutter cutting the scan's longer side counts this many times its confidence.
pub const LONG_SIDE_BONUS: f64 = 1.25;

/// Which way the gutter runs across a scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GutterAxis {
    /// Up and down the scan: the two pages lie side by side.
    Vertical,
    /// Across the scan: the two pages lie one above the other.
    Horizontal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GutterKind {
    Shadow,
    Margin,
    Manual,
}

/// Where a spread is cut. `position` is in the scan's pixels from its left (or top) edge, between 1 and the axis length less 1;
/// `confidence` the shadow's depth or the margin's share of the axis, 1 for a cut placed by hand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GutterResult {
    pub axis: GutterAxis,
    pub position: usize,
    pub confidence: f64,
    pub kind: GutterKind,
}

impl GutterResult {
    /// The cut's place along its axis on a scan `width` x `height`, 0 to 1.
    pub fn fraction(&self, width: usize, height: usize) -> f64 {
        let length = if self.axis == GutterAxis::Vertical {
            width
        } else {
            height
        };
        self.position as f64 / length.max(1) as f64
    }
}

/// A page cut from a spread: the spread it came from, which part of the scan it is (0 before the cut, 1 after; `None` for a whole
/// spread) and where the scan was cut. `left` is the side given when the spread was cut; `None` means the part before the cut.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpreadPart {
    pub spread_id: u128,
    pub part: Option<u8>,
    pub gutter: Option<GutterResult>,
    pub left: Option<bool>,
}

impl SpreadPart {
    pub fn is_whole(&self) -> bool {
        self.part.is_none()
    }

    pub fn is_left(&self) -> bool {
        self.left.unwrap_or(self.part == Some(0))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BookCutAt {
    Automatic,
    Middle,
    SameAsLast,
}

/// How the pages of a spread are turned and put in order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BookSplitOptions {
    pub rotation_quarter_turns: i32,
    pub right_to_left: bool,
    pub straightens: bool,
    pub cut_at: BookCutAt,
    pub last_cut: Option<f64>,
}

impl Default for BookSplitOptions {
    fn default() -> Self {
        BookSplitOptions {
            rotation_quarter_turns: 0,
            right_to_left: false,
            straightens: false,
            cut_at: BookCutAt::Automatic,
            last_cut: None,
        }
    }
}

/// What the search for the gutter found along one axis, in the analysis image's pixels. `center` is continuous (pixel i spans
/// [i, i + 1)).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GutterCandidate {
    pub axis: GutterAxis,
    pub center: f64,
    pub confidence: f64,
    pub kind: GutterKind,
}

/// The turn the text gave a page to stand it upright.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UprightTurn {
    pub quarter_turns: i32,
    pub undone: bool,
}

/// The brightness and text profiles along one axis.
#[derive(Clone, Debug)]
pub struct GutterProfile {
    pub axis: GutterAxis,
    pub brightness: Vec<f64>,
    pub ink: Vec<f64>,
}

impl GutterProfile {
    pub fn len(&self) -> usize {
        self.brightness.len()
    }

    pub fn is_empty(&self) -> bool {
        self.brightness.is_empty()
    }
}

/// `quarter_turns` as 0 to 3.
pub fn normalized_turns(quarter_turns: i32) -> i32 {
    quarter_turns.rem_euclid(4)
}

/// The cut of a scanned spread as `options.cut_at` says: the gutter found, else the middle; the middle; or the last cut made by hand.
pub fn cut(image: &Rgba, dpi: u32, options: &BookSplitOptions) -> GutterResult {
    let axis = default_axis(image.width, image.height);
    match options.cut_at {
        BookCutAt::Middle => manual(axis, 0.5, image.width, image.height),
        BookCutAt::SameAsLast => manual(
            axis,
            options.last_cut.unwrap_or(0.5),
            image.width,
            image.height,
        ),
        BookCutAt::Automatic => {
            find_gutter(image, dpi).unwrap_or_else(|| manual(axis, 0.5, image.width, image.height))
        }
    }
}

/// The axis a spread is cut along when no gutter says: across its longer side.
pub fn default_axis(width: usize, height: usize) -> GutterAxis {
    if width >= height {
        GutterAxis::Vertical
    } else {
        GutterAxis::Horizontal
    }
}

/// Where `image`, scanned at `dpi`, holds the gutter of an open book, in its pixels; `None` when it is not clear.
pub fn find_gutter(image: &Rgba, dpi: u32) -> Option<GutterResult> {
    if image.width == 0 || image.height == 0 {
        return None;
    }
    let gray = analysis_image(image, dpi);
    let found = find_gutter_in(&gray)?;
    Some(at_scale(&found, image.width, image.height, gray.scale))
}

/// The gray copy the gutter is looked for in: the analysis resolution, at most ANALYSIS_MAX_SIDE long.
pub fn analysis_image(image: &Rgba, dpi: u32) -> GrayImage {
    let gray = GrayImage::from_rgba(image, dpi.max(1));
    let longest = gray.width().max(gray.height());
    if longest <= ANALYSIS_MAX_SIDE {
        return gray;
    }
    let f = ANALYSIS_MAX_SIDE as f64 / longest as f64;
    let w = ((gray.width() as f64 * f).round() as usize).max(1);
    let h = ((gray.height() as f64 * f).round() as usize).max(1);
    gray.downsampled(w, h)
}

/// The gutter found on `gray` (an analysis image), in its pixels: the clearer of the two axes, the axis cutting the longer side
/// counting LONG_SIDE_BONUS times; `None` when neither has one.
pub fn find_gutter_in(gray: &GrayImage) -> Option<GutterCandidate> {
    let mut best: Option<GutterCandidate> = None;
    let mut best_score = 0.0;
    for candidate in candidates(gray) {
        let long_side = if candidate.axis == GutterAxis::Vertical {
            gray.width() > gray.height()
        } else {
            gray.height() > gray.width()
        };
        let score = candidate.confidence * if long_side { LONG_SIDE_BONUS } else { 1.0 };
        if best.is_none() || score > best_score {
            best = Some(candidate);
            best_score = score;
        }
    }
    best
}

/// The gutter each axis holds: the deepest shadow that passes, else the longest margin that passes, each only when the text does not
/// run along it. Vertical first.
pub fn candidates(gray: &GrayImage) -> Vec<GutterCandidate> {
    let mut found = Vec::with_capacity(2);
    for axis in [GutterAxis::Vertical, GutterAxis::Horizontal] {
        let profile = profile(gray, axis);
        if let Some(shadow) = find_shadow(&profile, gray.dpi).filter(|s| !runs_along_text(gray, s))
        {
            found.push(shadow);
        } else if let Some(margin) =
            find_margin(&profile, gray.dpi).filter(|m| !runs_along_text(gray, m))
        {
            found.push(margin);
        }
    }
    found
}

/// Whether the lines of text on `gray` run along `candidate`, judged with LINE_CHECK_BAND_INCHES either side of it blanked out to
/// paper: lines running down the page lie along a vertical cut, lines across it along a horizontal one. Unclear text tells nothing.
pub fn runs_along_text(gray: &GrayImage, candidate: &GutterCandidate) -> bool {
    let vertical = candidate.axis == GutterAxis::Vertical;
    let (w, h) = (gray.width(), gray.height());
    let length = if vertical { w } else { h };
    let band = LINE_CHECK_BAND_INCHES * gray.dpi;
    let from = (candidate.center - band).floor().max(0.0) as usize;
    let to = ((candidate.center + band).ceil().max(0.0) as usize).min(length);
    let mut pixels = gray.gray.data.clone();
    let paper = paper_value(gray);
    for i in from..to {
        if vertical {
            for y in 0..h {
                pixels[y * w + i] = paper;
            }
        } else {
            pixels[i * w..(i + 1) * w].fill(paper);
        }
    }
    let blanked = GrayImage {
        gray: Gray {
            width: w,
            height: h,
            data: pixels,
        },
        dpi: gray.dpi,
        scale: gray.scale,
    };
    let layout = estimate_text_layout(&blanked);
    if !layout.is_confident() {
        return false;
    }
    if vertical {
        layout.axis == TextAxis::Vertical
    } else {
        layout.axis == TextAxis::Horizontal
    }
}

/// The gray value that nine pixels in ten are no brighter than.
fn paper_value(gray: &GrayImage) -> u8 {
    let mut counts = [0u64; 256];
    for &v in &gray.gray.data {
        counts[v as usize] += 1;
    }
    let target = (0.9 * gray.gray.data.len() as f64) as u64;
    let mut seen = 0;
    for (v, n) in counts.iter().enumerate() {
        seen += n;
        if seen >= target {
            return v as u8;
        }
    }
    255
}

/// The profiles along `axis`: for each column (vertical) or row (horizontal) over the middle of the other axis, the mean gray and
/// the share of neighbouring pairs across the axis that differ by more than INK_STEP, both smoothed over SMOOTH_INCHES.
pub fn profile(gray: &GrayImage, axis: GutterAxis) -> GutterProfile {
    let vertical = axis == GutterAxis::Vertical;
    let (w, h) = (gray.width(), gray.height());
    let length = if vertical { w } else { h };
    let across = if vertical { h } else { w };
    let mut from = (across as f64 * BAND_FRACTION).floor() as usize;
    let mut to = (from + 2).max((across as f64 * (1.0 - BAND_FRACTION)).ceil() as usize);
    to = to.min(across);
    from = from.min(to.saturating_sub(2));
    let p = &gray.gray.data;
    let mut brightness = vec![0.0; length];
    let mut ink = vec![0.0; length];
    let at = |i: usize, j: usize| if vertical { p[j * w + i] } else { p[i * w + j] } as i32;
    for i in 0..length {
        let (mut sum, mut edges) = (0i64, 0usize);
        for j in from..to {
            let value = at(i, j);
            sum += value as i64;
            if j + 1 < to && (at(i, j + 1) - value).abs() > INK_STEP {
                edges += 1;
            }
        }
        let n = to - from;
        brightness[i] = sum as f64 / n as f64;
        ink[i] = if n > 1 {
            edges as f64 / (n - 1) as f64
        } else {
            0.0
        };
    }
    let box_width = smooth_width(gray.dpi);
    GutterProfile {
        axis,
        brightness: smoothed(&brightness, box_width),
        ink: smoothed(&ink, box_width),
    }
}

/// The smoothing box: SMOOTH_INCHES at `dpi`, at least MIN_SMOOTH_PIXELS, odd.
pub fn smooth_width(dpi: f64) -> usize {
    let b = MIN_SMOOTH_PIXELS.max((SMOOTH_INCHES * dpi).round() as usize);
    if b.is_multiple_of(2) { b + 1 } else { b }
}

/// The mean of each value and its neighbours in a box of `box_width` (odd), the box cut short at the ends.
pub fn smoothed(values: &[f64], box_width: usize) -> Vec<f64> {
    let (n, half) = (values.len(), box_width / 2);
    let mut prefix = vec![0.0; n + 1];
    for i in 0..n {
        prefix[i + 1] = prefix[i] + values[i];
    }
    (0..n)
        .map(|i| {
            let (a, b) = (i.saturating_sub(half), (i + half + 1).min(n));
            (prefix[b] - prefix[a]) / (b - a) as f64
        })
        .collect()
}

/// The deepest shadow in the search window that passes (see the constants): a darkest point with nothing darker within half the
/// widest shadow, a valley of a sensible width with little text at its bottom and text beside it, symmetric about the middle of the
/// spread's text when there is text on both sides. `None` when none passes.
pub fn find_shadow(profile: &GutterProfile, dpi: f64) -> Option<GutterCandidate> {
    let (m, e) = (&profile.brightness, &profile.ink);
    let n = profile.len();
    if n < 8 {
        return None;
    }
    let (lo, hi) = window(n);
    let paper = percentile_of(m, lo, hi + 1, PAPER_LEVEL_PERCENTILE);
    if paper <= 0.0 {
        return None;
    }
    let text_level = text_level(e);
    let text_middle = text_middle(e, text_level);
    let reach = ((MAX_SHADOW_WIDTH_FRACTION * n as f64 / 2.0) as usize).max(1);
    let min_width = MIN_SHADOW_WIDTH_INCHES * dpi;
    let max_width = MAX_SHADOW_WIDTH_FRACTION * n as f64;
    let mut best: Option<GutterCandidate> = None;
    for x in lo..=hi {
        let mut lowest = true;
        let mut j = x.saturating_sub(reach);
        while j <= (n - 1).min(x + reach) && lowest {
            if m[j] < m[x] || (j < x && m[j] == m[x]) {
                lowest = false;
            }
            j += 1;
        }
        if !lowest {
            continue;
        }
        let (mut left_shoulder, mut right_shoulder) = (0.0f64, 0.0f64);
        for &v in &m[x.saturating_sub(reach)..x] {
            left_shoulder = left_shoulder.max(v);
        }
        for &v in &m[x + 1..=(n - 1).min(x + reach)] {
            right_shoulder = right_shoulder.max(v);
        }
        let level = paper.min(left_shoulder.min(right_shoulder));
        if level <= 0.0 {
            continue;
        }
        let depth = (level - m[x]) / level;
        if depth < MIN_SHADOW_DEPTH {
            continue;
        }
        let half = m[x] + (level - m[x]) / 2.0;
        let (mut left, mut right) = (x, x);
        while left > 0 && m[left - 1] < half {
            left -= 1;
        }
        while right < n - 1 && m[right + 1] < half {
            right += 1;
        }
        if left == 0 || right == n - 1 {
            continue;
        }
        if (right - left + 1) as f64 > max_width {
            continue;
        }
        let broad = level * (1.0 - MIN_SHADOW_DEPTH / 2.0);
        let (mut broad_left, mut broad_right) = (x, x);
        while broad_left > 0 && m[broad_left - 1] < broad {
            broad_left -= 1;
        }
        while broad_right < n - 1 && m[broad_right + 1] < broad {
            broad_right += 1;
        }
        if ((broad_right - broad_left + 1) as f64) < min_width {
            continue;
        }
        if e[x] > SHADOW_INK_FRACTION * text_level {
            continue;
        }
        let floor = m[x] + BOTTOM_FRACTION * (level - m[x]);
        let (mut bottom_left, mut bottom_right) = (x, x);
        while bottom_left > 0 && m[bottom_left - 1] <= floor {
            bottom_left -= 1;
        }
        while bottom_right < n - 1 && m[bottom_right + 1] <= floor {
            bottom_right += 1;
        }
        let center = (bottom_left + bottom_right + 1) as f64 / 2.0;
        if !has_ink(e, left as i64, -1, text_level, dpi)
            && !has_ink(e, right as i64, 1, text_level, dpi)
        {
            continue;
        }
        let text_before = has_text(e, 0, left, text_level, dpi);
        let text_after = has_text(e, right + 1, n, text_level, dpi);
        if text_before && text_after {
            match text_middle {
                Some(middle) if (center - middle).abs() <= SHADOW_SYMMETRY_FRACTION * n as f64 => {}
                _ => continue,
            }
        } else if depth < ONE_SIDED_SHADOW_DEPTH {
            continue;
        }
        if best.is_none_or(|b| depth > b.confidence) {
            best = Some(GutterCandidate {
                axis: profile.axis,
                center,
                confidence: depth,
                kind: GutterKind::Shadow,
            });
        }
    }
    best
}

/// The longest blank run between the pages' text that passes: text below MARGIN_BLANK_FRACTION of the text level, at least
/// MIN_MARGIN_INCHES long, its middle in the search window and in the middle of the spread's text, as bright as paper, with text on
/// both sides. Its confidence is the run's share of the axis. `None` when none passes.
pub fn find_margin(profile: &GutterProfile, dpi: f64) -> Option<GutterCandidate> {
    let (m, e) = (&profile.brightness, &profile.ink);
    let n = profile.len();
    if n < 8 {
        return None;
    }
    let text_level = text_level(e);
    if text_level <= 0.0 {
        return None;
    }
    let (lo, hi) = window(n);
    let median = median_of(m, lo, hi + 1);
    let threshold = MARGIN_BLANK_FRACTION * text_level;
    let text_middle = text_middle(e, text_level)?;
    let start = (n as f64 * BAND_FRACTION).round() as usize;
    let end = (n as f64 * (1.0 - BAND_FRACTION)).round() as usize;
    let mut best: Option<GutterCandidate> = None;
    let mut i = start;
    while i < end {
        if e[i] >= threshold {
            i += 1;
            continue;
        }
        let run_start = i;
        while i < end && e[i] < threshold {
            i += 1;
        }
        let run_end = i - 1;
        let length = run_end - run_start + 1;
        let center = (run_start + run_end + 1) as f64 / 2.0;
        if (length as f64) < MIN_MARGIN_INCHES * dpi
            || center < lo as f64
            || center > (hi + 1) as f64
        {
            continue;
        }
        if (center - text_middle).abs() > MARGIN_SYMMETRY_FRACTION * length as f64 {
            continue;
        }
        let sum: f64 = m[run_start..=run_end].iter().sum();
        if sum / (length as f64) < MARGIN_PAPER_FRACTION * median {
            continue;
        }
        if !has_ink(e, run_start as i64, -1, text_level, dpi)
            || !has_ink(e, run_end as i64, 1, text_level, dpi)
        {
            continue;
        }
        let confidence = length as f64 / n as f64;
        if best.is_none_or(|b| confidence > b.confidence) {
            best = Some(GutterCandidate {
                axis: profile.axis,
                center,
                confidence,
                kind: GutterKind::Margin,
            });
        }
    }
    best
}

fn text_middle(ink: &[f64], text_level: f64) -> Option<f64> {
    if text_level <= 0.0 {
        return None;
    }
    let inked = MARGIN_INK_FRACTION * text_level;
    let first = ink.iter().position(|&v| v >= inked)?;
    let last = ink.iter().rposition(|&v| v >= inked)?;
    Some((first + last + 1) as f64 / 2.0)
}

fn window(n: usize) -> (usize, usize) {
    (
        (n as f64 * SEARCH_FROM).ceil() as usize,
        (n - 1).min((n as f64 * SEARCH_TO).floor() as usize),
    )
}

fn text_level(ink: &[f64]) -> f64 {
    let n = ink.len();
    let a = (n as f64 * BAND_FRACTION).round() as usize;
    let b = n.min((a + 1).max((n as f64 * (1.0 - BAND_FRACTION)).round() as usize));
    percentile_of(ink, a, b, TEXT_LEVEL_PERCENTILE)
}

fn has_ink(ink: &[f64], from: i64, direction: i64, text_level: f64, dpi: f64) -> bool {
    if text_level <= 0.0 {
        return false;
    }
    let span = ((SIDE_INCHES * dpi).round() as i64).max(1);
    let threshold = MARGIN_INK_FRACTION * text_level;
    let (mut counted, mut inked) = (0i64, 0i64);
    for k in 1..=span {
        let i = from + direction * k;
        if i < 0 || i >= ink.len() as i64 {
            break;
        }
        counted += 1;
        if ink[i as usize] >= threshold {
            inked += 1;
        }
    }
    counted > 0 && inked as f64 >= MIN_SIDE_INK * span as f64
}

fn has_text(ink: &[f64], from: usize, to: usize, text_level: f64, dpi: f64) -> bool {
    if text_level <= 0.0 {
        return false;
    }
    let threshold = MARGIN_INK_FRACTION * text_level;
    let span = ((SIDE_INCHES * dpi).round() as i64).max(1);
    let inked = ink[from.min(ink.len())..to.min(ink.len()).max(from.min(ink.len()))]
        .iter()
        .filter(|&&v| v >= threshold)
        .count();
    inked as f64 >= MIN_SIDE_INK * span as f64
}

fn percentile_of(values: &[f64], from: usize, to: usize, share: f64) -> f64 {
    if to <= from || to > values.len() {
        return 0.0;
    }
    let mut sorted = values[from..to].to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    sorted[(sorted.len() - 1).min((share * sorted.len() as f64) as usize)]
}

fn median_of(values: &[f64], from: usize, to: usize) -> f64 {
    if to <= from || to > values.len() {
        return 0.0;
    }
    let mut sorted = values[from..to].to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let c = sorted.len();
    if c % 2 == 1 {
        sorted[c / 2]
    } else {
        (sorted[c / 2 - 1] + sorted[c / 2]) / 2.0
    }
}

/// `candidate` (on an analysis image `scale` times the size of the scan) as a cut in the scan's pixels, kept at least one pixel
/// from either end.
pub fn at_scale(
    candidate: &GutterCandidate,
    width: usize,
    height: usize,
    scale: f64,
) -> GutterResult {
    let length = if candidate.axis == GutterAxis::Vertical {
        width
    } else {
        height
    };
    let s = if scale > 0.0 { scale } else { 1.0 };
    let position = (candidate.center / s).round() as i64;
    GutterResult {
        axis: candidate.axis,
        position: clamp_position(position, length),
        confidence: candidate.confidence,
        kind: candidate.kind,
    }
}

/// A cut placed by hand: at `fraction` (0 to 1) of the axis of a scan `width` x `height`.
pub fn manual(axis: GutterAxis, fraction: f64, width: usize, height: usize) -> GutterResult {
    let length = if axis == GutterAxis::Vertical {
        width
    } else {
        height
    };
    let f = if fraction.is_finite() {
        fraction.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let position = (f * length as f64).round() as i64;
    GutterResult {
        axis,
        position: clamp_position(position, length),
        confidence: 1.0,
        kind: GutterKind::Manual,
    }
}

fn clamp_position(position: i64, length: usize) -> usize {
    position.clamp(1, (length as i64 - 1).max(1)) as usize
}

/// The two parts of `image` cut at `gutter`, as they lie on the scan: left then right, or top then bottom. Together they are
/// exactly the scan. `None` when the scan is too small to split.
pub fn halves(image: &Rgba, gutter: &GutterResult) -> Option<(Rgba, Rgba)> {
    let vertical = gutter.axis == GutterAxis::Vertical;
    let length = if vertical { image.width } else { image.height };
    let at = clamp_position(gutter.position as i64, length) as f64;
    let (w, h) = (image.width as f64, image.height as f64);
    if vertical {
        Some((
            cropped(image, 0.0, 0.0, at, h)?,
            cropped(image, at, 0.0, w - at, h)?,
        ))
    } else {
        Some((
            cropped(image, 0.0, 0.0, w, at)?,
            cropped(image, 0.0, at, w, h - at)?,
        ))
    }
}

/// The pages of `image` cut at `gutter`, each turned `rotation_quarter_turns` quarter turns clockwise, in reading order: by where
/// they lie once turned, left before right (right before left with `right_to_left`), top before bottom. `None` when the scan is
/// too small to split.
pub fn split(
    image: &Rgba,
    gutter: &GutterResult,
    rotation_quarter_turns: i32,
    right_to_left: bool,
) -> Option<Vec<Rgba>> {
    let (first, second) = halves(image, gutter)?;
    let turns = normalized_turns(rotation_quarter_turns);
    let a = first.rotated_quarter_turns(turns);
    let b = second.rotated_quarter_turns(turns);
    Some(if first_part_leads(gutter.axis, turns, right_to_left) {
        vec![a, b]
    } else {
        vec![b, a]
    })
}

/// Whether the part before the cut (left, or top, on the scan) comes first once the spread is turned `quarter_turns` clockwise.
pub fn first_part_leads(axis: GutterAxis, quarter_turns: i32, right_to_left: bool) -> bool {
    // Clockwise, left goes to the top, the top to the right, the right to the bottom: 0 left, 1 top, 2 right, 3 bottom.
    let place =
        ((if axis == GutterAxis::Vertical { 0 } else { 1 }) + normalized_turns(quarter_turns)) % 4;
    match place {
        0 => !right_to_left,
        2 => right_to_left,
        1 => true,
        _ => false,
    }
}

/// The quarter turns clockwise the spread was turned in all to make its pages upright: the book's rotation, and the turn reading
/// the pages' text gave them when the two agree, or when only one page was turned. Pages turned different ways tell nothing.
pub fn total_turns(
    rotation_quarter_turns: i32,
    first: Option<UprightTurn>,
    second: Option<UprightTurn>,
) -> i32 {
    let a = first.filter(|t| !t.undone).map(|t| t.quarter_turns);
    let b = second.filter(|t| !t.undone).map(|t| t.quarter_turns);
    let extra = if a == b {
        a.unwrap_or(0)
    } else {
        match (a, b) {
            (None, Some(b)) => b,
            (Some(a), None) => a,
            _ => 0,
        }
    };
    normalized_turns(rotation_quarter_turns + extra)
}

/// The edge of a page cut from a spread that ran along the spine, turned with the page by the book's rotation. `None` for a page
/// not cut from a spread, or a whole one.
pub fn gutter_edge(spread: Option<&SpreadPart>, rotation_quarter_turns: i32) -> Option<PageEdge> {
    let spread = spread?;
    let (part, gutter) = (spread.part?, spread.gutter?);
    let edge = if gutter.axis == GutterAxis::Vertical {
        if part == 0 {
            PageEdge::Right
        } else {
            PageEdge::Left
        }
    } else if part == 0 {
        PageEdge::Bottom
    } else {
        PageEdge::Top
    };
    Some(edge.turned(rotation_quarter_turns))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_smoothing_box_is_odd() {
        assert_eq!(smooth_width(100.0), 5);
        assert_eq!(smooth_width(10.0), 3);
    }

    #[test]
    fn the_cut_is_kept_a_pixel_from_each_end() {
        let g = manual(GutterAxis::Vertical, 0.0, 400, 300);
        assert_eq!(g.position, 1);
        assert_eq!(
            manual(GutterAxis::Horizontal, f64::NAN, 400, 300).position,
            150
        );
        assert_eq!(manual(GutterAxis::Vertical, 2.0, 400, 300).position, 399);
    }

    #[test]
    fn a_tiny_scan_gives_nothing_rather_than_a_panic() {
        let image = Rgba::filled(1, 1, 255, 255, 255);
        assert!(find_gutter(&image, 100).is_none());
        let g = manual(GutterAxis::Vertical, 0.5, 1, 1);
        assert!(halves(&image, &g).is_none());
        assert!(find_gutter(&Rgba::new(0, 0, vec![]), 100).is_none());
    }

    #[test]
    fn a_halved_scan_is_exactly_the_scan() {
        let mut data = Vec::new();
        for i in 0..(10 * 6) {
            data.extend_from_slice(&[i as u8, 0, 0, 255]);
        }
        let image = Rgba::new(10, 6, data);
        let g = manual(GutterAxis::Vertical, 0.3, 10, 6);
        let (a, b) = halves(&image, &g).unwrap();
        assert_eq!((a.width, b.width, a.height), (3, 7, 6));
        assert_eq!(a.data[0], 0);
        assert_eq!(b.data[0], 3);
    }
}
