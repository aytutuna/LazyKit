#![allow(clippy::needless_range_loop)] // index loops kept as in the C# twin, so the two are easy to compare

use lazy_image::Rgba;

// The adjustments and the colour mode of a saved page, in the order and arithmetic of Lazy Scan's C# ImagePipeline: auto
// levels, brightness, contrast and saturation, sharpen or soften, descreen, faded colours, then the colour mode. The page goes
// through in bands of rows plus a halo of the rows the blurs reach into, so a band of doubles is alive at a time.

/// How a page is shown: the colour mode of the saved file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorMode {
    Color,
    Grayscale,
    BlackWhite,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Adjustments {
    pub auto_enhance: bool,
    /// -1 to 1, neutral 0.
    pub brightness: f64,
    /// 0.25 to 4, neutral 1.
    pub contrast: f64,
    /// 0 to 2, neutral 1.
    pub saturation: f64,
    /// -2 to 2, neutral 0; positive sharpens, negative softens.
    pub sharpness: f64,
    pub descreen: bool,
    pub restore_faded_colors: bool,
    /// 0 to 1, the luminance threshold of the black and white mode.
    pub black_white_threshold: f64,
    pub remove_specks: bool,
}

impl Default for Adjustments {
    fn default() -> Self {
        Adjustments {
            auto_enhance: false,
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            sharpness: 0.0,
            descreen: false,
            restore_faded_colors: false,
            black_white_threshold: 0.5,
            remove_specks: false,
        }
    }
}

impl Adjustments {
    pub fn is_identity(&self) -> bool {
        !self.auto_enhance
            && self.brightness == 0.0
            && self.contrast == 1.0
            && self.saturation == 1.0
            && self.sharpness == 0.0
            && !self.descreen
            && !self.restore_faded_colors
    }
}

/// The resolution the descreen blur is sized for when the caller has no page dpi.
pub const DEFAULT_DPI: u32 = 300;
const MIN_BLUR_SIGMA: f64 = 1e-3;
const FADED_CLIP: i32 = 5;
const FADED_MIN_SPAN: i32 = 64;
/// The largest resolution a descreen is run at: its blur is a kernel of about 18 samples per 300 dpi.
pub const MAX_DESCREEN_DPI: u32 = 9600;

fn descreen_sigma(dpi: u32) -> f64 {
    (dpi as f64 / 300.0).max(1.0)
}

fn speck_area(dpi: u32) -> usize {
    let scale = dpi as f64 / 300.0;
    ((4.0 * scale * scale).round() as usize).max(1)
}

fn soften_sigma(sharpness: f64) -> f64 {
    (-sharpness).min(2.0) * 2.0
}

fn blur_reach(sigma: f64) -> usize {
    if sigma >= MIN_BLUR_SIGMA {
        ((3.0 * sigma).ceil() as usize).max(1)
    } else {
        0
    }
}

fn halo_rows(settings: &Adjustments, dpi: u32) -> usize {
    let mut halo = 0;
    if settings.sharpness > 0.0 {
        halo += 1;
    } else if settings.sharpness < 0.0 {
        halo += blur_reach(soften_sigma(settings.sharpness));
    }
    if settings.descreen {
        halo += blur_reach(descreen_sigma(dpi)) + 1;
    }
    halo
}

/// `image` with `settings` applied and then `mode`; `None` when nothing is asked for (the page stays as it is). `dpi` sizes the
/// descreen and the speck removal.
pub fn apply(settings: &Adjustments, image: &Rgba, mode: ColorMode, dpi: u32) -> Option<Rgba> {
    apply_banded(settings, image, mode, dpi, 0)
}

/// As `apply`, with `band_rows` rows to a band (0: bands of about two million pixels).
pub fn apply_banded(
    settings: &Adjustments,
    image: &Rgba,
    mode: ColorMode,
    dpi: u32,
    band_rows: usize,
) -> Option<Rgba> {
    if settings.is_identity() && mode == ColorMode::Color {
        return None;
    }
    let (w, h) = (image.width, image.height);
    let src = &image.data;
    let mut output = vec![0u8; src.len()];
    let levels = if settings.auto_enhance {
        find_levels(src, w * h)
    } else {
        None
    };
    let halo = halo_rows(settings, dpi);
    let core_rows = if band_rows > 0 {
        band_rows
    } else {
        32.max((1 << 21) / w.max(1))
    };
    let capacity = h.min(core_rows + 2 * halo) * w;
    let mut band = Band {
        r: vec![0.0; capacity],
        g: vec![0.0; capacity],
        b: vec![0.0; capacity],
        scratch: vec![0.0; capacity],
        blurred: if settings.sharpness > 0.0 || settings.descreen {
            [
                vec![0.0; capacity],
                vec![0.0; capacity],
                vec![0.0; capacity],
            ]
        } else {
            [Vec::new(), Vec::new(), Vec::new()]
        },
    };
    let mut tables: Option<[[u8; 256]; 3]> = None;
    if settings.restore_faded_colors && mode == ColorMode::Color {
        let mut histograms = [[0u32; 256]; 3];
        sweep(
            settings,
            mode,
            dpi,
            levels,
            None,
            Some(&mut histograms),
            (src, &mut output),
            (w, h, core_rows, halo),
            &mut band,
        );
        tables = Some(faded_color_tables(&histograms));
    }
    sweep(
        settings,
        mode,
        dpi,
        levels,
        tables.as_ref(),
        None,
        (src, &mut output),
        (w, h, core_rows, halo),
        &mut band,
    );
    if settings.remove_specks && mode == ColorMode::BlackWhite {
        remove_specks(&mut output, w, h, speck_area(dpi));
    }
    Some(Rgba::new(w, h, output))
}

struct Band {
    r: Vec<f64>,
    g: Vec<f64>,
    b: Vec<f64>,
    scratch: Vec<f64>,
    blurred: [Vec<f64>; 3],
}

type Histograms = [[u32; 256]; 3];

#[allow(clippy::too_many_arguments)]
fn sweep(
    settings: &Adjustments,
    mode: ColorMode,
    dpi: u32,
    levels: Option<(f64, f64)>,
    tables: Option<&[[u8; 256]; 3]>,
    mut histograms: Option<&mut Histograms>,
    (src, output): (&[u8], &mut [u8]),
    (w, h, core_rows, halo): (usize, usize, usize, usize),
    band: &mut Band,
) {
    let mut y0 = 0;
    while y0 < h {
        let y1 = h.min(y0 + core_rows);
        let e0 = y0.saturating_sub(halo);
        let e1 = h.min(y1 + halo);
        let first = e0 * w * 4;
        let count = (e1 - e0) * w;
        for i in 0..count {
            band.r[i] = src[first + i * 4] as f64 / 255.0;
            band.g[i] = src[first + i * 4 + 1] as f64 / 255.0;
            band.b[i] = src[first + i * 4 + 2] as f64 / 255.0;
        }
        let from = (y0 - e0) * w;
        apply_band(
            settings,
            mode,
            dpi,
            levels,
            tables,
            histograms.as_deref_mut(),
            (from, (y1 - y0) * w),
            (w, e1 - e0),
            band,
        );
        if histograms.is_none() {
            let target = y0 * w * 4;
            for i in 0..(y1 - y0) * w {
                output[target + i * 4] = to_byte(band.r[from + i]);
                output[target + i * 4 + 1] = to_byte(band.g[from + i]);
                output[target + i * 4 + 2] = to_byte(band.b[from + i]);
                output[target + i * 4 + 3] = src[target + i * 4 + 3];
            }
        }
        y0 = y1;
    }
}

fn to_byte(v: f64) -> u8 {
    (v * 255.0).round_ties_even().clamp(0.0, 255.0) as u8
}

fn luma(r: f64, g: f64, b: f64) -> f64 {
    0.299 * r + 0.587 * g + 0.114 * b
}

#[allow(clippy::too_many_arguments)]
fn apply_band(
    settings: &Adjustments,
    mode: ColorMode,
    dpi: u32,
    levels: Option<(f64, f64)>,
    tables: Option<&[[u8; 256]; 3]>,
    histograms: Option<&mut Histograms>,
    (core_from, core_pixels): (usize, usize),
    (w, h): (usize, usize),
    band: &mut Band,
) {
    let count = w * h;
    let Band {
        r,
        g,
        b,
        scratch,
        blurred,
    } = band;
    if let Some((lo, gain)) = levels {
        for i in 0..count {
            r[i] = (r[i] - lo) * gain;
            g[i] = (g[i] - lo) * gain;
            b[i] = (b[i] - lo) * gain;
        }
    }
    if settings.brightness != 0.0 {
        let gain = 2f64.powf(settings.brightness * 1.5);
        for i in 0..count {
            r[i] *= gain;
            g[i] *= gain;
            b[i] *= gain;
        }
    }
    let additive = settings.brightness * 0.15;
    if additive != 0.0 || settings.contrast != 1.0 || settings.saturation != 1.0 {
        color_controls(
            r,
            g,
            b,
            count,
            additive,
            settings.contrast,
            settings.saturation,
        );
    }
    if settings.sharpness > 0.0 {
        sharpen(r, g, b, (w, h), settings.sharpness, blurred, scratch);
    } else if settings.sharpness < 0.0 {
        let radius = soften_sigma(settings.sharpness);
        gaussian_blur(r, w, h, radius, scratch);
        gaussian_blur(g, w, h, radius, scratch);
        gaussian_blur(b, w, h, radius, scratch);
    }
    if settings.descreen {
        let sigma = descreen_sigma(dpi);
        gaussian_blur(r, w, h, sigma, scratch);
        gaussian_blur(g, w, h, sigma, scratch);
        gaussian_blur(b, w, h, sigma, scratch);
        sharpen(r, g, b, (w, h), 0.4, blurred, scratch);
    }
    if settings.restore_faded_colors {
        if mode == ColorMode::Color {
            if let Some(histograms) = histograms {
                for (c, values) in [&*r, &*g, &*b].into_iter().enumerate() {
                    for &v in &values[core_from..core_from + core_pixels] {
                        histograms[c][to_byte(v) as usize] += 1;
                    }
                }
                return;
            }
            if let Some(tables) = tables {
                for (c, values) in [&mut *r, &mut *g, &mut *b].into_iter().enumerate() {
                    for v in &mut values[..count] {
                        *v = tables[c][to_byte(*v) as usize] as f64 / 255.0;
                    }
                }
            }
        }
        vibrance(r, g, b, count, 0.5);
        color_controls(r, g, b, count, 0.0, 1.05, 1.0);
    }
    match mode {
        ColorMode::Color => {}
        ColorMode::Grayscale => color_controls(r, g, b, count, 0.0, 1.0, 0.0),
        ColorMode::BlackWhite => {
            color_controls(r, g, b, count, 0.0, 1.0, 0.0);
            for i in 0..count {
                let v = if r[i] > settings.black_white_threshold {
                    1.0
                } else {
                    0.0
                };
                r[i] = v;
                g[i] = v;
                b[i] = v;
            }
        }
    }
}

fn color_controls(
    r: &mut [f64],
    g: &mut [f64],
    b: &mut [f64],
    count: usize,
    brightness: f64,
    contrast: f64,
    saturation: f64,
) {
    for i in 0..count {
        let mut pr = r[i] + brightness;
        let mut pg = g[i] + brightness;
        let mut pb = b[i] + brightness;
        if contrast != 1.0 {
            pr = (pr - 0.5) * contrast + 0.5;
            pg = (pg - 0.5) * contrast + 0.5;
            pb = (pb - 0.5) * contrast + 0.5;
        }
        if saturation != 1.0 {
            let y = luma(pr, pg, pb);
            pr = y + (pr - y) * saturation;
            pg = y + (pg - y) * saturation;
            pb = y + (pb - y) * saturation;
        }
        r[i] = pr;
        g[i] = pg;
        b[i] = pb;
    }
}

fn sharpen(
    r: &mut [f64],
    g: &mut [f64],
    b: &mut [f64],
    (w, h): (usize, usize),
    amount: f64,
    blurred: &mut [Vec<f64>; 3],
    scratch: &mut [f64],
) {
    let count = w * h;
    blurred[0][..count].copy_from_slice(&r[..count]);
    blurred[1][..count].copy_from_slice(&g[..count]);
    blurred[2][..count].copy_from_slice(&b[..count]);
    for channel in blurred.iter_mut() {
        blur_pass(channel, w, h, scratch);
    }
    for i in 0..count {
        r[i] += amount * (r[i] - blurred[0][i]);
        g[i] += amount * (g[i] - blurred[1][i]);
        b[i] += amount * (b[i] - blurred[2][i]);
    }
}

/// One edge-clamped [1 2 1] / 4 pass in each direction, in place.
fn blur_pass(channel: &mut [f64], w: usize, h: usize, tmp: &mut [f64]) {
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let left = channel[row + x.saturating_sub(1)];
            let mid = channel[row + x];
            let right = channel[row + (x + 1).min(w - 1)];
            tmp[row + x] = (left + 2.0 * mid + right) / 4.0;
        }
    }
    for y in 0..h {
        let row = y * w;
        let up = y.saturating_sub(1) * w;
        let down = (y + 1).min(h - 1) * w;
        for x in 0..w {
            channel[row + x] = (tmp[up + x] + 2.0 * tmp[row + x] + tmp[down + x]) / 4.0;
        }
    }
}

/// Separable Gaussian of standard deviation `sigma`, sampled over three sigma each way and clamped to the edge; each output
/// pixel adds its taps in order, as the C# does.
fn gaussian_blur(channel: &mut [f64], w: usize, h: usize, sigma: f64, tmp: &mut [f64]) {
    if sigma.is_nan() || sigma < MIN_BLUR_SIGMA {
        return;
    }
    let k = ((3.0 * sigma).ceil() as usize).max(1);
    let mut kernel = vec![0.0f64; 2 * k + 1];
    let mut sum = 0.0;
    for i in 0..kernel.len() {
        let d = i as f64 - k as f64;
        kernel[i] = (-(d * d) / (2.0 * sigma * sigma)).exp();
        sum += kernel[i];
    }
    for v in &mut kernel {
        *v /= sum;
    }
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let mut acc = 0.0;
            if x >= k && x + k < w {
                let start = row + x - k;
                for (j, weight) in kernel.iter().enumerate() {
                    acc += weight * channel[start + j];
                }
            } else {
                for (j, weight) in kernel.iter().enumerate() {
                    let at = (x as i64 + j as i64 - k as i64).clamp(0, w as i64 - 1) as usize;
                    acc += weight * channel[row + at];
                }
            }
            tmp[row + x] = acc;
        }
    }
    for y in 0..h {
        let row = y * w;
        channel[row..row + w].fill(0.0);
        for (j, weight) in kernel.iter().enumerate() {
            let source = (y as i64 + j as i64 - k as i64).clamp(0, h as i64 - 1) as usize * w;
            for x in 0..w {
                channel[row + x] += weight * tmp[source + x];
            }
        }
    }
}

fn vibrance(r: &mut [f64], g: &mut [f64], b: &mut [f64], count: usize, amount: f64) {
    for i in 0..count {
        let max_c = r[i].max(g[i].max(b[i]));
        let min_c = r[i].min(g[i].min(b[i]));
        let sat = max_c - min_c;
        let boost = 1.0 + amount * (1.0 - (sat * 2.0).clamp(0.0, 1.0));
        let y = luma(r[i], g[i], b[i]);
        r[i] = y + (r[i] - y) * boost;
        g[i] = y + (g[i] - y) * boost;
        b[i] = y + (b[i] - y) * boost;
    }
}

/// One 256-entry table per channel from its byte histogram: the channel is stretched between the values that leave 0.5 % of
/// the pixels outside, then a gamma moves its stretched median to the mean of the three medians.
fn faded_color_tables(histograms: &Histograms) -> [[u8; 256]; 3] {
    let mut lows = [0i32; 3];
    let mut highs = [255i32; 3];
    let mut medians = [0.0f64; 3];
    for c in 0..3 {
        let hist = &histograms[c];
        let total: i64 = hist.iter().map(|&n| n as i64).sum();
        let skip = total * FADED_CLIP as i64 / 1000;
        let (mut low, mut high, mut median) = (0i32, 255i32, 0i32);
        let mut sum = 0i64;
        for v in 0..256 {
            sum += hist[v] as i64;
            if sum > skip {
                low = v as i32;
                break;
            }
        }
        sum = 0;
        for v in (0..256).rev() {
            sum += hist[v] as i64;
            if sum > skip {
                high = v as i32;
                break;
            }
        }
        sum = 0;
        for v in 0..256 {
            sum += hist[v] as i64;
            if sum * 2 >= total {
                median = v as i32;
                break;
            }
        }
        if high - low >= FADED_MIN_SPAN {
            lows[c] = low;
            highs[c] = high;
        }
        let span = (highs[c] - lows[c]) as f64;
        medians[c] = ((median - lows[c]) as f64 / span).clamp(0.0, 1.0);
    }
    let target = (medians[0] + medians[1] + medians[2]) / 3.0;
    let mut tables = [[0u8; 256]; 3];
    for c in 0..3 {
        let mut gamma = 1.0;
        if medians[c] > 0.02 && medians[c] < 0.98 && target > 0.02 && target < 0.98 {
            gamma = (target.ln() / medians[c].ln()).clamp(0.7, 1.4);
        }
        let span = (highs[c] - lows[c]) as f64;
        for v in 0..256 {
            let t = ((v as i32 - lows[c]) as f64 / span).clamp(0.0, 1.0);
            tables[c][v] = (t.powf(gamma) * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    tables
}

/// The offset and gain that stretch all channels so the page's 1st and 99th luminance percentiles reach 0 and 1; `None` for a
/// nearly flat page.
fn find_levels(pixels: &[u8], count: usize) -> Option<(f64, f64)> {
    if count == 0 {
        return None;
    }
    let mut histogram = vec![0u32; 255 * 1000 + 1];
    for i in 0..count {
        let at = 299 * pixels[i * 4] as usize
            + 587 * pixels[i * 4 + 1] as usize
            + 114 * pixels[i * 4 + 2] as usize;
        histogram[at] += 1;
    }
    let lo = luma_at_rank(&histogram, (count as f64 * 0.01) as usize);
    let hi = luma_at_rank(&histogram, (count - 1).min((count as f64 * 0.99) as usize));
    if hi - lo < 0.05 {
        return None;
    }
    Some((lo, 1.0 / (hi - lo)))
}

fn luma_at_rank(histogram: &[u32], rank: usize) -> f64 {
    let mut seen = 0usize;
    for (v, &n) in histogram.iter().enumerate() {
        seen += n as usize;
        if seen > rank {
            return v as f64 / 255000.0;
        }
    }
    1.0
}

/// Dark components (4-connected) of at most `max_area` pixels turned white, on a black and white page where every pixel is 0
/// or 255.
fn remove_specks(rgba: &mut [u8], w: usize, h: usize, max_area: usize) {
    let mut seen = vec![false; w * h];
    let mut component = Vec::new();
    let mut stack = Vec::new();
    for start in 0..w * h {
        if rgba[start * 4] != 0 || seen[start] {
            continue;
        }
        let mut area = 0usize;
        component.clear();
        stack.push(start);
        seen[start] = true;
        while let Some(i) = stack.pop() {
            area += 1;
            if area <= max_area {
                component.push(i);
            }
            let (x, y) = (i % w, i / w);
            let mut visit = |n: usize| {
                if rgba[n * 4] == 0 && !seen[n] {
                    seen[n] = true;
                    stack.push(n);
                }
            };
            if x > 0 {
                visit(i - 1);
            }
            if x < w - 1 {
                visit(i + 1);
            }
            if y > 0 {
                visit(i - w);
            }
            if y < h - 1 {
                visit(i + w);
            }
        }
        if area > max_area {
            continue;
        }
        for &i in &component {
            rgba[i * 4] = 255;
            rgba[i * 4 + 1] = 255;
            rgba[i * 4 + 2] = 255;
        }
    }
}
