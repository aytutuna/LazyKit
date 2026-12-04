//! What the format readers produce and the paginator lays out: paragraphs, runs, tables and sections in points, and
//! what the paginator places on a page.

use std::sync::Arc;

use crate::fonts::DEFAULT_FAMILY;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
    Justify,
}

impl Align {
    pub fn mirrored(self) -> Align {
        match self {
            Align::Left => Align::Right,
            Align::Right => Align::Left,
            other => other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineRule {
    Multiple,
    Exact,
    AtLeast,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    None,
    PageNumber,
    PageCount,
}

/// A picture file as the document holds it and the size it takes on the page, in points. The crop edges are the
/// fractions of the picture cut off on each side.
#[derive(Debug, Clone)]
pub struct Picture {
    pub data: Arc<Vec<u8>>,
    pub width: f64,
    pub height: f64,
    pub crop_left: f64,
    pub crop_top: f64,
    pub crop_right: f64,
    pub crop_bottom: f64,
}

impl Picture {
    pub fn new(data: Arc<Vec<u8>>, width: f64, height: f64) -> Picture {
        Picture {
            data,
            width,
            height,
            crop_left: 0.0,
            crop_top: 0.0,
            crop_right: 0.0,
            crop_bottom: 0.0,
        }
    }
}

/// Text in one style. In a header or footer a field run is replaced by the page number or the page count.
#[derive(Debug, Clone)]
pub struct Run {
    pub text: String,
    pub family: String,
    pub size: f64,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// 0xRRGGBB.
    pub color: i32,
    pub highlight: Option<i32>,
    /// Points above the baseline; negative sinks the text. The size is already the reduced one.
    pub shift: f64,
    pub field: Field,
    /// The run is right to left: the characters in it that have no direction of their own go with the right-to-left text.
    pub rtl: bool,
    /// A picture in line with the text; then the text is empty and the font only sets the descent of the line.
    pub picture: Option<Picture>,
}

impl Default for Run {
    fn default() -> Run {
        Run {
            text: String::new(),
            family: DEFAULT_FAMILY.to_string(),
            size: 11.0,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            color: 0,
            highlight: None,
            shift: 0.0,
            field: Field::None,
            rtl: false,
            picture: None,
        }
    }
}

/// A paragraph. Text may hold \n for a line break and \t for a tab.
#[derive(Debug, Clone)]
pub struct Paragraph {
    pub runs: Vec<Arc<Run>>,
    pub align: Align,
    pub left: f64,
    pub right: f64,
    /// Added to `left` for the first line; negative hangs it.
    pub first_line: f64,
    pub before: f64,
    pub after: f64,
    /// A factor for `LineRule::Multiple`, else points.
    pub line_spacing: f64,
    pub rule: LineRule,
    pub keep_with_next: bool,
    pub page_break_before: bool,
    pub widow_control: bool,
    /// A tab stop, from the text area, for the tab after a list number; that tab is the first one of the paragraph.
    pub label_tab: Option<f64>,
    /// The paragraph runs right to left. `left`, `right` and `first_line` then count from the start (right) and end
    /// (left) edges, while `align` stays physical.
    pub right_to_left: bool,
}

impl Default for Paragraph {
    fn default() -> Paragraph {
        Paragraph {
            runs: Vec::new(),
            align: Align::Left,
            left: 0.0,
            right: 0.0,
            first_line: 0.0,
            before: 0.0,
            after: 0.0,
            line_spacing: 1.0,
            rule: LineRule::Multiple,
            keep_with_next: false,
            page_break_before: false,
            widow_control: true,
            label_tab: None,
            right_to_left: false,
        }
    }
}

/// A line of a cell edge: its thickness in points and 0xRRGGBB.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Border {
    pub width: f64,
    pub color: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VAlign {
    Top,
    Center,
    Bottom,
}

/// A cell, placed on the table's grid. `row_span` counts the rows a vertical merge covers; the cells that continue it
/// are not kept. The borders are the ones left after the two cells at an edge have been compared.
#[derive(Debug, Clone)]
pub struct Cell {
    pub column: usize,
    pub span: usize,
    pub row_span: usize,
    pub paragraphs: Vec<Paragraph>,
    pub fill: Option<i32>,
    pub top: Option<Border>,
    pub right: Option<Border>,
    pub bottom: Option<Border>,
    pub left: Option<Border>,
    pub margin_top: f64,
    pub margin_right: f64,
    pub margin_bottom: f64,
    pub margin_left: f64,
    pub valign: VAlign,
}

impl Default for Cell {
    fn default() -> Cell {
        Cell {
            column: 0,
            span: 1,
            row_span: 1,
            paragraphs: Vec::new(),
            fill: None,
            top: None,
            right: None,
            bottom: None,
            left: None,
            margin_top: 0.0,
            margin_right: 5.4,
            margin_bottom: 0.0,
            margin_left: 5.4,
            valign: VAlign::Top,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Row {
    pub cells: Vec<Cell>,
    /// Repeated at the top of every page the table continues on.
    pub header: bool,
    pub cant_split: bool,
    pub height: f64,
    /// The height is fixed and what does not fit in it is not drawn; else it is a minimum.
    pub height_exact: bool,
}

/// A table. A column of 0 has no width of its own and shares what the others leave.
#[derive(Debug, Clone)]
pub struct Table {
    pub columns: Vec<f64>,
    /// From the left of the text area, for a left aligned table; from the right for a right aligned one when the
    /// table is right to left.
    pub indent: f64,
    pub align: Align,
    /// The table's columns run right to left, so the indent belongs to the right edge. `mirror` has put the cells
    /// there; this only moves the indent.
    pub right_to_left: bool,
    pub rows: Vec<Row>,
}

impl Table {
    /// Turns a table written from its start edge into one drawn right to left: the columns, the cells' places,
    /// borders and margins swap sides.
    pub fn mirror(&mut self) {
        self.columns.reverse();
        let count = self.columns.len();
        for cell in self.rows.iter_mut().flat_map(|r| r.cells.iter_mut()) {
            cell.column = count - cell.column - cell.span;
            std::mem::swap(&mut cell.left, &mut cell.right);
            std::mem::swap(&mut cell.margin_left, &mut cell.margin_right);
        }
    }
}

#[derive(Debug, Clone)]
pub enum Block {
    Paragraph(Paragraph),
    Table(Table),
    PageBreak,
}

/// Sizes in points. Header and footer distances are measured from the page edge to the band.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geometry {
    pub width: f64,
    pub height: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub left: f64,
    pub header_distance: f64,
    pub footer_distance: f64,
}

impl Default for Geometry {
    fn default() -> Geometry {
        Geometry {
            width: 595.28,
            height: 841.89,
            top: 72.0,
            right: 72.0,
            bottom: 72.0,
            left: 72.0,
            header_distance: 36.0,
            footer_distance: 36.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageVariant {
    Default = 0,
    First = 1,
    Even = 2,
}

/// A run of pages with one geometry and one header and footer; it always starts on a new page. A band shared by
/// several kinds of page is one `Arc`, so the paginator counts it once.
#[derive(Debug, Clone, Default)]
pub struct Section {
    pub page: Geometry,
    pub header: Arc<Vec<Paragraph>>,
    pub footer: Arc<Vec<Paragraph>>,
    /// The first page of the section has its own bands.
    pub title_page: bool,
    /// Even pages, counted from the start of the document, have their own bands.
    pub even_and_odd: bool,
    pub first_header: Arc<Vec<Paragraph>>,
    pub first_footer: Arc<Vec<Paragraph>>,
    pub even_header: Arc<Vec<Paragraph>>,
    pub even_footer: Arc<Vec<Paragraph>>,
    pub blocks: Vec<Block>,
}

impl Section {
    pub fn header_of(&self, variant: PageVariant) -> &Arc<Vec<Paragraph>> {
        match variant {
            PageVariant::First => &self.first_header,
            PageVariant::Even => &self.even_header,
            PageVariant::Default => &self.header,
        }
    }

    pub fn footer_of(&self, variant: PageVariant) -> &Arc<Vec<Paragraph>> {
        match variant {
            PageVariant::First => &self.first_footer,
            PageVariant::Even => &self.even_footer,
            PageVariant::Default => &self.footer,
        }
    }
}

/// Something in the source the converter did not carry over: a stable `kind` code and how many times it occurred.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub kind: String,
    pub count: usize,
}

pub const COMPLEX_SCRIPT: &str = "complex-script";
pub const UNREADABLE_PICTURE: &str = "picture";

#[derive(Debug, Clone, Default)]
pub struct Document {
    pub sections: Vec<Section>,
    /// What the format reader left out; the layout adds its own to these.
    pub skipped: Vec<Skipped>,
}

/// Positions are in points from the top left of the page.
#[derive(Debug, Clone)]
pub enum PlacedBox {
    /// A piece of one line in one style. `space_extra` is added after every space (justified lines). `rtl`: the text
    /// is one right-to-left run in logical order, drawn from `x` to the right in display order.
    Text(PlacedText),
    /// A picture with its top left corner at x, y.
    Image(PlacedImage),
    Rect(PlacedRect),
    Path(PlacedPath),
}

#[derive(Debug, Clone)]
pub struct PlacedText {
    pub x: f64,
    pub baseline: f64,
    pub text: String,
    pub family: String,
    pub bold: bool,
    pub italic: bool,
    pub size: f64,
    pub color: i32,
    pub space_extra: f64,
    pub rtl: bool,
}

#[derive(Debug, Clone)]
pub struct PlacedImage {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub source: Picture,
    /// Degrees clockwise about the center, after the picture has been mirrored left to right if `flip_h` is set.
    pub rotation: f64,
    pub flip_h: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub color: i32,
}

/// One step of an outline. A move or a line ends at x, y; a curve is a cubic Bezier through x1, y1 and x2, y2 to x, y.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathCommand {
    Move(f64, f64),
    Line(f64, f64),
    Curve {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        x: f64,
        y: f64,
    },
    Close,
}

/// An outline: its width, 0xRRGGBB and the dash pattern in points (on, off, on, off ...; empty is solid).
#[derive(Debug, Clone, PartialEq)]
pub struct PathStroke {
    pub width: f64,
    pub color: i32,
    pub dash: Vec<f64>,
}

/// An outline in page points that is filled, stroked or both.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedPath {
    pub commands: Vec<PathCommand>,
    pub fill: Option<i32>,
    pub stroke: Option<PathStroke>,
}

#[derive(Debug, Clone)]
pub struct Page {
    pub width: f64,
    pub height: f64,
    pub boxes: Vec<PlacedBox>,
}

#[derive(Debug, Clone)]
pub struct Layout {
    pub pages: Vec<Page>,
    pub skipped: Vec<Skipped>,
    /// Code points no face could draw.
    pub missing: Vec<i32>,
}
