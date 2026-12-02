//! Flatbed scans: the photos lying on the glass, and cropping and straightening a sheet. Pictures cross as RGBA byte buffers.

use crate::{ScanError, ScanImage, invalid, rgba};
use lazy_scan::Point;
use lazy_scan::document_geometry::{self, GeometryBasis, PageRejection, TextAxis};
use lazy_scan::gray_image::GrayImage;
use lazy_scan::photo_detector::{self, Options};
use lazy_scan::region::PhotoRegion;

/// A rotated rectangle in the picture's pixels; a positive angle turns it clockwise on screen.
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct ScanRegion {
    pub center_x: f64,
    pub center_y: f64,
    pub width: f64,
    pub height: f64,
    pub angle_degrees: f64,
}

#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct PhotoSearch {
    pub min_photo_side_inches: f64,
    pub max_photo_count: u32,
    pub edge_inset_pixels: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SheetRejection {
    None,
    NothingFound,
    TooSmall,
    FillsScan,
    NotRectangular,
    TextAround,
    OtherObjects,
}

#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct SheetSearch {
    pub sheet: Option<ScanRegion>,
    pub rejection: SheetRejection,
    pub area_fraction: f64,
    pub fill: f64,
    pub outside_marks: u32,
    pub touches_border: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum TextDirection {
    Unknown,
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct TextLayout {
    pub direction: TextDirection,
    pub skew_degrees: f64,
    pub confidence: f64,
    pub ink_points: u32,
    pub is_confident: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CorrectionBasis {
    PageEdges,
    TextLines,
    Perspective,
}

/// A sheet cropped and straightened. `region` is the area of the scan that was taken, in its pixels.
#[derive(Debug, Clone, uniffi::Record)]
pub struct PageCorrection {
    pub image: ScanImage,
    pub cropped: bool,
    pub angle_degrees: f64,
    pub basis: CorrectionBasis,
    pub region: ScanRegion,
}

fn out(r: PhotoRegion) -> ScanRegion {
    ScanRegion {
        center_x: r.center.x,
        center_y: r.center.y,
        width: r.width,
        height: r.height,
        angle_degrees: r.angle_degrees,
    }
}

fn back(r: ScanRegion) -> PhotoRegion {
    PhotoRegion::new(
        Point::new(r.center_x, r.center_y),
        r.width,
        r.height,
        r.angle_degrees,
    )
}

fn analysis(image: ScanImage, dpi: u32) -> Result<GrayImage, ScanError> {
    Ok(GrayImage::from_rgba(&rgba(image)?, dpi.max(1)))
}

/// The photos on a flatbed scan made at `dpi`, top to bottom and left to right, in the scan's pixels.
#[uniffi::export]
pub fn detect_photo_regions(
    image: ScanImage,
    dpi: u32,
    search: PhotoSearch,
) -> Result<Vec<ScanRegion>, ScanError> {
    let options = Options {
        min_photo_side_inches: search.min_photo_side_inches,
        max_photo_count: search.max_photo_count as usize,
        edge_inset_pixels: search.edge_inset_pixels as usize,
    };
    let regions = photo_detector::detect_regions(&rgba(image)?, dpi, &options);
    Ok(regions.into_iter().map(out).collect())
}

/// One photo cut out of the scan: the box around it, or with `deskew` the rectangle turned upright. `None` when nothing is left.
#[uniffi::export]
pub fn extract_photo(
    image: ScanImage,
    region: ScanRegion,
    deskew: bool,
) -> Result<Option<ScanImage>, ScanError> {
    if !(region.center_x.is_finite()
        && region.center_y.is_finite()
        && region.width.is_finite()
        && region.height.is_finite())
    {
        return Err(invalid("the region is not a finite size"));
    }
    let cut = photo_detector::extract_photo(&rgba(image)?, &back(region), deskew);
    Ok(cut.map(|c| ScanImage {
        width: c.width as u32,
        height: c.height as u32,
        pixels: c.data,
    }))
}

/// The sheet lying on the scanner's background, or why none was taken.
#[uniffi::export]
pub fn find_sheet(image: ScanImage, dpi: u32) -> Result<SheetSearch, ScanError> {
    let search = document_geometry::find_page(&analysis(image, dpi)?);
    Ok(SheetSearch {
        sheet: search.page.map(out),
        rejection: match search.rejection {
            PageRejection::None => SheetRejection::None,
            PageRejection::NothingFound => SheetRejection::NothingFound,
            PageRejection::TooSmall => SheetRejection::TooSmall,
            PageRejection::FillsScan => SheetRejection::FillsScan,
            PageRejection::NotRectangular => SheetRejection::NotRectangular,
            PageRejection::TextAround => SheetRejection::TextAround,
            PageRejection::OtherObjects => SheetRejection::OtherObjects,
        },
        area_fraction: search.area_fraction,
        fill: search.fill,
        outside_marks: search.outside_marks as u32,
        touches_border: search.touches_border,
    })
}

/// Which way the text on the page runs and how far it is turned.
#[uniffi::export]
pub fn estimate_text_layout(image: ScanImage, dpi: u32) -> Result<TextLayout, ScanError> {
    let layout = document_geometry::estimate_text_layout(&analysis(image, dpi)?);
    Ok(TextLayout {
        direction: match layout.axis {
            TextAxis::Unknown => TextDirection::Unknown,
            TextAxis::Horizontal => TextDirection::Horizontal,
            TextAxis::Vertical => TextDirection::Vertical,
        },
        skew_degrees: layout.skew_degrees,
        confidence: layout.confidence,
        ink_points: layout.ink_points as u32,
        is_confident: layout.is_confident(),
    })
}

/// `image`, scanned at `dpi`, cropped to the sheet and straightened as asked; `None` when the page stays as it is.
#[uniffi::export]
pub fn correct_page(
    image: ScanImage,
    dpi: u32,
    crop: bool,
    straighten: bool,
) -> Result<Option<PageCorrection>, ScanError> {
    let done = document_geometry::correct(&rgba(image)?, dpi, crop, straighten);
    Ok(done.map(|d| PageCorrection {
        image: ScanImage {
            width: d.image.width as u32,
            height: d.image.height as u32,
            pixels: d.image.data,
        },
        cropped: d.geometry.cropped,
        angle_degrees: d.geometry.angle_degrees,
        basis: match d.geometry.basis {
            GeometryBasis::PageEdges => CorrectionBasis::PageEdges,
            GeometryBasis::TextLines => CorrectionBasis::TextLines,
            GeometryBasis::Perspective => CorrectionBasis::Perspective,
        },
        region: out(d.region),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bed() -> ScanImage {
        let (w, h) = (400u32, 300u32);
        let mut pixels = vec![245u8; (w * h * 4) as usize];
        for y in 80..220usize {
            for x in 100..300usize {
                let i = (y * w as usize + x) * 4;
                pixels[i..i + 3].copy_from_slice(&[200, 30, 30]);
            }
        }
        for p in pixels.as_chunks_mut::<4>().0 {
            p[3] = 255;
        }
        ScanImage {
            width: w,
            height: h,
            pixels,
        }
    }

    #[test]
    fn finds_and_cuts_one_photo() {
        let search = PhotoSearch {
            min_photo_side_inches: 1.0,
            max_photo_count: 5,
            edge_inset_pixels: 0,
        };
        let regions = detect_photo_regions(bed(), 100, search).unwrap();
        assert_eq!(regions.len(), 1);
        let cut = extract_photo(bed(), regions[0], true).unwrap().unwrap();
        assert!((cut.width as i64 - 200).abs() <= 2 && (cut.height as i64 - 140).abs() <= 2);
    }

    #[test]
    fn a_wrong_sized_buffer_is_an_error_not_a_panic() {
        let bad = ScanImage {
            width: 10,
            height: 10,
            pixels: vec![0; 12],
        };
        assert!(find_sheet(bad.clone(), 100).is_err());
        assert!(correct_page(bad.clone(), 100, true, true).is_err());
        assert!(estimate_text_layout(bad, 100).is_err());
        let region = ScanRegion {
            center_x: f64::NAN,
            center_y: 0.0,
            width: 1.0,
            height: 1.0,
            angle_degrees: 0.0,
        };
        assert!(extract_photo(bed(), region, true).is_err());
    }
}
