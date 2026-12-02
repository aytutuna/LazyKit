//! Open books and magazines scanned on the glass: finding the gutter and cutting the spread into its pages.

use crate::{ScanError, ScanImage, invalid, rgba};
use lazy_image::Rgba;
use lazy_scan::book_splitter::{
    self, BookCutAt, BookSplitOptions, GutterAxis, GutterKind, GutterResult,
};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum BookAxis {
    /// Up and down the scan: the two pages lie side by side.
    Vertical,
    /// Across the scan: the two pages lie one above the other.
    Horizontal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum BookGutterKind {
    Shadow,
    Margin,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum BookCut {
    Automatic,
    Middle,
    SameAsLast,
}

/// Where a spread is cut: `position` pixels from the scan's left (or top) edge.
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct BookGutter {
    pub axis: BookAxis,
    pub position: u32,
    pub confidence: f64,
    pub kind: BookGutterKind,
}

#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct BookOptions {
    pub rotation_quarter_turns: i32,
    pub right_to_left: bool,
    pub cut_at: BookCut,
    pub last_cut: Option<f64>,
}

impl From<GutterResult> for BookGutter {
    fn from(g: GutterResult) -> Self {
        BookGutter {
            axis: match g.axis {
                GutterAxis::Vertical => BookAxis::Vertical,
                GutterAxis::Horizontal => BookAxis::Horizontal,
            },
            position: g.position as u32,
            confidence: g.confidence,
            kind: match g.kind {
                GutterKind::Shadow => BookGutterKind::Shadow,
                GutterKind::Margin => BookGutterKind::Margin,
                GutterKind::Manual => BookGutterKind::Manual,
            },
        }
    }
}

impl From<BookGutter> for GutterResult {
    fn from(g: BookGutter) -> Self {
        GutterResult {
            axis: match g.axis {
                BookAxis::Vertical => GutterAxis::Vertical,
                BookAxis::Horizontal => GutterAxis::Horizontal,
            },
            position: g.position as usize,
            confidence: g.confidence,
            kind: match g.kind {
                BookGutterKind::Shadow => GutterKind::Shadow,
                BookGutterKind::Margin => GutterKind::Margin,
                BookGutterKind::Manual => GutterKind::Manual,
            },
        }
    }
}

fn image(i: lazy_image::Rgba) -> ScanImage {
    ScanImage {
        width: i.width as u32,
        height: i.height as u32,
        pixels: i.data,
    }
}

/// A scan of an open book, held once so that the calls below do not each copy it across the binding.
#[derive(uniffi::Object)]
pub struct BookScan {
    image: Rgba,
    dpi: u32,
}

#[uniffi::export]
impl BookScan {
    /// `scan` made at `dpi` (RGBA, four bytes a pixel).
    #[uniffi::constructor]
    pub fn new(scan: ScanImage, dpi: u32) -> Result<Arc<Self>, ScanError> {
        Ok(Arc::new(BookScan {
            image: rgba(scan)?,
            dpi: dpi.max(1),
        }))
    }

    /// Where the scan holds the gutter of an open book; `None` when it is not clear.
    pub fn find_gutter(&self) -> Result<Option<BookGutter>, ScanError> {
        Ok(book_splitter::find_gutter(&self.image, self.dpi).map(Into::into))
    }

    /// The cut of the spread as `options.cut_at` says: the gutter found, else the middle; the middle; or the last cut by hand.
    pub fn cut(&self, options: BookOptions) -> Result<BookGutter, ScanError> {
        let options = BookSplitOptions {
            rotation_quarter_turns: options.rotation_quarter_turns,
            right_to_left: options.right_to_left,
            straightens: false,
            cut_at: match options.cut_at {
                BookCut::Automatic => BookCutAt::Automatic,
                BookCut::Middle => BookCutAt::Middle,
                BookCut::SameAsLast => BookCutAt::SameAsLast,
            },
            last_cut: options.last_cut,
        };
        Ok(book_splitter::cut(&self.image, self.dpi, &options).into())
    }

    /// The pages of the spread cut at `gutter`, each turned `rotation_quarter_turns` clockwise, in reading order.
    pub fn split(
        &self,
        gutter: BookGutter,
        rotation_quarter_turns: i32,
        right_to_left: bool,
    ) -> Result<Vec<ScanImage>, ScanError> {
        let pages = book_splitter::split(
            &self.image,
            &gutter.into(),
            rotation_quarter_turns,
            right_to_left,
        )
        .ok_or_else(|| invalid("the scan is too small to split"))?;
        Ok(pages.into_iter().map(image).collect())
    }
}

/// A cut placed by hand at `fraction` (0 to 1) along the axis of a scan `width` x `height`.
#[uniffi::export]
pub fn manual_book_gutter(
    axis: BookAxis,
    fraction: f64,
    width: u32,
    height: u32,
) -> Result<BookGutter, ScanError> {
    let axis = match axis {
        BookAxis::Vertical => GutterAxis::Vertical,
        BookAxis::Horizontal => GutterAxis::Horizontal,
    };
    Ok(book_splitter::manual(axis, fraction, width as usize, height as usize).into())
}

/// Whether the part before the cut (left, or top) comes first once the spread is turned `quarter_turns` clockwise.
#[uniffi::export]
pub fn book_first_part_leads(
    axis: BookAxis,
    quarter_turns: i32,
    right_to_left: bool,
) -> Result<bool, ScanError> {
    let axis = match axis {
        BookAxis::Vertical => GutterAxis::Vertical,
        BookAxis::Horizontal => GutterAxis::Horizontal,
    };
    Ok(book_splitter::first_part_leads(
        axis,
        quarter_turns,
        right_to_left,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(w: u32, h: u32) -> ScanImage {
        ScanImage {
            width: w,
            height: h,
            pixels: vec![255; (w * h * 4) as usize],
        }
    }

    #[test]
    fn a_blank_scan_is_cut_in_the_middle_and_split_in_two() {
        let scan = BookScan::new(plain(40, 20), 100).unwrap();
        assert!(scan.find_gutter().unwrap().is_none());
        let options = BookOptions {
            rotation_quarter_turns: 0,
            right_to_left: false,
            cut_at: BookCut::Automatic,
            last_cut: None,
        };
        let gutter = scan.cut(options).unwrap();
        assert_eq!(
            (gutter.axis, gutter.position, gutter.kind),
            (BookAxis::Vertical, 20, BookGutterKind::Manual)
        );
        let pages = scan.split(gutter, 0, false).unwrap();
        assert_eq!(pages.len(), 2);
        assert_eq!((pages[0].width, pages[1].width), (20, 20));
    }

    #[test]
    fn bad_input_is_an_error_not_a_panic() {
        let bad = ScanImage {
            width: 4,
            height: 4,
            pixels: vec![0; 3],
        };
        assert!(BookScan::new(bad, 100).is_err());
        let gutter = manual_book_gutter(BookAxis::Vertical, 0.5, 1, 5).unwrap();
        assert!(
            BookScan::new(plain(1, 5), 100)
                .unwrap()
                .split(gutter, 0, false)
                .is_err()
        );
    }
}
