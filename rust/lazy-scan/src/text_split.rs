use crate::bilevel::stride;
use crate::enhancer::{DEFAULT_THRESHOLD, LEVELS, black_share, level, paper_map};
use lazy_image::{Rgba, luma};

// A page cut into the two layers of a mixed-raster PDF page, as Lazy Scan's C# TextSplit did: a one-bit text mask at the page's
// own resolution and a low-resolution color background with the ink filled in from the paper around it.

/// The background's resolution in dots per inch.
pub const BACKGROUND_DPI: u32 = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextSplit {
    /// The ink as `bilevel` packs it (0 = ink), `width` x `height` pixels.
    pub mask: Vec<u8>,
    pub width: usize,
    pub height: usize,
    /// The page without its ink, about `BACKGROUND_DPI`; opaque.
    pub background: Rgba,
}

/// `image` scanned at `dpi`: a pixel is ink where it is below the share of the paper there that black and white makes black at
/// the default setting. Each background pixel is the mean of the pixels it covers that are neither ink nor next to ink (the soft
/// edge of a glyph); one with none takes the mean of the background pixels around it, ring by ring. `None` for an empty image.
pub fn split(image: &Rgba, dpi: u32) -> Option<TextSplit> {
    let (w, h) = (image.width, image.height);
    let gray = luma(image);
    let paper = paper_map(&gray)?;
    let black_below = (black_share(DEFAULT_THRESHOLD) * LEVELS as f64 + 0.5).floor() as usize;
    let row_bytes = stride(w);
    let mut mask = vec![0xFFu8; row_bytes * h];
    let mut ink = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            if level(gray.data[y * w + x] as f64, paper.value_at(x, y)) >= black_below {
                continue;
            }
            ink[y * w + x] = true;
            mask[y * row_bytes + (x >> 3)] &= !(0x80u8 >> (x & 7));
        }
    }
    let near = near_ink(&ink, w, h);

    let dpi = dpi.max(1) as u64;
    let scaled =
        |n: usize| (((n as u64 * BACKGROUND_DPI as u64 + dpi / 2) / dpi) as usize).clamp(1, n);
    let (bw, bh) = (scaled(w), scaled(h));
    let mut means = vec![0u8; bw * bh * 3];
    let mut known = vec![false; bw * bh];
    for by in 0..bh {
        let (y0, y1) = (by * h / bh, ((by + 1) * h / bh).max(by * h / bh + 1));
        for bx in 0..bw {
            let (x0, x1) = (bx * w / bw, ((bx + 1) * w / bw).max(bx * w / bw + 1));
            let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
            for y in y0..y1 {
                for x in x0..x1 {
                    if near[y * w + x] {
                        continue;
                    }
                    let i = (y * w + x) * 4;
                    r += image.data[i] as u64;
                    g += image.data[i + 1] as u64;
                    b += image.data[i + 2] as u64;
                    n += 1;
                }
            }
            if n == 0 {
                continue;
            }
            let o = by * bw + bx;
            known[o] = true;
            means[o * 3] = (r / n) as u8;
            means[o * 3 + 1] = (g / n) as u8;
            means[o * 3 + 2] = (b / n) as u8;
        }
    }
    fill_empty(&mut means, &mut known, bw, bh);

    let mut data = Vec::with_capacity(bw * bh * 4);
    for m in means.as_chunks::<3>().0 {
        data.extend_from_slice(&[m[0], m[1], m[2], 255]);
    }
    Some(TextSplit {
        mask,
        width: w,
        height: h,
        background: Rgba::new(bw, bh, data),
    })
}

// whether the pixel or one of its eight neighbors is ink
fn near_ink(ink: &[bool], w: usize, h: usize) -> Vec<bool> {
    let mut across = vec![false; w * h];
    for y in 0..h {
        let row = &ink[y * w..(y + 1) * w];
        for x in 0..w {
            across[y * w + x] = row[x.saturating_sub(1)..(x + 2).min(w)].iter().any(|&v| v);
        }
    }
    let mut near = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            near[y * w + x] = (y.saturating_sub(1)..(y + 2).min(h)).any(|ny| across[ny * w + x]);
        }
    }
    near
}

// Gives each cell with no value the mean of the cells around it that have one, ring by ring, until all have one (white when none
// does). A ring is every unknown cell next to a cell known before the ring began, so only the cells the last ring made known
// need looking at.
fn fill_empty(values: &mut [u8], known: &mut [bool], w: usize, h: usize) {
    if !known.iter().any(|&k| k) {
        values.fill(255);
        known.fill(true);
        return;
    }
    let mut fresh: Vec<usize> = (0..known.len()).filter(|&p| known[p]).collect();
    let mut queued = vec![false; known.len()];
    while !fresh.is_empty() {
        let mut ring = Vec::new();
        for &p in &fresh {
            let (x, y) = (p % w, p / w);
            for ny in y.saturating_sub(1)..(y + 2).min(h) {
                for nx in x.saturating_sub(1)..(x + 2).min(w) {
                    let q = ny * w + nx;
                    if !known[q] && !queued[q] {
                        queued[q] = true;
                        ring.push(q);
                    }
                }
            }
        }
        let mut means = Vec::with_capacity(ring.len());
        for &p in &ring {
            let (x, y) = (p % w, p / w);
            let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
            for ny in y.saturating_sub(1)..(y + 2).min(h) {
                for nx in x.saturating_sub(1)..(x + 2).min(w) {
                    let q = ny * w + nx;
                    if known[q] {
                        r += values[q * 3] as u32;
                        g += values[q * 3 + 1] as u32;
                        b += values[q * 3 + 2] as u32;
                        n += 1;
                    }
                }
            }
            means.push([(r / n) as u8, (g / n) as u8, (b / n) as u8]);
        }
        for (&p, m) in ring.iter().zip(&means) {
            values[p * 3..p * 3 + 3].copy_from_slice(m);
            known[p] = true;
        }
        fresh = ring;
    }
}

#[cfg(test)]
mod tests {
    use super::fill_empty;

    // the plain version: every pass looks at the whole grid
    fn fill_by_passes(values: &mut [u8], known: &mut [bool], w: usize, h: usize) {
        while known.iter().any(|&k| !k) {
            let mut found = Vec::new();
            for p in 0..w * h {
                if known[p] {
                    continue;
                }
                let (x, y) = ((p % w) as isize, (p / w) as isize);
                let (mut sum, mut n) = ([0u32; 3], 0u32);
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        let (nx, ny) = (x + dx, y + dy);
                        if nx < 0 || ny < 0 || nx >= w as isize || ny >= h as isize {
                            continue;
                        }
                        let q = ny as usize * w + nx as usize;
                        if known[q] {
                            for c in 0..3 {
                                sum[c] += values[q * 3 + c] as u32;
                            }
                            n += 1;
                        }
                    }
                }
                if n > 0 {
                    found.push((p, [0, 1, 2].map(|c| (sum[c] / n) as u8)));
                }
            }
            for (p, m) in found {
                values[p * 3..p * 3 + 3].copy_from_slice(&m);
                known[p] = true;
            }
        }
    }

    #[test]
    fn rings_fill_as_whole_passes_do() {
        let mut seed = 12345u32;
        let mut next = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed >> 16
        };
        for (w, h) in [(1, 1), (7, 5), (13, 9), (3, 40), (30, 30)] {
            for known_in_100 in [1, 3, 20] {
                let mut known: Vec<bool> =
                    (0..w * h).map(|_| next() % 100 < known_in_100).collect();
                if !known.iter().any(|&k| k) {
                    known[next() as usize % (w * h)] = true;
                }
                let values: Vec<u8> = (0..w * h * 3).map(|_| next() as u8).collect();
                let (mut a, mut ka) = (values.clone(), known.clone());
                let (mut b, mut kb) = (values, known);
                fill_empty(&mut a, &mut ka, w, h);
                fill_by_passes(&mut b, &mut kb, w, h);
                assert_eq!(a, b, "{w} x {h}, {known_in_100} in 100 known");
            }
        }
    }
}
