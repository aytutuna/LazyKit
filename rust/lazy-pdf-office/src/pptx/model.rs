//! What the reader makes of a presentation: slides in order with their background and the shapes that can be drawn,
//! in points from the top left of the slide.

use std::sync::Arc;

use crate::model::{Paragraph, Picture, PlacedImage, PlacedPath, Skipped, Table, VAlign};

/// What a presentation may hold. Too many slides, too many shapes drawn in all or too much text in all is refused; the
/// rest is cut and noted.
#[derive(Debug, Clone, Copy)]
pub struct PptxLimits {
    pub max_slides: usize,
    pub max_shapes: usize,
    pub max_paragraphs: usize,
    pub max_text_length: usize,
    pub max_total_text: u64,
    pub max_drawn_shapes: u64,
    pub max_group_depth: usize,
    pub max_pictures: usize,
    pub max_table_rows: usize,
    pub max_table_columns: usize,
    /// Paragraphs and table cells in all the slides, masters and layouts, which the limits above leave open for a file
    /// of many small shapes.
    pub max_total_paragraphs: u64,
    pub max_total_cells: u64,
}

impl Default for PptxLimits {
    fn default() -> PptxLimits {
        PptxLimits {
            max_slides: 1000,
            max_shapes: 5000,
            max_paragraphs: 5000,
            max_text_length: 100_000,
            max_total_text: 4_000_000,
            max_drawn_shapes: 200_000,
            max_group_depth: 5,
            max_pictures: 2000,
            max_table_rows: 500,
            max_table_columns: 64,
            max_total_paragraphs: 400_000,
            max_total_cells: 200_000,
        }
    }
}

pub const MIN_SIDE: f64 = 36.0;
pub const MAX_SIDE: f64 = 14_400.0;

pub const HIDDEN_SLIDE: &str = "hidden-slide";
pub const SHAPE: &str = "slide-shape";
pub const GRADIENT: &str = "slide-gradient";
pub const TEXT_CUT: &str = "slide-text-cut";
pub const TEXT_ROTATION: &str = "text-rotation";
pub const CUSTOM_GEOMETRY: &str = "slide-custom-geometry";
pub const EFFECT: &str = "slide-effect";
pub const CHART: &str = "slide-chart";
pub const SMART_ART: &str = "slide-smartart";
pub const MEDIA: &str = "slide-media";
pub const EMBEDDED_OBJECT: &str = "slide-object";
pub const TABLE_STYLE: &str = "slide-table-style";

/// What fills the page behind a slide: a color, a picture stretched over it, or nothing.
#[derive(Debug, Clone)]
pub struct PptxBackground {
    pub color: Option<i32>,
    pub picture: Option<Picture>,
}

/// The text of a shape: the room inside it and its paragraphs, already resolved against the master, layout and autofit.
#[derive(Debug, Clone)]
pub struct PptxBody {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub anchor: VAlign,
    pub wrap: bool,
    pub paragraphs: Vec<Paragraph>,
}

/// A table with its top left corner at x, y in points; the column widths and the minimum row heights are those of the
/// file.
#[derive(Debug, Clone)]
pub struct PptxTable {
    pub x: f64,
    pub y: f64,
    pub table: Table,
}

/// A shape in points from the top left of the slide. A slide number field in the text is a page number run. The frame
/// is where the text goes, turned back upright. `fill` is a plain rectangle of the frame; any other outline, with its
/// arrowheads, is in `paths`, already placed on the slide.
#[derive(Debug, Clone, Default)]
pub struct PptxShape {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub fill: Option<i32>,
    pub paths: Vec<PlacedPath>,
    pub picture: Option<PlacedImage>,
    pub table: Option<PptxTable>,
    pub body: Option<PptxBody>,
}

#[derive(Debug, Clone)]
pub struct PptxSlide {
    pub number: i32,
    pub background: Option<PptxBackground>,
    /// Bottom to top: the master's shapes, the layout's, then the slide's own. The master's and layout's are shared by
    /// the slides that use them.
    pub shapes: Vec<Arc<PptxShape>>,
}

#[derive(Debug, Clone)]
pub struct PptxPresentation {
    pub width: f64,
    pub height: f64,
    pub slides: Vec<PptxSlide>,
    pub skipped: Vec<Skipped>,
}
