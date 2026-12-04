//! Tables: grid, spans, vertical merges, borders, shading, margins, and the table styles that supply them.

use std::collections::HashMap;
use std::sync::Arc;

use super::styles::{DocxStyle, DocxTheme};
use super::{Reader, W, hex, number, on};
use crate::error::Result;
use crate::model::{Align, Block, Border, Cell, Paragraph, Row, Table, VAlign};
use crate::xml::Element;

const MAX_TABLE_COLUMNS: usize = 63;
const MAX_TABLE_ROWS: usize = 5000;
const MAX_TABLE_CELLS: usize = 100_000;

#[derive(Clone, Copy, Default)]
struct Edge {
    set: bool,
    border: Option<Border>,
}

#[derive(Clone, Copy, Default)]
struct Candidate {
    explicit: bool,
    border: Option<Border>,
}

/// The six border slots of a table or the four of a cell; a later layer replaces only the slots it names.
#[derive(Clone, Copy, Default)]
struct Edges {
    top: Edge,
    left: Edge,
    bottom: Edge,
    right: Edge,
    inside_h: Edge,
    inside_v: Edge,
}

impl Edges {
    fn apply(&mut self, borders: Option<&Arc<Element>>, theme: &DocxTheme) {
        let Some(borders) = borders else { return };
        for e in borders.elements() {
            if &*e.uri != W {
                continue;
            }
            let Some(val) = e.attr_ns(W, "val") else {
                continue;
            };
            let edge = if val == "nil" || val == "none" {
                Edge {
                    set: true,
                    border: None,
                }
            } else {
                let width = number(e.attr_ns(W, "sz"))
                    .map_or(0.5, |eighths| (eighths / 8.0).clamp(0.25, 12.0));
                let color = hex(e.attr_ns(W, "color"))
                    .or_else(|| e.attr_ns(W, "themeColor").and_then(|tc| theme.color(tc)))
                    .unwrap_or(0);
                Edge {
                    set: true,
                    border: Some(Border { width, color }),
                }
            };
            match e.name.as_str() {
                "top" => self.top = edge,
                "left" | "start" => self.left = edge,
                "bottom" => self.bottom = edge,
                "right" | "end" => self.right = edge,
                "insideH" => self.inside_h = edge,
                "insideV" => self.inside_v = edge,
                _ => {}
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Margins {
    top: f64,
    right: f64,
    bottom: f64,
    left: f64,
}

impl Margins {
    fn apply(&mut self, mar: Option<&Arc<Element>>) {
        let Some(mar) = mar else { return };
        for e in mar.elements() {
            if &*e.uri != W {
                continue;
            }
            let Some(twips) = number(e.attr_ns(W, "w")) else {
                continue;
            };
            let points = (twips / 20.0).clamp(0.0, 144.0);
            match e.name.as_str() {
                "top" => self.top = points,
                "left" | "start" => self.left = points,
                "bottom" => self.bottom = points,
                "right" | "end" => self.right = points,
                _ => {}
            }
        }
    }
}

struct CellInfo {
    row: usize,
    table: Edges,
    own: Edges,
    /// The edges of the last cell that continues this one downward; its bottom is the merged cell's bottom.
    continued: Option<(Edges, Edges)>,
    top: Candidate,
    right: Candidate,
    bottom: Candidate,
    left: Candidate,
}

#[derive(Default, Clone, Copy)]
struct Look {
    first_row: bool,
    last_row: bool,
    first_column: bool,
    last_column: bool,
    band_rows: bool,
    band_columns: bool,
}

/// What a cell takes from the table style layers, the table's own properties and its own, in that order.
struct CellFormat {
    table: Edges,
    own: Edges,
    margin: Margins,
    fill: Option<i32>,
    valign: VAlign,
}

impl CellFormat {
    fn new(
        theme: &DocxTheme,
        layers: &[Arc<Element>],
        tbl_pr: Option<&Arc<Element>>,
        tc_pr: Option<&Arc<Element>>,
    ) -> CellFormat {
        let mut f = CellFormat {
            table: Edges::default(),
            own: Edges::default(),
            margin: Margins {
                top: 0.0,
                right: 5.4,
                bottom: 0.0,
                left: 5.4,
            },
            fill: None,
            valign: VAlign::Top,
        };
        for layer in layers {
            let props = layer.child(W, "tblPr");
            f.table
                .apply(props.and_then(|p| p.child(W, "tblBorders")), theme);
            f.margin.apply(props.and_then(|p| p.child(W, "tblCellMar")));
            f.cell(layer.child(W, "tcPr"), theme);
        }
        f.table
            .apply(tbl_pr.and_then(|p| p.child(W, "tblBorders")), theme);
        f.margin
            .apply(tbl_pr.and_then(|p| p.child(W, "tblCellMar")));
        f.shade(tbl_pr.and_then(|p| p.child(W, "shd")), theme);
        f.cell(tc_pr, theme);
        f
    }

    fn cell(&mut self, tc_pr: Option<&Arc<Element>>, theme: &DocxTheme) {
        let Some(tc_pr) = tc_pr else { return };
        self.own.apply(tc_pr.child(W, "tcBorders"), theme);
        self.margin.apply(tc_pr.child(W, "tcMar"));
        self.shade(tc_pr.child(W, "shd"), theme);
        self.valign = match tc_pr.child(W, "vAlign").and_then(|v| v.attr_ns(W, "val")) {
            Some("center") => VAlign::Center,
            Some("bottom") => VAlign::Bottom,
            Some("top") => VAlign::Top,
            _ => self.valign,
        };
    }

    // A solid pattern paints with its color; any other pattern is taken as its fill alone.
    fn shade(&mut self, shd: Option<&Arc<Element>>, theme: &DocxTheme) {
        let Some(shd) = shd else { return };
        let Some(val) = shd.attr_ns(W, "val") else {
            return;
        };
        if val == "nil" {
            self.fill = None;
        } else if val == "solid" {
            self.fill = hex(shd.attr_ns(W, "color")).or(self.fill);
        } else if let Some(rgb) = hex(shd.attr_ns(W, "fill")) {
            self.fill = Some(rgb);
        } else if let Some(themed) = shd.attr_ns(W, "themeFill").and_then(|n| theme.color(n)) {
            self.fill = Some(themed);
        } else if shd.attr_ns(W, "fill") == Some("auto") {
            self.fill = None;
        }
    }
}

fn grid_before(tr: &Element) -> usize {
    let v = number(
        tr.child(W, "trPr")
            .and_then(|p| p.child(W, "gridBefore"))
            .and_then(|g| g.attr_ns(W, "val")),
    )
    .unwrap_or(0.0);
    v.clamp(0.0, MAX_TABLE_COLUMNS as f64) as usize
}

fn span(tc_pr: Option<&Arc<Element>>) -> usize {
    let v = number(
        tc_pr
            .and_then(|p| p.child(W, "gridSpan"))
            .and_then(|g| g.attr_ns(W, "val")),
    )
    .unwrap_or(1.0);
    v.clamp(1.0, MAX_TABLE_COLUMNS as f64) as usize
}

fn read_look(tbl_pr: Option<&Arc<Element>>) -> Look {
    let Some(e) = tbl_pr.and_then(|p| p.child(W, "tblLook")) else {
        return Look::default();
    };
    let mask = e
        .attr_ns(W, "val")
        .filter(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_hexdigit()))
        .and_then(|t| u32::from_str_radix(t, 16).ok())
        .unwrap_or(0);
    let flag = |name: &str, bit: u32| match e.attr_ns(W, name) {
        Some(text) => matches!(text, "1" | "true" | "on"),
        None => mask & bit != 0,
    };
    Look {
        first_row: flag("firstRow", 0x20),
        last_row: flag("lastRow", 0x40),
        first_column: flag("firstColumn", 0x80),
        last_column: flag("lastColumn", 0x100),
        band_rows: !flag("noHBand", 0x200),
        band_columns: !flag("noVBand", 0x400),
    }
}

// The conditional parts of a table style that apply to a cell, in the order they are laid on: later ones win.
fn conditions(
    look: Look,
    row: usize,
    rows: usize,
    column: usize,
    span: usize,
    columns: usize,
    row_band: i32,
    column_band: i32,
) -> Vec<&'static str> {
    let first_row = look.first_row && row == 0;
    let last_row = look.last_row && row == rows - 1;
    let first_column = look.first_column && column == 0;
    let last_column = look.last_column && column + span == columns;
    let mut list = Vec::new();
    if look.band_columns && !first_column && !last_column {
        let n = (column as i32 - i32::from(look.first_column)) / column_band;
        list.push(if n % 2 == 0 { "band1Vert" } else { "band2Vert" });
    }
    if look.band_rows && !first_row && !last_row {
        let n = (row as i32 - i32::from(look.first_row)) / row_band;
        list.push(if n % 2 == 0 { "band1Horz" } else { "band2Horz" });
    }
    if last_column {
        list.push("lastCol");
    }
    if first_column {
        list.push("firstCol");
    }
    if last_row {
        list.push("lastRow");
    }
    if first_row {
        list.push("firstRow");
    }
    list
}

// Word keeps one tblStylePr per type in a style; a few are read so a hostile style sheet cannot multiply the work of every cell.
fn layers(chain: &[DocxStyle], conditions: &[&str]) -> Arc<Vec<Arc<Element>>> {
    let mut layers: Vec<Arc<Element>> = chain.iter().map(|s| s.source.clone()).collect();
    for condition in conditions {
        for style in chain {
            layers.extend(
                style
                    .source
                    .named(W, "tblStylePr")
                    .filter(|e| e.attr_ns(W, "type") == Some(condition))
                    .take(4)
                    .cloned(),
            );
        }
    }
    Arc::new(layers)
}

fn pick(table: &Edges, own: &Edges, side: usize, outer: bool) -> Candidate {
    let explicit = match side {
        0 => own.top,
        1 => own.right,
        2 => own.bottom,
        _ => own.left,
    };
    if explicit.set {
        return Candidate {
            explicit: true,
            border: explicit.border,
        };
    }
    let edge = match side {
        0 => {
            if outer {
                table.top
            } else {
                table.inside_h
            }
        }
        1 => {
            if outer {
                table.right
            } else {
                table.inside_v
            }
        }
        2 => {
            if outer {
                table.bottom
            } else {
                table.inside_h
            }
        }
        _ => {
            if outer {
                table.left
            } else {
                table.inside_v
            }
        }
    };
    Candidate {
        explicit: false,
        border: edge.border,
    }
}

// Two cells share an edge; the one named in the cell's own borders wins over the table's, then the wider, then the
// darker. The cell above or to the left is passed first so that both cells agree on a tie.
fn resolve(first: Candidate, second: Candidate) -> Option<Border> {
    if first.explicit != second.explicit {
        return if first.explicit {
            first.border
        } else {
            second.border
        };
    }
    let (a, b) = match (first.border, second.border) {
        (None, b) => return b,
        (a, None) => return a,
        (Some(a), Some(b)) => (a, b),
    };
    if a.width != b.width {
        return Some(if a.width > b.width { a } else { b });
    }
    Some(if brightness(b.color) < brightness(a.color) {
        b
    } else {
        a
    })
}

fn brightness(rgb: i32) -> i32 {
    ((rgb >> 16) & 0xFF) + (rgb & 0xFF) + 2 * ((rgb >> 8) & 0xFF)
}

// The neighbor across an edge is the cell at the edge's first row or column, so a cell facing two smaller ones
// compares itself with the first.
fn resolve_borders(infos: &mut [CellInfo], cells: &mut [Cell], rows: usize, columns: usize) {
    let mut grid: Vec<Vec<Option<usize>>> = vec![vec![None; columns]; rows];
    for (i, info) in infos.iter().enumerate() {
        let cell = &cells[i];
        for r in info.row..rows.min(info.row + cell.row_span) {
            for c in cell.column..cell.column + cell.span {
                grid[r][c] = Some(i);
            }
        }
    }
    for (i, info) in infos.iter_mut().enumerate() {
        let cell = &cells[i];
        let end = info.row + cell.row_span;
        let right = cell.column + cell.span;
        let below = info.continued.unwrap_or((info.table, info.own));
        info.top = pick(&info.table, &info.own, 0, info.row == 0);
        info.right = pick(&info.table, &info.own, 1, right == columns);
        info.bottom = pick(&below.0, &below.1, 2, end == rows);
        info.left = pick(&info.table, &info.own, 3, cell.column == 0);
    }
    for i in 0..infos.len() {
        let (row, column, row_span, span) = (
            infos[i].row,
            cells[i].column,
            cells[i].row_span,
            cells[i].span,
        );
        let end = row + row_span;
        let right = column + span;
        let up = if row > 0 { grid[row - 1][column] } else { None };
        let down = if end < rows { grid[end][column] } else { None };
        let before = if column > 0 {
            grid[row][column - 1]
        } else {
            None
        };
        let after = if right < columns {
            grid[row][right]
        } else {
            None
        };
        let info = &infos[i];
        let top = up.map_or(info.top.border, |u| resolve(infos[u].bottom, info.top));
        let bottom = down.map_or(info.bottom.border, |d| resolve(info.bottom, infos[d].top));
        let left = before.map_or(info.left.border, |b| resolve(infos[b].right, info.left));
        let right_edge = after.map_or(info.right.border, |a| resolve(info.right, infos[a].left));
        let cell = &mut cells[i];
        cell.top = top;
        cell.bottom = bottom;
        cell.left = left;
        cell.right = right_edge;
    }
}

impl Reader<'_> {
    pub(super) fn table(&mut self, tbl: &Arc<Element>) -> Result<()> {
        let rows: Vec<&Arc<Element>> = tbl.named(W, "tr").collect();
        let grid_cols: Vec<&Arc<Element>> = tbl
            .child(W, "tblGrid")
            .map(|g| g.named(W, "gridCol").collect())
            .unwrap_or_default();
        let mut columns = grid_cols.len();
        let mut cell_count = 0;
        for tr in &rows {
            let mut at = grid_before(tr);
            for tc in tr.named(W, "tc") {
                at += span(tc.child(W, "tcPr"));
                cell_count += 1;
            }
            columns = columns.max(at);
        }
        if self.in_cell
            || self.in_band
            || rows.is_empty()
            || rows.len() > MAX_TABLE_ROWS
            || columns == 0
            || columns > MAX_TABLE_COLUMNS
            || self.table_cells + cell_count > MAX_TABLE_CELLS
        {
            // A table inside a table or a band is read as its paragraphs in order.
            self.skip("table");
            for tr in &rows {
                for tc in tr.named(W, "tc") {
                    self.blocks(tc)?;
                }
            }
            return Ok(());
        }
        self.table_cells += cell_count;

        let tbl_pr = tbl.child(W, "tblPr").cloned();
        let style_id = tbl_pr
            .as_ref()
            .and_then(|p| p.child(W, "tblStyle"))
            .and_then(|s| s.attr_ns(W, "val"));
        let chain = self.styles.table(style_id);
        let style_key = chain.last().map(|s| s.id.clone()).unwrap_or_default();
        let look = read_look(tbl_pr.as_ref());
        let band = |name: &str| {
            let v = number(
                tbl_pr
                    .as_ref()
                    .and_then(|p| p.child(W, name))
                    .and_then(|b| b.attr_ns(W, "val")),
            )
            .unwrap_or(1.0);
            (v.min(1000.0) as i32).max(1)
        };
        let row_band = band("tblStyleRowBandSize");
        let column_band = band("tblStyleColBandSize");

        let mut widths = vec![0.0f64; columns];
        let mut grid_columns = 0;
        for g in &grid_cols {
            if grid_columns < columns {
                widths[grid_columns] =
                    (number(g.attr_ns(W, "w")).unwrap_or(0.0) / 20.0).clamp(0.0, 14400.0);
                grid_columns += 1;
            }
        }
        let mut preferred: Vec<(usize, usize, f64)> = Vec::new();

        let mut cached: HashMap<Vec<&str>, Arc<Vec<Arc<Element>>>> = HashMap::new();
        let mut out_rows: Vec<Row> = Vec::new();
        let mut row_cells: Vec<Vec<usize>> = Vec::new();
        let mut cells: Vec<Cell> = Vec::new();
        let mut infos: Vec<CellInfo> = Vec::new();
        let mut open: Vec<Option<usize>> = vec![None; columns];
        for (r, tr) in rows.iter().enumerate() {
            let tr_pr = tr.child(W, "trPr");
            let mut indexes = Vec::new();
            let mut carried: Vec<Option<usize>> = vec![None; columns];
            let mut column = grid_before(tr);
            for tc in tr.named(W, "tc") {
                let tc_pr = tc.child(W, "tcPr");
                let span = span(tc_pr).min(columns.saturating_sub(column));
                if span == 0 {
                    break;
                }

                let conds = conditions(
                    look,
                    r,
                    rows.len(),
                    column,
                    span,
                    columns,
                    row_band,
                    column_band,
                );
                let layers = cached
                    .entry(conds.clone())
                    .or_insert_with(|| layers(&chain, &conds))
                    .clone();
                let format = CellFormat::new(&self.theme, &layers, tbl_pr.as_ref(), tc_pr);
                if let Some(tc_w) = tc_pr.and_then(|p| p.child(W, "tcW"))
                    && matches!(tc_w.attr_ns(W, "type"), None | Some("dxa"))
                    && let Some(width) = number(tc_w.attr_ns(W, "w"))
                    && width > 0.0
                {
                    preferred.push((column, span, (width / 20.0).min(14400.0)));
                }

                let merge = tc_pr.and_then(|p| p.child(W, "vMerge"));
                let continues =
                    merge.is_some_and(|m| matches!(m.attr_ns(W, "val"), None | Some("continue")));
                if continues
                    && let Some(above) = open[column]
                    && cells[above].column == column
                    && cells[above].span == span
                {
                    cells[above].row_span += 1;
                    infos[above].continued = Some((format.table, format.own));
                    for c in column..column + span {
                        carried[c] = Some(above);
                    }
                    column += span;
                    continue;
                }

                let key = format!("{}|{}", style_key, conds.join(","));
                let paragraphs = self.cell_content(tc, key, layers)?;
                let index = cells.len();
                cells.push(Cell {
                    column,
                    span,
                    paragraphs,
                    fill: format.fill,
                    margin_top: format.margin.top,
                    margin_right: format.margin.right,
                    margin_bottom: format.margin.bottom,
                    margin_left: format.margin.left,
                    valign: format.valign,
                    ..Cell::default()
                });
                infos.push(CellInfo {
                    row: r,
                    table: format.table,
                    own: format.own,
                    continued: None,
                    top: Candidate::default(),
                    right: Candidate::default(),
                    bottom: Candidate::default(),
                    left: Candidate::default(),
                });
                indexes.push(index);
                if merge.is_some() {
                    for c in column..column + span {
                        carried[c] = Some(index);
                    }
                }
                column += span;
            }
            open = carried;

            let mut height = 0.0;
            let mut exact = false;
            if let Some(tr_height) = tr_pr.and_then(|p| p.child(W, "trHeight"))
                && let Some(twips) = number(tr_height.attr_ns(W, "val"))
            {
                height = (twips / 20.0).clamp(0.0, 1584.0);
                exact = tr_height.attr_ns(W, "hRule") == Some("exact");
            }
            out_rows.push(Row {
                cells: Vec::new(),
                header: tr_pr
                    .and_then(|p| p.child(W, "tblHeader"))
                    .is_some_and(|h| on(h)),
                cant_split: tr_pr
                    .and_then(|p| p.child(W, "cantSplit"))
                    .is_some_and(|c| on(c)),
                height,
                height_exact: exact,
            });
            row_cells.push(indexes);
        }

        if grid_columns == 0 {
            for (column, span, width) in preferred {
                if (column..column + span).all(|c| widths[c] == 0.0) {
                    for c in column..column + span {
                        widths[c] = width / span as f64;
                    }
                }
            }
        }
        resolve_borders(&mut infos, &mut cells, out_rows.len(), columns);
        let mut slots: Vec<Option<Cell>> = cells.into_iter().map(Some).collect();
        for (row, indexes) in out_rows.iter_mut().zip(row_cells) {
            row.cells = indexes
                .into_iter()
                .filter_map(|i| slots[i].take())
                .collect();
        }

        let indent = number(
            tbl_pr
                .as_ref()
                .and_then(|p| p.child(W, "tblInd"))
                .and_then(|i| i.attr_ns(W, "w")),
        )
        .map_or(0.0, |ind| (ind / 20.0).clamp(-1584.0, 1584.0));
        let align = match tbl_pr
            .as_ref()
            .and_then(|p| p.child(W, "jc"))
            .and_then(|j| j.attr_ns(W, "val"))
        {
            Some("center") => Align::Center,
            Some("right" | "end") => Align::Right,
            _ => Align::Left,
        };
        // Everything above was read from the start edge: the first grid column, left and right as leading and
        // trailing.
        let mut visual_rtl = false;
        let own_props = tbl_pr.clone();
        for properties in chain
            .iter()
            .map(|s| s.source.child(W, "tblPr").cloned())
            .chain(std::iter::once(own_props))
        {
            if let Some(visual) = properties.as_ref().and_then(|p| p.child(W, "bidiVisual")) {
                visual_rtl = on(visual);
            }
        }
        let mut table = Table {
            columns: widths,
            indent,
            align: if visual_rtl { align.mirrored() } else { align },
            right_to_left: visual_rtl,
            rows: out_rows,
        };
        if visual_rtl {
            table.mirror();
        }
        self.blocks.push(Block::Table(table));
        Ok(())
    }

    fn cell_content(
        &mut self,
        tc: &Arc<Element>,
        key: String,
        layers: Arc<Vec<Arc<Element>>>,
    ) -> Result<Vec<Paragraph>> {
        let saved = std::mem::take(&mut self.blocks);
        self.in_cell = true;
        self.table_key = key;
        self.table_layers = layers;
        let result = self.blocks(tc);
        self.in_cell = false;
        self.table_key = String::new();
        self.table_layers = Arc::new(Vec::new());
        let made = std::mem::replace(&mut self.blocks, saved);
        result?;
        Ok(made
            .into_iter()
            .filter_map(|b| {
                if let Block::Paragraph(p) = b {
                    Some(p)
                } else {
                    None
                }
            })
            .collect())
    }
}
