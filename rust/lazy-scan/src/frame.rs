use lazy_image::Rgba;

/// A camera frame made small for the page search: the frame is split into blocks of `step` x `step` pixels (the smallest
/// whole number that brings the long side to at most `max_long_side`) and each block gives one pixel, the mean of four of its
/// pixels (at a quarter and three quarters of the block each way), so the work is bounded by the small frame's size, not the
/// camera's. `bgra` says the frame's bytes come blue first. `None` for a frame that is empty or whose rows or bytes do not
/// add up.
pub fn downscaled(
    frame: &[u8],
    width: usize,
    height: usize,
    bytes_per_row: usize,
    max_long_side: usize,
    bgra: bool,
) -> Option<Rgba> {
    if width == 0 || height == 0 || max_long_side == 0 || bytes_per_row < width.checked_mul(4)? {
        return None;
    }
    let needed = bytes_per_row
        .checked_mul(height - 1)?
        .checked_add(width.checked_mul(4)?)?;
    if frame.len() < needed {
        return None;
    }
    let step = width.max(height).div_ceil(max_long_side).max(1);
    let out_width = (width / step).max(1);
    let out_height = (height / step).max(1);
    let near = step / 4;
    let far = 3 * step / 4;
    let mut data = vec![255u8; out_width * out_height * 4];
    for oy in 0..out_height {
        let y0 = (oy * step + near).min(height - 1);
        let y1 = (oy * step + far).min(height - 1);
        for ox in 0..out_width {
            let x0 = (ox * step + near).min(width - 1);
            let x1 = (ox * step + far).min(width - 1);
            let at = [
                y0 * bytes_per_row + x0 * 4,
                y0 * bytes_per_row + x1 * 4,
                y1 * bytes_per_row + x0 * 4,
                y1 * bytes_per_row + x1 * 4,
            ];
            let o = (oy * out_width + ox) * 4;
            for channel in 0..3 {
                let from = if bgra { 2 - channel } else { channel };
                let sum: u32 = at.iter().map(|&a| frame[a + from] as u32).sum();
                data[o + channel] = ((sum + 2) / 4) as u8;
            }
        }
    }
    Some(Rgba::new(out_width, out_height, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_frame_is_kept_with_its_channels_in_order() {
        // 2 x 1 pixels, rows padded to 12 bytes: blue first in, red first out
        let frame = [10, 20, 30, 255, 40, 50, 60, 255, 9, 9, 9, 9];
        let out = downscaled(&frame, 2, 1, 12, 480, true).unwrap();
        assert_eq!((out.width, out.height), (2, 1));
        assert_eq!(out.data, [30, 20, 10, 255, 60, 50, 40, 255]);
    }

    #[test]
    fn a_big_frame_takes_the_mean_of_four_pixels_a_block() {
        // 8 x 8 asks for step 2: each output pixel reads the block's pixels at 0 and 1 of each axis
        let mut frame = vec![0u8; 8 * 8 * 4];
        for (i, p) in frame.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            p.copy_from_slice(&[(i % 8) as u8 * 10, 0, 0, 255]);
        }
        let out = downscaled(&frame, 8, 8, 32, 4, false).unwrap();
        assert_eq!((out.width, out.height), (4, 4));
        assert_eq!(out.data[0], 5);
        assert_eq!(out.data[4], 25);
    }

    #[test]
    fn frames_that_do_not_add_up_give_nothing() {
        assert!(downscaled(&[0; 16], 2, 2, 4, 480, false).is_none());
        assert!(downscaled(&[0; 4], 2, 2, 8, 480, false).is_none());
        assert!(downscaled(&[0; 16], 0, 2, 8, 480, false).is_none());
        // sizes that overflow are refused, not wrapped
        let huge = usize::MAX / 2;
        assert!(downscaled(&[0; 16], huge, 2, huge, 480, false).is_none());
        assert!(downscaled(&[0; 16], 2, huge, 8, 480, false).is_none());
        assert!(downscaled(&[0; 16], usize::MAX, 2, usize::MAX, 480, false).is_none());
    }
}
