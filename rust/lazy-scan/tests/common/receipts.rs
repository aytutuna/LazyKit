// Lazy Scan's TestPages receipts: thermal receipts laid on a glass of 8.5 x 11.7 in at 100 dpi, drawn with integer arithmetic.
use super::pages::{Rng, Turn, clamp, floor_div};
use lazy_image::{Gray, Rgba};
use lazy_scan::gray_image::GrayImage;

pub const BED_WIDTH: usize = 850;
pub const BED_HEIGHT: usize = 1170;

/// A receipt's own pixels, before it is laid on a bed.
pub struct Sheet {
    pub pixels: Vec<u8>,
    pub width: usize,
    pub height: usize,
}

/// A receipt laid on the bed: its center (in pixels) and its turn, clockwise on screen.
pub struct Placed {
    pub sheet: Sheet,
    pub cx: i64,
    pub cy: i64,
    pub turn: Turn,
}

pub fn placed(sheet: Sheet, cx: i64, cy: i64, turn: Turn) -> Placed {
    Placed {
        sheet,
        cx,
        cy,
        turn,
    }
}

/// `width` x `height` px of `paper` with noise and `lines` lines of print every 18 px from 0.3 in down, 0.2 in from the sides: items
/// from the left (2 to 4 words) and, on every other line, a price of 4 glyphs against the right margin, `price_gap` px or more after
/// the items.
pub fn receipt(
    width: usize,
    height: usize,
    paper: i64,
    ink: u8,
    lines: usize,
    seed: u32,
    price_gap: usize,
) -> Sheet {
    let mut rng = Rng::new(seed);
    let mut p: Vec<u8> = (0..width * height)
        .map(|_| clamp(paper + rng.noise()))
        .collect();
    let mut text = Rng::new(seed ^ 0x3EC3_E1F7);
    let price_x = width - 20 - 4 * 7;
    let items_end = if price_gap > 0 {
        price_x - price_gap
    } else {
        width - 20
    };
    for line in 0..lines {
        let y = 30 + line * 18;
        if y + 9 > height {
            break;
        }
        let mut x = 20;
        let words = 2 + text.below(3);
        for _ in 0..words {
            let glyphs = 2 + text.below(5);
            if x + glyphs * 7 > items_end {
                break;
            }
            x = glyphs_at(&mut p, width, x, y, glyphs, ink, &mut text) + 7;
        }
        if line % 2 == 1 {
            glyphs_at(&mut p, width, price_x, y, 4, ink, &mut text);
        }
    }
    Sheet {
        pixels: p,
        width,
        height,
    }
}

fn glyphs_at(
    p: &mut [u8],
    pitch: usize,
    mut x: usize,
    y: usize,
    glyphs: usize,
    ink: u8,
    rng: &mut Rng,
) -> usize {
    const PICKS: [u32; 10] = [
        0b00111, 0b01011, 0b01101, 0b01110, 0b10011, 0b10101, 0b10110, 0b11001, 0b11010, 0b11100,
    ];
    let mut bar = |bx: usize, by: usize, bw: usize, bh: usize| {
        for py in by..by + bh {
            for px in bx..bx + bw {
                p[py * pitch + px] = ink;
            }
        }
    };
    for _ in 0..glyphs {
        let bits = PICKS[rng.below(10)];
        if bits & 1 != 0 {
            bar(x, y, 1, 9);
        }
        if bits & 2 != 0 {
            bar(x + 4, y, 1, 9);
        }
        if bits & 4 != 0 {
            bar(x, y, 5, 1);
        }
        if bits & 8 != 0 {
            bar(x, y + 4, 5, 1);
        }
        if bits & 16 != 0 {
            bar(x, y + 8, 5, 1);
        }
        x += 7;
    }
    x
}

/// The receipt's pixel at bed pixel (x, y), or `None` when the receipt does not cover it.
fn sheet_pixel(r: &Placed, x: usize, y: usize) -> Option<i64> {
    let (sw, sh) = (r.sheet.width as i64, r.sheet.height as i64);
    let dx = 2 * (x as i64 - r.cx) + 1;
    let dy = 2 * (y as i64 - r.cy) + 1;
    let u = dx * r.turn.cos + dy * r.turn.sin;
    let v = -dx * r.turn.sin + dy * r.turn.cos;
    let (half_w, half_h) = (sw * 65536, sh * 65536);
    if u.abs() >= half_w || v.abs() >= half_h {
        return None;
    }
    let sx = floor_div(u + half_w, 2 * 65536);
    let sy = floor_div(v + half_h, 2 * 65536);
    Some(r.sheet.pixels[(sy * sw + sx) as usize] as i64)
}

/// The 850 x 1170 glass (`backdrop` with noise) with the receipts laid on it, each turned about its center (nearest pixel).
pub fn receipt_bed(backdrop: i64, seed: u32, receipts: &[Placed]) -> GrayImage {
    let mut p = vec![0u8; BED_WIDTH * BED_HEIGHT];
    let mut noise = Rng::new(seed);
    for y in 0..BED_HEIGHT {
        for x in 0..BED_WIDTH {
            let mut value = backdrop + noise.noise();
            for r in receipts {
                if let Some(v) = sheet_pixel(r, x, y) {
                    value = v;
                }
            }
            p[y * BED_WIDTH + x] = clamp(value);
        }
    }
    GrayImage::new(
        Gray {
            width: BED_WIDTH,
            height: BED_HEIGHT,
            data: p,
        },
        100.0,
    )
}

/// The bed pixels where the receipt's print (pixels at or below `ink`) lands.
pub fn print_on_bed(r: &Placed, ink: u8) -> Vec<(f64, f64)> {
    let mut points = Vec::new();
    for y in 0..BED_HEIGHT {
        for x in 0..BED_WIDTH {
            if sheet_pixel(r, x, y).is_some_and(|v| v <= ink as i64) {
                points.push((x as f64 + 0.5, y as f64 + 0.5));
            }
        }
    }
    points
}

/// A 3 x 4 in receipt at 100 dpi: paper darkening from 0.95 at the top to 0.80 at the bottom, with print at 0.62.
pub fn faded_receipt() -> Rgba {
    let (w, h) = (300usize, 400usize);
    let mut gray = vec![0u8; w * h];
    for y in 0..h {
        let paper = ((242 * (h - 1 - y) + 204 * y) / (h - 1)) as u8;
        gray[y * w..(y + 1) * w].fill(paper);
    }
    let mut rng = Rng::new(0xFADE_0001);
    for line in 0..20 {
        let y = 20 + line * 18;
        let mut x = 20;
        while x < w - 40 {
            let length = 5 + rng.below(30);
            for py in y..y + 6 {
                for px in x..(w - 20).min(x + length) {
                    gray[py * w + px] = 158;
                }
            }
            x += length + 8 + rng.below(10);
        }
    }
    let mut data = Vec::with_capacity(w * h * 4);
    for g in gray {
        data.extend_from_slice(&[g, g, g, 255]);
    }
    Rgba::new(w, h, data)
}
