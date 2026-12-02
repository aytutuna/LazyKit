use crate::geometry::Point;
use crate::warp::catmull_rom;
use lazy_image::Rgba;

// What Lazy Scan's RgbaImage does to the scanner's pictures besides the warp: scaling, cropping and cutting out a rotated
// rectangle. The numbers follow its C# (the Swift copy draws with CoreGraphics, which the analyses are tolerant of).

/// The most pixels an output of these functions may have (about 1 GB of RGBA); a request for more gives `None`.
pub const MAX_OUTPUT_PIXELS: usize = 250_000_000;

fn pixel_count(width: usize, height: usize) -> Option<usize> {
    let n = width.checked_mul(height)?;
    (n <= MAX_OUTPUT_PIXELS).then_some(n)
}

/// A scaled copy. Making it smaller averages the pixels each new one covers (rounded down); making it larger samples
/// bilinearly with white beyond the edge. `None` for a size that is empty or too big.
pub fn resized(image: &Rgba, width: usize, height: usize) -> Option<Rgba> {
    if width == 0 || height == 0 || image.width == 0 || image.height == 0 {
        return None;
    }
    if width == image.width && height == image.height {
        return Some(image.clone());
    }
    pixel_count(width, height)?;
    let mut out = vec![0u8; width * height * 4];
    if width <= image.width && height <= image.height {
        let x_ratio = image.width as f64 / width as f64;
        let y_ratio = image.height as f64 / height as f64;
        for dy in 0..height {
            let sy0 = (dy as f64 * y_ratio) as usize;
            let sy1 = (sy0 + 1).max(
                image
                    .height
                    .min(((dy + 1) as f64 * y_ratio).ceil() as usize),
            );
            for dx in 0..width {
                let sx0 = (dx as f64 * x_ratio) as usize;
                let sx1 =
                    (sx0 + 1).max(image.width.min(((dx + 1) as f64 * x_ratio).ceil() as usize));
                let mut sum = [0u64; 4];
                let mut count = 0u64;
                for sy in sy0..sy1 {
                    let mut row = (sy * image.width + sx0) * 4;
                    for _ in sx0..sx1 {
                        for c in 0..4 {
                            sum[c] += image.data[row + c] as u64;
                        }
                        row += 4;
                        count += 1;
                    }
                }
                let di = (dy * width + dx) * 4;
                for c in 0..4 {
                    out[di + c] = (sum[c] / count) as u8;
                }
            }
        }
    } else {
        for dy in 0..height {
            let sy = (dy as f64 + 0.5) * image.height as f64 / height as f64 - 0.5;
            for dx in 0..width {
                let sx = (dx as f64 + 0.5) * image.width as f64 / width as f64 - 0.5;
                bilinear(
                    image,
                    sx,
                    sy,
                    [255, 255, 255],
                    &mut out[(dy * width + dx) * 4..][..4],
                );
            }
        }
    }
    Some(Rgba::new(width, height, out))
}

/// The part of `image` inside the rectangle (x, y, width, height), grown outward to whole pixels and kept inside the image;
/// `None` when nothing is left.
pub fn cropped(image: &Rgba, x: f64, y: f64, width: f64, height: f64) -> Option<Rgba> {
    let (x1, x2) = (x.min(x + width).floor(), x.max(x + width).ceil());
    let (y1, y2) = (y.min(y + height).floor(), y.max(y + height).ceil());
    let left = x1.max(0.0);
    let top = y1.max(0.0);
    let right = x2.min(image.width as f64);
    let bottom = y2.min(image.height as f64);
    if !(right > left && bottom > top) {
        return None;
    }
    let (x0, y0) = (left as usize, top as usize);
    let (w, h) = ((right - left) as usize, (bottom - top) as usize);
    if w < 1 || h < 1 {
        return None;
    }
    let mut out = Vec::with_capacity(w * h * 4);
    for row in 0..h {
        let start = ((y0 + row) * image.width + x0) * 4;
        out.extend_from_slice(&image.data[start..start + w * 4]);
    }
    Some(Rgba::new(w, h, out))
}

/// The rotated rectangle `width` x `height` (rounded) around `center`, turned by `angle_degrees` (clockwise on screen when
/// positive), cut out as an upright picture: output pixel (u, v), measured from the middle of the output, samples the source at
/// (cx + u cos a - v sin a, cy + u sin a + v cos a). Samples bicubically (Catmull-Rom), or bilinearly for measuring (no
/// overshoot at edges); beyond the source the colour is `fill`. `None` when the rounded size is empty or too big.
pub fn extract_rotated(
    image: &Rgba,
    center: Point,
    width: f64,
    height: f64,
    angle_degrees: f64,
    fill: [u8; 3],
    use_bilinear: bool,
) -> Option<Rgba> {
    if !(width.is_finite() && height.is_finite()) || image.width == 0 || image.height == 0 {
        return None;
    }
    let out_w = width.round();
    let out_h = height.round();
    if !(out_w >= 1.0
        && out_h >= 1.0
        && out_w <= MAX_OUTPUT_PIXELS as f64
        && out_h <= MAX_OUTPUT_PIXELS as f64)
    {
        return None;
    }
    let (out_w, out_h) = (out_w as usize, out_h as usize);
    pixel_count(out_w, out_h)?;
    let a = angle_degrees * std::f64::consts::PI / 180.0;
    let (sin, cos) = a.sin_cos();
    let mut out = vec![0u8; out_w * out_h * 4];
    for oy in 0..out_h {
        let v = oy as f64 - (out_h as f64 - 1.0) / 2.0;
        for ox in 0..out_w {
            let u = ox as f64 - (out_w as f64 - 1.0) / 2.0;
            let sx = center.x + u * cos - v * sin;
            let sy = center.y + u * sin + v * cos;
            // Region coordinates are continuous (pixel i spans [i, i + 1)); the samplers index pixel centres.
            let dest = &mut out[(oy * out_w + ox) * 4..][..4];
            if use_bilinear {
                bilinear(image, sx - 0.5, sy - 0.5, fill, dest);
            } else {
                catmull(image, sx - 0.5, sy - 0.5, fill, dest);
            }
        }
    }
    Some(Rgba::new(out_w, out_h, out))
}

fn round_byte(v: f64) -> u8 {
    v.round_ties_even().clamp(0.0, 255.0) as u8
}

fn catmull(image: &Rgba, sx: f64, sy: f64, fill: [u8; 3], dest: &mut [u8]) {
    let (fx0, fy0) = (sx.floor(), sy.floor());
    // a point far outside the picture only sees the fill
    if !(sx.is_finite() && sy.is_finite())
        || sx < -3.0
        || sy < -3.0
        || sx > image.width as f64 + 3.0
        || sy > image.height as f64 + 3.0
    {
        dest.copy_from_slice(&[fill[0], fill[1], fill[2], 255]);
        return;
    }
    let (x0, y0) = (fx0 as i64 - 1, fy0 as i64 - 1);
    let kx = catmull_rom(sx - fx0);
    let ky = catmull_rom(sy - fy0);
    let mut acc = [0f64; 4];
    for (j, ky) in ky.iter().enumerate() {
        let cy = y0 + j as i64;
        for (i, kx) in kx.iter().enumerate() {
            let cx = x0 + i as i64;
            let weight = kx * ky;
            if cx >= 0 && (cx as usize) < image.width && cy >= 0 && (cy as usize) < image.height {
                let si = (cy as usize * image.width + cx as usize) * 4;
                for c in 0..4 {
                    acc[c] += weight * image.data[si + c] as f64;
                }
            } else {
                acc[0] += weight * fill[0] as f64;
                acc[1] += weight * fill[1] as f64;
                acc[2] += weight * fill[2] as f64;
                acc[3] += weight * 255.0;
            }
        }
    }
    for c in 0..4 {
        dest[c] = round_byte(acc[c]);
    }
}

fn bilinear(image: &Rgba, sx: f64, sy: f64, fill: [u8; 3], dest: &mut [u8]) {
    if !(sx.is_finite() && sy.is_finite())
        || sx < -2.0
        || sy < -2.0
        || sx > image.width as f64 + 2.0
        || sy > image.height as f64 + 2.0
    {
        dest.copy_from_slice(&[fill[0], fill[1], fill[2], 255]);
        return;
    }
    let (x0, y0) = (sx.floor() as i64, sy.floor() as i64);
    let (fx, fy) = (sx - x0 as f64, sy - y0 as f64);
    let mut acc = [0f64; 4];
    for corner in 0..4i64 {
        let (cx, cy) = (x0 + (corner & 1), y0 + (corner >> 1));
        let wx = if corner & 1 == 0 { 1.0 - fx } else { fx };
        let wy = if corner >> 1 == 0 { 1.0 - fy } else { fy };
        let weight = wx * wy;
        if weight == 0.0 {
            continue;
        }
        if cx >= 0 && (cx as usize) < image.width && cy >= 0 && (cy as usize) < image.height {
            let si = (cy as usize * image.width + cx as usize) * 4;
            for c in 0..4 {
                acc[c] += weight * image.data[si + c] as f64;
            }
        } else {
            acc[0] += weight * fill[0] as f64;
            acc[1] += weight * fill[1] as f64;
            acc[2] += weight * fill[2] as f64;
            acc[3] += weight * 255.0;
        }
    }
    for c in 0..4 {
        dest[c] = round_byte(acc[c]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reds(width: usize, height: usize, values: &[u8]) -> Rgba {
        let mut data = vec![0u8; width * height * 4];
        for (i, v) in values.iter().enumerate() {
            data[i * 4] = *v;
            data[i * 4 + 3] = 255;
        }
        Rgba::new(width, height, data)
    }

    #[test]
    fn making_it_smaller_averages_and_rounds_down() {
        let image = reds(4, 2, &[0, 10, 20, 31, 40, 50, 60, 70]);
        let small = resized(&image, 2, 1).unwrap();
        assert_eq!([small.data[0], small.data[4]], [25, 45]);
        assert_eq!(small.data[3], 255);
    }

    #[test]
    fn a_crop_grows_outward_and_stays_inside() {
        let image = reds(4, 4, &[0; 16]);
        let c = cropped(&image, 0.5, 0.5, 2.2, 1.0).unwrap();
        assert_eq!((c.width, c.height), (3, 2));
        assert!(cropped(&image, 10.0, 10.0, 2.0, 2.0).is_none());
    }

    #[test]
    fn hostile_sizes_give_nothing_not_a_huge_allocation() {
        let image = reds(2, 2, &[1, 2, 3, 4]);
        assert!(resized(&image, 100_000, 100_000).is_none());
        assert!(
            extract_rotated(
                &image,
                Point::new(1.0, 1.0),
                1e12,
                5.0,
                0.0,
                [255; 3],
                false
            )
            .is_none()
        );
        assert!(
            extract_rotated(
                &image,
                Point::new(1.0, 1.0),
                f64::NAN,
                5.0,
                0.0,
                [255; 3],
                false
            )
            .is_none()
        );
        assert!(
            extract_rotated(&image, Point::new(1.0, 1.0), 0.2, 5.0, 0.0, [255; 3], false).is_none()
        );
    }

    #[test]
    fn an_upright_region_copies_the_pixels() {
        let image = reds(4, 4, &(0..16).map(|i| i as u8 * 10).collect::<Vec<_>>());
        let cut =
            extract_rotated(&image, Point::new(2.0, 2.0), 2.0, 2.0, 0.0, [255; 3], true).unwrap();
        assert_eq!(cut.data[0], 50);
    }
}
