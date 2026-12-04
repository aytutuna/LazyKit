//! Measures a table: column positions, the lines of every cell, row heights and which rows must stay together.

use crate::error::Result;
use crate::fonts::LayoutFonts;
use crate::model::{Align, Cell, Row, Table};
use crate::paragraph::{self, Line, MemoryShare};

const TOLERANCE: f64 = 0.01;

/// One line of a cell with the space around it: `lead` is the paragraph's space before (first line only), `height`
/// includes it and the space after.
pub struct Slot {
    pub line: Line,
    pub lead: f64,
    pub height: f64,
}

pub struct CellLines<'a> {
    pub source: &'a Cell,
    /// From the left edge of the text area.
    pub x: f64,
    pub width: f64,
    pub slots: Vec<Slot>,
    /// Keeps the memory of the lines in `slots` reserved while the table is laid out.
    pub shares: Vec<MemoryShare>,
    /// Rows the cell covers, after a merge too tall for a page has been undone.
    pub row_span: usize,
}

impl CellLines<'_> {
    pub fn content(&self) -> f64 {
        self.slots.iter().map(|s| s.height).sum()
    }
}

pub struct RowLines<'a> {
    pub source: &'a Row,
    pub cells: Vec<CellLines<'a>>,
    pub height: f64,
    /// What the content alone needs, without the row's minimum height.
    pub need: f64,
}

impl RowLines<'_> {
    pub fn has_lines(&self) -> bool {
        self.cells.iter().any(|c| !c.slots.is_empty())
    }
}

pub struct TableLines<'a> {
    pub rows: Vec<RowLines<'a>>,
    /// The row that starts the group after the one at the index: rows joined by a vertical merge stay together.
    pub next: Vec<usize>,
    /// Rows repeated at the top of each page the table continues on.
    pub header: usize,
}

impl TableLines<'_> {
    pub fn height(&self, from: usize, to: usize) -> f64 {
        let mut sum = 0.0;
        for r in from..to {
            sum += self.rows[r].height;
        }
        sum
    }
}

pub fn measure<'a>(
    table: &'a Table,
    fonts: &LayoutFonts,
    area_width: f64,
    body_height: f64,
    complex: &mut usize,
) -> Result<TableLines<'a>> {
    let x = columns(table, area_width);
    let mut result = TableLines {
        rows: Vec::new(),
        next: Vec::new(),
        header: 0,
    };
    for row in &table.rows {
        let mut lines = RowLines {
            source: row,
            cells: Vec::new(),
            height: 0.0,
            need: 0.0,
        };
        for cell in &row.cells {
            let last = x.len() - 1;
            let from = cell.column.min(last);
            let to = (cell.column + cell.span).min(last);
            let width = x[to] - x[from];
            let mut made = CellLines {
                source: cell,
                x: x[from],
                width,
                slots: Vec::new(),
                shares: Vec::new(),
                row_span: cell.row_span,
            };
            let inner = (width - cell.margin_left - cell.margin_right).max(1.0);
            for paragraph in &cell.paragraphs {
                let mut laid = paragraph::run(paragraph, fonts, inner, body_height, None)?;
                if laid.complex_script {
                    *complex += 1;
                }
                let count = laid.lines.len();
                for (k, line) in std::mem::take(&mut laid.lines).into_iter().enumerate() {
                    let lead = if k == 0 { paragraph.before } else { 0.0 };
                    let tail = if k == count - 1 { paragraph.after } else { 0.0 };
                    let height = lead + line.height + tail;
                    made.slots.push(Slot { line, lead, height });
                }
                made.shares.push(laid.share);
            }
            lines.cells.push(made);
        }
        result.rows.push(lines);
    }

    heights(&mut result);
    groups(&mut result);
    // A merge taller than a page cannot be kept in one piece; its cell goes back to one row and breaks across pages
    // like any other.
    let mut undone = false;
    let mut r = 0;
    while r < result.rows.len() {
        let next = result.next[r];
        if next - r > 1 && result.height(r, next) > body_height {
            for k in r..next {
                for cell in &mut result.rows[k].cells {
                    cell.row_span = 1;
                }
            }
            undone = true;
        }
        r = next;
    }
    if undone {
        heights(&mut result);
        groups(&mut result);
    }

    let mut header = 0;
    while header < result.rows.len() && result.rows[header].source.header {
        header += 1;
    }
    while header > 0 && !is_start(&result, header) {
        header -= 1;
    }
    if header < result.rows.len() && result.height(0, header) * 2.0 <= body_height {
        result.header = header;
    }
    Ok(result)
}

fn is_start(table: &TableLines, row: usize) -> bool {
    let mut r = 0;
    while r < table.rows.len() {
        if r == row {
            return true;
        }
        if r > row {
            return false;
        }
        r = table.next[r];
    }
    row == table.rows.len()
}

// Column edges from the left of the text area. Columns without a width share what the others leave; a table wider
// than its room is narrowed to fit instead of running into the margin.
fn columns(table: &Table, area_width: f64) -> Vec<f64> {
    let mut widths: Vec<f64> = table.columns.iter().map(|w| w.max(0.0)).collect();
    // The indent belongs to the edge the table starts from: the left, or the right when the table runs right to left.
    let start_edge = if table.right_to_left {
        Align::Right
    } else {
        Align::Left
    };
    let indent = if table.align == start_edge {
        table.indent.clamp(0.0, (area_width - 36.0).max(0.0))
    } else {
        0.0
    };
    let room = (area_width - indent).max(36.0);
    let free = widths.iter().filter(|&&w| w == 0.0).count();
    if free > 0 {
        let sum: f64 = widths.iter().sum();
        let each = (room - sum).max(free as f64 * 12.0) / free as f64;
        for w in &mut widths {
            if *w == 0.0 {
                *w = each;
            }
        }
    }
    let mut total: f64 = widths.iter().sum();
    if total > room {
        for w in &mut widths {
            *w *= room / total;
        }
        total = room;
    }
    let start = match table.align {
        Align::Center => (area_width - total) / 2.0,
        Align::Right => {
            area_width
                - total
                - if table.right_to_left {
                    table.indent
                } else {
                    0.0
                }
        }
        _ => {
            if table.right_to_left {
                0.0
            } else {
                table.indent
            }
        }
    };
    let mut edges = vec![0.0; widths.len() + 1];
    edges[0] = start;
    for c in 0..widths.len() {
        edges[c + 1] = edges[c] + widths[c];
    }
    edges
}

fn heights(table: &mut TableLines) {
    let count = table.rows.len();
    for row in &mut table.rows {
        let exact = row.source.height_exact && row.source.height > 0.0;
        row.need = 0.0;
        for cell in &row.cells {
            if cell.row_span > 1 {
                continue;
            }
            let need = cell.source.margin_top + cell.content() + cell.source.margin_bottom;
            row.need = row.need.max(need);
        }
        row.height = if exact {
            row.source.height
        } else {
            row.source.height.max(row.need)
        };
        if !exact {
            continue;
        }
        // What does not fit in a fixed height is cut off.
        let height = row.height;
        for cell in &mut row.cells {
            if cell.row_span > 1 {
                continue;
            }
            clip(cell, height);
        }
    }

    // A merged cell that needs more than its rows give makes the last of them taller.
    let mut spanning: Vec<(usize, usize, usize)> = Vec::new();
    for (r, row) in table.rows.iter().enumerate() {
        for (c, cell) in row.cells.iter().enumerate() {
            if cell.row_span > 1 {
                spanning.push((r, count.min(r + cell.row_span), c));
            }
        }
    }
    spanning.sort_by_key(|&(row, end, _)| (end, row));
    for (row, end, c) in spanning {
        let cell = &table.rows[row].cells[c];
        let need = cell.source.margin_top + cell.content() + cell.source.margin_bottom;
        let mut have = 0.0;
        for r in row..end {
            have += table.rows[r].height;
        }
        let fixed = (row..end)
            .all(|r| table.rows[r].source.height_exact && table.rows[r].source.height > 0.0);
        if fixed {
            clip(&mut table.rows[row].cells[c], have);
        } else if need > have {
            table.rows[end - 1].height += need - have;
        }
    }
}

fn clip(cell: &mut CellLines, height: f64) {
    let allowed = height - cell.source.margin_top - cell.source.margin_bottom;
    let mut used = 0.0;
    let mut keep = 0;
    while keep < cell.slots.len() && used + cell.slots[keep].height <= allowed + TOLERANCE {
        used += cell.slots[keep].height;
        keep += 1;
    }
    cell.slots.truncate(keep);
}

fn groups(table: &mut TableLines) {
    let count = table.rows.len();
    let mut starts: Vec<usize> = Vec::new();
    let mut reach = 0;
    for r in 0..count {
        if r >= reach {
            starts.push(r);
        }
        reach = reach.max(r + 1);
        for cell in &table.rows[r].cells {
            reach = reach.max(count.min(r + cell.row_span));
        }
    }
    table.next = vec![0; count];
    for g in 0..starts.len() {
        let end = if g + 1 < starts.len() {
            starts[g + 1]
        } else {
            count
        };
        for r in starts[g]..end {
            table.next[r] = end;
        }
    }
}
