//! Flatbed scans: the photos lying on the glass, and cropping and straightening a sheet. Pictures cross as RGBA byte buffers.

use crate::{ScanError, ScanImage, invalid, rgba};
use lazy_image::Rgba;
use lazy_scan::Point;
use lazy_scan::document_geometry::{self, GeometryBasis, PageRejection, TextAxis};
use lazy_scan::gray_image::GrayImage;
use lazy_scan::photo_detector::{self, Options};
use lazy_scan::region::PhotoRegion;
use std::sync::{Arc, OnceLock};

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
    #[uniffi(default = 1.0)]
    pub min_photo_side_inches: f64,
    #[uniffi(default = 20)]
    pub max_photo_count: u32,
    #[uniffi(default = 0)]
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

pub(crate) fn out(r: PhotoRegion) -> ScanRegion {
    ScanRegion {
        center_x: r.center.x,
        center_y: r.center.y,
        width: r.width,
        height: r.height,
        angle_degrees: r.angle_degrees,
    }
}

pub(crate) fn back(r: ScanRegion) -> PhotoRegion {
    PhotoRegion::new(
        Point::new(r.center_x, r.center_y),
        r.width,
        r.height,
        r.angle_degrees,
    )
}

/// `region` as the analyses read it; an error for a size or angle that is not a number.
pub(crate) fn finite_region(region: ScanRegion) -> Result<PhotoRegion, ScanError> {
    let finite = [
        region.center_x,
        region.center_y,
        region.width,
        region.height,
        region.angle_degrees,
    ]
    .iter()
    .all(|v| v.is_finite());
    if !finite {
        return Err(invalid("the region is not a finite size"));
    }
    Ok(back(region))
}

/// A scan of the glass, held once so that the calls below do not each copy it across the binding.
#[derive(uniffi::Object)]
pub struct FlatbedScan {
    image: Rgba,
    dpi: u32,
    gray: OnceLock<GrayImage>,
}

impl FlatbedScan {
    fn analysis(&self) -> &GrayImage {
        self.gray
            .get_or_init(|| GrayImage::from_rgba(&self.image, self.dpi))
    }
}

#[uniffi::export]
impl FlatbedScan {
    /// `image` scanned at `dpi` (RGBA, four bytes a pixel).
    #[uniffi::constructor]
    pub fn new(image: ScanImage, dpi: u32) -> Result<Arc<Self>, ScanError> {
        Ok(Arc::new(FlatbedScan {
            image: rgba(image)?,
            dpi: dpi.max(1),
            gray: OnceLock::new(),
        }))
    }

    /// The photos on the glass, top to bottom and left to right, in the scan's pixels.
    pub fn detect_photo_regions(&self, search: PhotoSearch) -> Result<Vec<ScanRegion>, ScanError> {
        let options = Options {
            min_photo_side_inches: search.min_photo_side_inches,
            max_photo_count: search.max_photo_count as usize,
            edge_inset_pixels: search.edge_inset_pixels as usize,
        };
        Ok(
            photo_detector::detect_regions(&self.image, self.dpi, &options)
                .into_iter()
                .map(out)
                .collect(),
        )
    }

    /// One photo cut out of the scan: the box around it, or with `deskew` the rectangle turned upright. `None` when nothing is
    /// left, or the region is larger than the scan could hold.
    pub fn extract_photo(
        &self,
        region: ScanRegion,
        deskew: bool,
    ) -> Result<Option<ScanImage>, ScanError> {
        let region = finite_region(region)?;
        let cut = photo_detector::extract_photo(&self.image, &region, deskew);
        Ok(cut.map(|c| ScanImage {
            width: c.width as u32,
            height: c.height as u32,
            pixels: c.data.into(),
        }))
    }

    /// The sheet lying on the scanner's background, in the scan's pixels, or why none was taken.
    pub fn find_sheet(&self) -> Result<SheetSearch, ScanError> {
        let gray = self.analysis();
        let search = document_geometry::find_page(gray);
        let scale = if gray.scale > 0.0 { gray.scale } else { 1.0 };
        Ok(SheetSearch {
            sheet: search.page.map(|p| {
                out(PhotoRegion::new(
                    Point::new(p.center.x / scale, p.center.y / scale),
                    p.width / scale,
                    p.height / scale,
                    p.angle_degrees,
                ))
            }),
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
    pub fn estimate_text_layout(&self) -> Result<TextLayout, ScanError> {
        let layout = document_geometry::estimate_text_layout(self.analysis());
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

    /// The scan cropped to the sheet and straightened as asked; `None` when the page stays as it is.
    pub fn correct_page(
        &self,
        crop: bool,
        straighten: bool,
    ) -> Result<Option<PageCorrection>, ScanError> {
        let Some(done) = document_geometry::correct(&self.image, self.dpi, crop, straighten) else {
            return Ok(None);
        };
        Ok(Some(PageCorrection {
            image: ScanImage {
                width: done.image.width as u32,
                height: done.image.height as u32,
                pixels: done.image.data.into(),
            },
            cropped: done.geometry.cropped,
            angle_degrees: done.geometry.angle_degrees,
            basis: match done.geometry.basis {
                GeometryBasis::PageEdges => CorrectionBasis::PageEdges,
                GeometryBasis::TextLines => CorrectionBasis::TextLines,
                GeometryBasis::Perspective => CorrectionBasis::Perspective,
            },
            region: out(done.region),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bed(w: u32, h: u32, scale: u32) -> ScanImage {
        let mut pixels = vec![245u8; (w * h * 4) as usize];
        for y in 80 * scale..220 * scale {
            for x in 100 * scale..300 * scale {
                let i = ((y * w + x) * 4) as usize;
                pixels[i..i + 3].copy_from_slice(&[200, 30, 30]);
            }
        }
        for p in pixels.as_chunks_mut::<4>().0 {
            p[3] = 255;
        }
        ScanImage {
            width: w,
            height: h,
            pixels: pixels.into(),
        }
    }

    fn search() -> PhotoSearch {
        PhotoSearch {
            min_photo_side_inches: 1.0,
            max_photo_count: 5,
            edge_inset_pixels: 0,
        }
    }

    #[test]
    fn finds_and_cuts_one_photo() {
        let scan = FlatbedScan::new(bed(400, 300, 1), 100).unwrap();
        let regions = scan.detect_photo_regions(search()).unwrap();
        assert_eq!(regions.len(), 1);
        let cut = scan.extract_photo(regions[0], true).unwrap().unwrap();
        assert!((cut.width as i64 - 200).abs() <= 2 && (cut.height as i64 - 140).abs() <= 2);
    }

    #[test]
    fn the_sheet_comes_back_in_the_scans_pixels_at_300_dpi() {
        let scan = FlatbedScan::new(bed(1200, 900, 3), 300).unwrap();
        let sheet = scan.find_sheet().unwrap();
        assert_eq!(sheet.rejection, SheetRejection::None);
        let r = sheet.sheet.unwrap();
        assert!(
            (r.center_x - 600.0).abs() < 6.0 && (r.center_y - 450.0).abs() < 6.0,
            "{r:?}"
        );
        assert!(
            (r.width - 600.0).abs() < 9.0 && (r.height - 420.0).abs() < 9.0,
            "{r:?}"
        );
    }

    #[test]
    fn a_wrong_sized_buffer_or_region_is_an_error_not_a_panic() {
        let bad = ScanImage {
            width: 10,
            height: 10,
            pixels: vec![0; 12].into(),
        };
        assert!(FlatbedScan::new(bad, 100).is_err());
        let scan = FlatbedScan::new(bed(400, 300, 1), 100).unwrap();
        let region = |center_x: f64, angle_degrees: f64| ScanRegion {
            center_x,
            center_y: 0.0,
            width: 1.0,
            height: 1.0,
            angle_degrees,
        };
        assert!(scan.extract_photo(region(f64::NAN, 0.0), true).is_err());
        assert!(
            scan.extract_photo(region(0.0, f64::INFINITY), true)
                .is_err()
        );
    }

    #[test]
    fn a_region_far_bigger_than_the_scan_is_not_cut() {
        let scan = FlatbedScan::new(bed(400, 300, 1), 100).unwrap();
        let huge = ScanRegion {
            center_x: 200.0,
            center_y: 150.0,
            width: 15000.0,
            height: 15000.0,
            angle_degrees: 5.0,
        };
        assert!(scan.extract_photo(huge, true).unwrap().is_none());
    }
}
