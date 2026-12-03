//! The ID card task: finding the card on a scan of the glass, cutting it out, and laying the sides of a card on a page at real size.

use crate::flatbed::{ScanRegion, finite_region, out};
use crate::{ScanError, ScanImage, image, invalid, rgba};
use lazy_image::Rgba;
use lazy_scan::id_card::{self, ColorMode, Layout, Pick, PickKind, Rect, ScanArea, Side, Size};
use std::sync::Arc;

/// A size in inches (or pixels, where it says so).
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct CardSize {
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct CardRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CardFound {
    /// A region the size and shape of a card.
    Card,
    /// Nothing card-sized: the largest region found.
    LargestRegion,
    /// Nothing card-sized on the back: the place of the front.
    FrontPlace,
    /// Nothing found: the whole scan, to be cropped by hand.
    WholeScan,
}

#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct CardPick {
    pub region: ScanRegion,
    pub found: CardFound,
    pub needs_manual_crop: bool,
}

/// A scan a side of a card was found on: its resolution, its size in pixels and the part of the glass it covers (0 to 1 of the
/// glass; none for the whole glass).
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct CardScanArea {
    pub dpi: u32,
    pub pixel_size: CardSize,
    pub selection: Option<CardRect>,
}

/// Where the sides go on the page, in inches from the top-left corner.
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct CardLayout {
    pub front: CardRect,
    pub back: Option<CardRect>,
    /// 1 at real size; below 1 when the sides were made smaller to fit the page.
    pub scale: f64,
    pub scaled_to_fit: bool,
    pub back_on_own_page: bool,
}

/// One side of a card as cut out of its scan, at the resolution it was scanned at.
#[derive(Debug, Clone, uniffi::Record)]
pub struct CardSide {
    pub image: ScanImage,
    pub dpi: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CardColorMode {
    Color,
    Grayscale,
    BlackWhite,
}

/// A size that has room in it: a number above zero on both sides.
fn size(s: CardSize) -> Result<Size, ScanError> {
    if !(s.width.is_finite() && s.height.is_finite() && s.width > 0.0 && s.height > 0.0) {
        return Err(invalid("the size is not a number above zero"));
    }
    Ok(Size::new(s.width, s.height))
}

/// A size of a scan in pixels, which the front-place check may find does not fit and say so.
fn pixel_size(s: CardSize) -> Result<Size, ScanError> {
    if !(s.width.is_finite() && s.height.is_finite()) {
        return Err(invalid("the size is not a number"));
    }
    Ok(Size::new(s.width, s.height))
}

fn card_rect(r: Rect) -> CardRect {
    CardRect {
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
    }
}

fn pick_out(p: Pick) -> CardPick {
    CardPick {
        region: out(p.region),
        found: match p.kind {
            PickKind::Card => CardFound::Card,
            PickKind::LargestRegion => CardFound::LargestRegion,
            PickKind::FrontPlace => CardFound::FrontPlace,
            PickKind::WholeScan => CardFound::WholeScan,
        },
        needs_manual_crop: p.needs_manual_crop(),
    }
}

fn layout_out(l: Layout) -> CardLayout {
    CardLayout {
        front: card_rect(l.front),
        back: l.back.map(card_rect),
        scale: l.scale,
        scaled_to_fit: l.scaled_to_fit(),
        back_on_own_page: l.back_on_own_page,
    }
}

fn area(a: CardScanArea) -> Result<ScanArea, ScanError> {
    let selection = match a.selection {
        Some(r) if ![r.x, r.y, r.width, r.height].iter().all(|v| v.is_finite()) => {
            return Err(invalid("the selection is not a rectangle"));
        }
        Some(r) => Some(Rect {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        }),
        None => None,
    };
    Ok(ScanArea {
        dpi: a.dpi,
        pixel_size: pixel_size(a.pixel_size)?,
        selection,
    })
}

fn side(s: CardSide) -> Result<Side, ScanError> {
    Ok(Side {
        image: rgba(s.image)?,
        dpi: s.dpi,
    })
}

fn mode(m: CardColorMode) -> ColorMode {
    match m {
        CardColorMode::Color => ColorMode::Color,
        CardColorMode::Grayscale => ColorMode::Grayscale,
        CardColorMode::BlackWhite => ColorMode::BlackWhite,
    }
}

fn composed(
    front: CardSide,
    back: Option<CardSide>,
    paper: CardSize,
) -> Result<(Side, Option<Side>, Size), ScanError> {
    Ok((side(front)?, back.map(side).transpose()?, size(paper)?))
}

/// A scan of the glass with a card on it, held once so that the calls below do not each copy it across the binding.
#[derive(uniffi::Object)]
pub struct CardScan {
    image: Rgba,
    dpi: u32,
}

#[uniffi::export]
impl CardScan {
    /// `scan` made at `dpi` (RGBA, four bytes a pixel).
    #[uniffi::constructor]
    pub fn new(scan: ScanImage, dpi: u32) -> Result<Arc<Self>, ScanError> {
        Ok(Arc::new(CardScan {
            image: rgba(scan)?,
            dpi: dpi.max(1),
        }))
    }

    /// The card on the scan; `fallback` is where the card lay on the front's scan, for the back of a card that does not stand out.
    pub fn detect(&self, fallback: Option<ScanRegion>) -> Result<CardPick, ScanError> {
        let fallback = fallback.map(finite_region).transpose()?;
        Ok(pick_out(id_card::detect(&self.image, self.dpi, fallback)))
    }

    /// The card cut out of the scan and turned straight; the scan itself when that fails.
    pub fn extract(&self, region: ScanRegion) -> Result<ScanImage, ScanError> {
        let pick = Pick {
            region: finite_region(region)?,
            kind: PickKind::Card,
        };
        Ok(image(id_card::extract(&self.image, &pick)))
    }
}

/// The card among `regions` (pixels of a scan `scan_width` x `scan_height` large at `dpi`): the one closest to a card in shape and
/// size; failing that `fallback`, the largest region, or the whole scan.
#[uniffi::export]
pub fn pick_id_card(
    regions: Vec<ScanRegion>,
    dpi: u32,
    scan_width: f64,
    scan_height: f64,
    fallback: Option<ScanRegion>,
) -> Result<CardPick, ScanError> {
    let regions = regions
        .into_iter()
        .map(finite_region)
        .collect::<Result<Vec<_>, _>>()?;
    let scan = size(CardSize {
        width: scan_width,
        height: scan_height,
    })?;
    let fallback = fallback.map(finite_region).transpose()?;
    Ok(pick_out(id_card::pick_card(&regions, dpi, scan, fallback)))
}

/// How far a region is from a card (0 for an exact card; lower is closer).
#[uniffi::export]
pub fn id_card_score(region: ScanRegion, dpi: u32) -> Result<f64, ScanError> {
    Ok(id_card::score(&finite_region(region)?, dpi))
}

/// Where a card lies after being turned over where it lay.
#[uniffi::export]
pub fn id_card_flipped_in_place(region: ScanRegion) -> Result<ScanRegion, ScanError> {
    Ok(out(id_card::flipped_in_place(&finite_region(region)?)))
}

/// The front's place on the back's scan; none when the two scans do not cover the same part of the glass.
#[uniffi::export]
pub fn id_card_front_place_on_back(
    front_region: ScanRegion,
    front: CardScanArea,
    back: CardScanArea,
) -> Result<Option<ScanRegion>, ScanError> {
    Ok(
        id_card::front_place_on_back(&finite_region(front_region)?, &area(front)?, &area(back)?)
            .map(out),
    )
}

/// The places of a front and back (inches) on `paper`: centred, at real size, the back on a page of its own when they do not share
/// one, made smaller only when a side does not fit a page alone.
#[uniffi::export]
pub fn id_card_place(
    front: CardSize,
    back: Option<CardSize>,
    paper: CardSize,
) -> Result<CardLayout, ScanError> {
    Ok(layout_out(id_card::place(
        size(front)?,
        back.map(size).transpose()?,
        size(paper)?,
    )))
}

/// One side is landscape and the other portrait: the back is a quarter turn off.
#[uniffi::export]
pub fn id_card_back_needs_turn(front: CardSize, back: CardSize) -> Result<bool, ScanError> {
    Ok(id_card::back_needs_turn(size(front)?, size(back)?))
}

/// The pages at `dpi`: white, `paper` (inches) large, with each side in its place; two pages when the back goes on its own.
#[uniffi::export]
pub fn compose_id_card(
    front: CardSide,
    back: Option<CardSide>,
    dpi: u32,
    paper: CardSize,
) -> Result<Vec<ScanImage>, ScanError> {
    let (front, back, paper) = composed(front, back, paper)?;
    id_card::compose(&front, back.as_ref(), dpi, paper)
        .map(|pages| pages.into_iter().map(image).collect())
        .ok_or_else(|| invalid("the card cannot be laid out on that page"))
}

/// The pages of `compose_id_card` side by side on one gray sheet, for the review.
#[uniffi::export]
pub fn compose_id_card_preview(
    front: CardSide,
    back: Option<CardSide>,
    dpi: u32,
    paper: CardSize,
) -> Result<ScanImage, ScanError> {
    let (front, back, paper) = composed(front, back, paper)?;
    id_card::compose_preview(&front, back.as_ref(), dpi, paper)
        .map(image)
        .ok_or_else(|| invalid("the card cannot be laid out on that page"))
}

/// The page in pixels for `paper` (inches) at `dpi`.
#[uniffi::export]
pub fn id_card_canvas_size(paper: CardSize, dpi: u32) -> Result<CardSize, ScanError> {
    let (w, h) = id_card::canvas_size(size(paper)?, dpi);
    Ok(CardSize {
        width: w as f64,
        height: h as f64,
    })
}

/// The resolution of the page for sides scanned at `side_dpi`: theirs, at most 600.
#[uniffi::export]
pub fn id_card_page_dpi(side_dpi: u32) -> Result<u32, ScanError> {
    Ok(id_card::page_dpi(side_dpi))
}

/// The color mode of the page for sides scanned in `front` and `back` (none: no back).
#[uniffi::export]
pub fn id_card_page_color_mode(
    front: CardColorMode,
    back: Option<CardColorMode>,
) -> Result<CardColorMode, ScanError> {
    Ok(
        match id_card::page_color_mode(mode(front), back.map(mode)) {
            ColorMode::Color => CardColorMode::Color,
            ColorMode::Grayscale => CardColorMode::Grayscale,
            ColorMode::BlackWhite => CardColorMode::BlackWhite,
        },
    )
}

/// The name of a side's own file next to the page's: "ID card 2026-10-19 front".
#[uniffi::export]
pub fn id_card_side_file_base(base_name: String, front: bool) -> Result<String, ScanError> {
    Ok(id_card::side_file_base(&base_name, front))
}

/// The name of the second page's file: "ID card 2026-10-19 page 2".
#[uniffi::export]
pub fn id_card_page_file_base(base_name: String) -> Result<String, ScanError> {
    Ok(id_card::page_file_base(&base_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: u32, height: u32, rgb: [u8; 3]) -> ScanImage {
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..width * height {
            pixels.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
        ScanImage {
            width,
            height,
            pixels: pixels.into(),
        }
    }

    fn bed() -> ScanImage {
        // a 3.4 x 2.1 in blue card at 100 dpi on a light glass of 6 x 5 in
        let mut scan = solid(600, 500, [245, 245, 245]);
        for y in 100..310 {
            for x in 120..460 {
                let i = ((y * 600 + x) * 4) as usize;
                scan.pixels[i..i + 3].copy_from_slice(&[40, 90, 160]);
            }
        }
        scan
    }

    #[test]
    fn the_card_is_found_and_cut_out() {
        let scan = CardScan::new(bed(), 100).unwrap();
        let pick = scan.detect(None).unwrap();
        assert_eq!(pick.found, CardFound::Card);
        assert!(!pick.needs_manual_crop);
        let cut = scan.extract(pick.region).unwrap();
        assert!((cut.width as i64 - 340).abs() <= 6 && (cut.height as i64 - 210).abs() <= 6);
        let empty = CardScan::new(solid(300, 200, [245, 245, 245]), 100).unwrap();
        let whole = empty.detect(None).unwrap();
        assert!(whole.needs_manual_crop);
        assert_eq!(empty.extract(whole.region).unwrap().width, 300);
    }

    #[test]
    fn the_sides_are_laid_out_and_composed() {
        let zero = CardSize {
            width: 0.0,
            height: 2.0,
        };
        let negative = CardSize {
            width: 3.0,
            height: -1.0,
        };
        let paper = CardSize {
            width: 8.5,
            height: 11.0,
        };
        assert!(id_card_place(zero, None, paper).is_err());
        assert!(id_card_place(paper, Some(negative), paper).is_err());
        assert!(id_card_place(paper, None, zero).is_err());
        assert!(pick_id_card(vec![], 300, 0.0, 100.0, None).is_err());
        assert!(pick_id_card(vec![], 300, 100.0, -5.0, None).is_err());
        assert!(pick_id_card(vec![], 300, 100.0, 100.0, None).is_ok());
        assert!(id_card_back_needs_turn(zero, paper).is_err());
        let card = CardSize {
            width: 3.37,
            height: 2.125,
        };
        let letter = CardSize {
            width: 8.5,
            height: 11.0,
        };
        let layout = id_card_place(card, Some(card), letter).unwrap();
        assert!(!layout.scaled_to_fit && !layout.back_on_own_page);
        let side = || CardSide {
            image: solid(337, 213, [200, 40, 40]),
            dpi: 100,
        };
        let pages = compose_id_card(side(), Some(side()), 100, letter).unwrap();
        assert_eq!(
            (pages.len(), pages[0].width, pages[0].height),
            (1, 850, 1100)
        );
        let preview = compose_id_card_preview(side(), None, 100, letter).unwrap();
        assert_eq!(preview.width, 850);
        assert_eq!(id_card_page_dpi(2400).unwrap(), 600);
        assert_eq!(
            id_card_side_file_base("ID card".into(), false).unwrap(),
            "ID card back"
        );
        assert!(
            id_card_back_needs_turn(
                card,
                CardSize {
                    width: 2.125,
                    height: 3.37
                }
            )
            .unwrap()
        );
    }

    #[test]
    fn bad_input_is_an_error_not_a_panic() {
        let bad = ScanImage {
            width: 4,
            height: 4,
            pixels: vec![0; 3].into(),
        };
        assert!(CardScan::new(bad.clone(), 100).is_err());
        let nan = CardSize {
            width: f64::NAN,
            height: 1.0,
        };
        let card = CardSize {
            width: 3.37,
            height: 2.125,
        };
        assert!(id_card_place(nan, None, card).is_err());
        assert!(id_card_canvas_size(nan, 100).is_err());
        let side = CardSide {
            image: bad,
            dpi: 100,
        };
        assert!(compose_id_card(side, None, 100, card).is_err());
        let ok = CardSide {
            image: solid(10, 10, [0, 0, 0]),
            dpi: 100,
        };
        assert!(
            compose_id_card(
                ok,
                None,
                1_000_000,
                CardSize {
                    width: 8.5,
                    height: 11.0
                }
            )
            .is_err()
        );
        let region = ScanRegion {
            center_x: f64::NAN,
            center_y: 0.0,
            width: 1.0,
            height: 1.0,
            angle_degrees: 0.0,
        };
        assert!(id_card_score(region, 100).is_err());
    }
}
