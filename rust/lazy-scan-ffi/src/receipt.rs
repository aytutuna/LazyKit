//! Receipts lying on the glass: finding them, cutting them out and making their print easy to read, and the date printed on one.

use crate::flatbed::{ScanRegion, finite_region, out};
use crate::{ScanError, ScanImage, image, invalid, rgba};
use lazy_image::Rgba;
use lazy_scan::document_date::{self, DocumentDate};
use lazy_scan::receipt::{self, ReceiptBasis, ReceiptOptions};
use lazy_scan::receipt_date;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ReceiptEdges {
    /// The paper stands out from the lid: the receipt is cut along its own edges.
    Paper,
    /// The paper does not stand out: the receipt is cut around its print, with a margin.
    Text,
}

#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct FoundReceipt {
    pub region: ScanRegion,
    pub edges: ReceiptEdges,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ReceiptSearch {
    #[uniffi(default = 12)]
    pub max_receipts: u32,
    /// The scan holds one receipt (a sheet from the feeder): everything printed on it is one receipt.
    #[uniffi(default = false)]
    pub single_receipt: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ReceiptsFound {
    pub receipts: Vec<FoundReceipt>,
    /// Receipts that were found but not taken, because more than `max_receipts` were found (the smallest go first).
    pub left_out: u32,
}

/// A calendar day with no time and no time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ReceiptDate {
    pub year: i32,
    pub month: i32,
    pub day: i32,
}

impl From<DocumentDate> for ReceiptDate {
    fn from(d: DocumentDate) -> Self {
        ReceiptDate {
            year: d.year,
            month: d.month,
            day: d.day,
        }
    }
}

impl ReceiptDate {
    /// The day, when it exists in the calendar.
    fn checked(self) -> Result<DocumentDate, ScanError> {
        DocumentDate::try_create(self.year, self.month, self.day)
            .ok_or_else(|| invalid("the date is not a day of the calendar"))
    }
}

/// A scan of the glass with receipts on it, held once so that the calls below do not each copy it across the binding.
#[derive(uniffi::Object)]
pub struct ReceiptScan {
    image: Rgba,
    dpi: u32,
}

#[uniffi::export]
impl ReceiptScan {
    /// `scan` made at `dpi` (RGBA, four bytes a pixel).
    #[uniffi::constructor]
    pub fn new(scan: ScanImage, dpi: u32) -> Result<Arc<Self>, ScanError> {
        Ok(Arc::new(ReceiptScan {
            image: rgba(scan)?,
            dpi: dpi.max(1),
        }))
    }

    /// The receipts on the glass, top to bottom and left to right, in the scan's pixels.
    pub fn find(&self, search: ReceiptSearch) -> Result<ReceiptsFound, ScanError> {
        let options = ReceiptOptions {
            max_receipts: search.max_receipts as usize,
            single_receipt: search.single_receipt,
        };
        let (found, left_out) = receipt::find_counting(&self.image, self.dpi, &options);
        Ok(ReceiptsFound {
            receipts: found
                .into_iter()
                .map(|f| FoundReceipt {
                    region: out(f.region),
                    edges: match f.basis {
                        ReceiptBasis::Paper => ReceiptEdges::Paper,
                        ReceiptBasis::Text => ReceiptEdges::Text,
                    },
                })
                .collect(),
            left_out: left_out as u32,
        })
    }

    /// One receipt cut out and turned upright; outside the scan is white. `None` when nothing is left.
    pub fn extract(&self, region: ScanRegion) -> Result<Option<ScanImage>, ScanError> {
        let region = finite_region(region)?;
        Ok(receipt::extract(&self.image, &region).map(image))
    }

    /// One receipt cut out, turned upright and made easy to read (gray, the paper white, the print dark): what is saved of it.
    pub fn extract_enhanced(&self, region: ScanRegion) -> Result<Option<ScanImage>, ScanError> {
        let region = finite_region(region)?;
        Ok(receipt::extract_enhanced(&self.image, &region, self.dpi).map(image))
    }
}

/// `receipt` (scanned at `dpi`) made easy to read: gray, the same size.
#[uniffi::export]
pub fn enhance_receipt(receipt: ScanImage, dpi: u32) -> Result<ScanImage, ScanError> {
    Ok(image(receipt::enhance(&rgba(receipt)?, dpi)))
}

/// The pieces of a receipt one under the other as one image at the widest piece's width.
#[uniffi::export]
pub fn stack_receipt_pieces(pieces: Vec<ScanImage>) -> Result<ScanImage, ScanError> {
    let pieces = pieces
        .into_iter()
        .map(rgba)
        .collect::<Result<Vec<_>, _>>()?;
    if pieces.is_empty() {
        return Err(invalid("there is no piece to stack"));
    }
    receipt::stack(&pieces)
        .map(image)
        .ok_or_else(|| invalid("the pieces are too large to stack"))
}

/// The date a receipt was issued, read from its text (the OCR lines in reading order); `None` when none is found. `prefer_day_first`
/// and `year_first` say how the user's region writes a short date.
#[uniffi::export]
pub fn find_receipt_date(
    lines: Vec<String>,
    today: ReceiptDate,
    prefer_day_first: bool,
    year_first: bool,
) -> Result<Option<ReceiptDate>, ScanError> {
    Ok(
        receipt_date::find_date(&lines, today.checked()?, prefer_day_first, year_first)
            .map(Into::into),
    )
}

/// A date typed as year-month-day ("2026-03-12"); `None` when it is empty or not a real day.
#[uniffi::export]
pub fn parse_receipt_date(text: String) -> Result<Option<ReceiptDate>, ScanError> {
    Ok(document_date::parse_date(&text).map(Into::into))
}

/// The date one PDF of several receipts is named by: the earliest found; `None` when none was.
#[uniffi::export]
pub fn earliest_receipt_date(
    dates: Vec<Option<ReceiptDate>>,
) -> Result<Option<ReceiptDate>, ScanError> {
    let dates = dates
        .into_iter()
        .map(|d| d.map(ReceiptDate::checked).transpose())
        .collect::<Result<Vec<_>, _>>()?;
    Ok(document_date::combined_date(&dates).map(Into::into))
}

/// Whether a short date pattern ("dd.MM.yyyy") puts the day before the month.
#[uniffi::export]
pub fn short_date_puts_day_first(pattern: String) -> Result<bool, ScanError> {
    Ok(receipt_date::prefers_day_first(&pattern))
}

/// Whether a short date pattern ("yyyy-MM-dd") puts the year first.
#[uniffi::export]
pub fn short_date_puts_year_first(pattern: String) -> Result<bool, ScanError> {
    Ok(receipt_date::prefers_year_first(&pattern))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bed() -> ScanImage {
        // a 3 x 8 in receipt, faintly darker than the lid, with lines of print, on a 6 x 10 in glass at 100 dpi
        let (w, h) = (600usize, 1000usize);
        let mut pixels = vec![245u8; w * h * 4];
        for y in 100..900 {
            for x in 150..450 {
                let line = (y - 100) % 18 < 9 && y > 130 && x > 170 && x < 400 && (x / 7) % 2 == 0;
                let v = if line { 150 } else { 236 };
                let i = (y * w + x) * 4;
                pixels[i..i + 3].fill(v);
            }
        }
        for p in pixels.as_chunks_mut::<4>().0 {
            p[3] = 255;
        }
        ScanImage {
            width: w as u32,
            height: h as u32,
            pixels: pixels.into(),
        }
    }

    fn search() -> ReceiptSearch {
        ReceiptSearch {
            max_receipts: 12,
            single_receipt: false,
        }
    }

    #[test]
    fn finds_cuts_and_cleans_one_receipt() {
        let scan = ReceiptScan::new(bed(), 100).unwrap();
        let found = scan.find(search()).unwrap();
        assert_eq!((found.receipts.len(), found.left_out), (1, 0));
        let region = found.receipts[0].region;
        let cut = scan.extract(region).unwrap().unwrap();
        assert!((cut.width as i64 - 300).abs() <= 12 && (cut.height as i64 - 800).abs() <= 12);
        let clean = scan.extract_enhanced(region).unwrap().unwrap();
        assert_eq!((clean.width, clean.height), (cut.width, cut.height));
        assert!(
            clean
                .pixels
                .chunks(4)
                .all(|p| p[0] == p[1] && p[1] == p[2] && p[3] == 255)
        );
    }

    #[test]
    fn dates_are_read_and_compared() {
        let today = ReceiptDate {
            year: 2026,
            month: 10,
            day: 19,
        };
        let lines = vec!["DEMO CAFE".to_string(), "Date 03/12/2026".to_string()];
        let date = find_receipt_date(lines, today, false, false)
            .unwrap()
            .unwrap();
        assert_eq!((date.year, date.month, date.day), (2026, 3, 12));
        assert!(parse_receipt_date("2026-02-30".into()).unwrap().is_none());
        let earlier = ReceiptDate {
            year: 2026,
            month: 3,
            day: 2,
        };
        let first = earliest_receipt_date(vec![Some(date), None, Some(earlier)]).unwrap();
        assert_eq!(first, Some(earlier));
        assert!(short_date_puts_day_first("dd.MM.yyyy".into()).unwrap());
        assert!(short_date_puts_year_first("yyyy-MM-dd".into()).unwrap());
    }

    #[test]
    fn bad_input_is_an_error_not_a_panic() {
        let bad = ScanImage {
            width: 4,
            height: 4,
            pixels: vec![0; 3].into(),
        };
        assert!(ReceiptScan::new(bad.clone(), 100).is_err());
        assert!(enhance_receipt(bad.clone(), 100).is_err());
        assert!(stack_receipt_pieces(vec![]).is_err());
        assert!(stack_receipt_pieces(vec![bad]).is_err());
        let nonsense = ReceiptDate {
            year: 2026,
            month: 2,
            day: 30,
        };
        assert!(find_receipt_date(vec![], nonsense, false, false).is_err());
        assert!(earliest_receipt_date(vec![None, Some(nonsense)]).is_err());
        // a stack too big to make is refused with its own reason, not as "no piece"
        let strip = ScanImage {
            width: 30000,
            height: 1,
            pixels: vec![0; 120_000].into(),
        };
        let dot = ScanImage {
            width: 1,
            height: 1,
            pixels: vec![0; 4].into(),
        };
        let big = stack_receipt_pieces(vec![strip, dot.clone()])
            .unwrap_err()
            .to_string();
        assert!(big.contains("too large"), "{big}");
        assert!(
            stack_receipt_pieces(vec![])
                .unwrap_err()
                .to_string()
                .contains("no piece")
        );
        assert!(stack_receipt_pieces(vec![dot.clone(), dot]).is_ok());
        let scan = ReceiptScan::new(bed(), 100).unwrap();
        let nan = ScanRegion {
            center_x: f64::NAN,
            center_y: 0.0,
            width: 1.0,
            height: 1.0,
            angle_degrees: 0.0,
        };
        assert!(scan.extract(nan).is_err());
        assert!(scan.extract_enhanced(nan).is_err());
    }
}
