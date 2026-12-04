//! Pictures and graphic frames: tables are drawn, charts, diagrams and embedded objects are counted.

use std::sync::Arc;

use super::geometry::{self, Affine};
use super::model::{
    CHART, EMBEDDED_OBJECT, GRADIENT, MAX_SIDE, MEDIA, PptxShape, PptxTable, SHAPE, SMART_ART,
    TABLE_STYLE,
};
use super::shapes::{
    EMU_PER_POINT, LineInfo, apply_line, fill_of, line_of, place, placeholder_index, placement,
    read_xfrm, stroke, uncover,
};
use super::text::flag;
use super::{P, Reader, Scope, children, match_placeholder};
use crate::docx::{A, number};
use crate::error::Result;
use crate::model::{Border, Cell, PlacedImage, PlacedPath, Row, Table, UNREADABLE_PICTURE, VAlign};
use crate::xml::Element;

const DEFAULT_CELL_SIDE: f64 = 7.2;
const DEFAULT_CELL_EDGE: f64 = 3.6;

impl Reader<'_> {
    pub(super) fn pic(
        &mut self,
        pic: &Arc<Element>,
        scope: &Scope,
        context: &Affine,
    ) -> Result<Option<PptxShape>> {
        let sp_pr = pic.child(P, "spPr");
        let nv_pr = pic.child(P, "nvPicPr").and_then(|n| n.child(P, "nvPr"));
        let media = nv_pr.is_some_and(|n| {
            n.elements().any(|e| {
                matches!(
                    e.name.as_str(),
                    "audioFile" | "videoFile" | "wavAudioFile" | "quickTimeFile"
                )
            })
        });
        if media {
            self.skip(MEDIA);
        }
        let mut layout_pr = None;
        let mut master_pr = None;
        if let Some(ph) = nv_pr.and_then(|n| n.child(P, "ph")) {
            let kind = ph.attr("type");
            let index = placeholder_index(ph);
            let layout_ph = scope
                .layout
                .and_then(|l| match_placeholder(&l.placeholders, kind, index, true));
            let master_ph = match_placeholder(
                &scope.master.placeholders,
                layout_ph.and_then(|l| l.kind.as_deref()).or(kind),
                layout_ph.map_or(index, |l| l.index),
                false,
            );
            layout_pr = layout_ph.and_then(|l| l.shape.child(P, "spPr"));
            master_pr = master_ph.and_then(|m| m.shape.child(P, "spPr"));
        }
        let xfrm = sp_pr
            .and_then(|s| s.child(A, "xfrm"))
            .or_else(|| layout_pr.and_then(|s| s.child(A, "xfrm")))
            .or_else(|| master_pr.and_then(|s| s.child(A, "xfrm")));
        let Some(x) = read_xfrm(xfrm) else {
            if !media {
                self.skip(SHAPE);
            }
            return Ok(None);
        };

        let matrix = context.multiply(&placement(&x));
        let frame = uncover(&matrix, x.width, x.height);
        let mut image = None;
        match pic.child(P, "blipFill") {
            None => self.skip(UNREADABLE_PICTURE),
            Some(blip_fill) => {
                if let Some(source) =
                    self.picture(blip_fill, scope.relationships, frame.width, frame.height)?
                {
                    image = Some(PlacedImage {
                        x: frame.x,
                        y: frame.y,
                        width: frame.width,
                        height: frame.height,
                        source,
                        rotation: if frame.turned() { frame.rotation } else { 0.0 },
                        flip_h: frame.flip_h,
                    });
                }
            }
        }

        let mut paths = Vec::new();
        if let Some(line) = line_of(sp_pr, layout_pr, master_pr, pic.child(P, "style"), scope) {
            let commands = geometry::build("rect", x.width, x.height, &Default::default())
                .into_iter()
                .map(|c| place(&matrix, c))
                .collect();
            paths.push(PlacedPath {
                commands,
                fill: None,
                stroke: Some(stroke(&line)),
            });
        }
        if image.is_none() && paths.is_empty() {
            return Ok(None);
        }
        Ok(Some(PptxShape {
            x: frame.x,
            y: frame.y,
            width: frame.width,
            height: frame.height,
            picture: image,
            paths,
            ..PptxShape::default()
        }))
    }

    pub(super) fn graphic_frame(
        &mut self,
        frame: &Arc<Element>,
        scope: &Scope,
        context: &Affine,
    ) -> Result<Option<PptxShape>> {
        let data = frame
            .child(A, "graphic")
            .and_then(|g| g.child(A, "graphicData"));
        let uri = data.and_then(|d| d.attr("uri")).unwrap_or("");
        if uri.ends_with("/table")
            && let Some(table) = data.and_then(|d| d.child(A, "tbl"))
        {
            return self.table(frame, table, scope, context);
        }
        if uri.contains("chart") {
            self.skip(CHART);
        } else if uri.ends_with("/diagram") {
            self.skip(SMART_ART);
        } else if uri.ends_with("/ole")
            || children(data)
                .iter()
                .any(|e| &*e.uri == P && e.name == "oleObj")
        {
            self.skip(EMBEDDED_OBJECT);
        } else {
            self.skip(SHAPE);
        }
        Ok(None)
    }

    fn table(
        &mut self,
        frame: &Arc<Element>,
        table: &Arc<Element>,
        scope: &Scope,
        context: &Affine,
    ) -> Result<Option<PptxShape>> {
        let grid: Vec<&Arc<Element>> = table
            .child(A, "tblGrid")
            .map(|g| g.named(A, "gridCol").collect())
            .unwrap_or_default();
        let rows: Vec<&Arc<Element>> = table.named(A, "tr").collect();
        let x = read_xfrm(frame.child(P, "xfrm"));
        let Some(x) = x.filter(|_| {
            !grid.is_empty()
                && !rows.is_empty()
                && grid.len() <= self.limits.max_table_columns
                && rows.len() <= self.limits.max_table_rows
        }) else {
            self.skip(SHAPE);
            return Ok(None);
        };
        self.charge_cells((grid.len() * rows.len()) as u64)?;
        if table
            .child(A, "tblPr")
            .and_then(|t| t.child(A, "tableStyleId"))
            .is_some()
        {
            self.skip(TABLE_STYLE);
        }

        // A table keeps its sizes through a group's scale, but not a group's turn.
        let scale_x = Affine::length(context.a, context.b);
        let scale_y = Affine::length(context.c, context.d);
        let size = |emu: Option<f64>, scale: f64| {
            (emu.unwrap_or(0.0) / EMU_PER_POINT).clamp(0.0, MAX_SIDE) * scale
        };
        let columns: Vec<f64> = grid
            .iter()
            .map(|g| size(number(g.attr("w")), scale_x))
            .collect();

        // The cells in the order they are read; a row lists the numbers of its own.
        let mut cells: Vec<Cell> = Vec::new();
        let mut row_cells: Vec<Vec<usize>> = Vec::new();
        let mut row_heights = Vec::new();
        let mut covered: Vec<Option<usize>> = vec![None; rows.len() * columns.len()];
        for (r, row) in rows.iter().enumerate() {
            row_heights.push(size(number(row.attr("h")), scale_y));
            let mut ids = Vec::new();
            for (at, tc) in row.named(A, "tc").enumerate() {
                if at >= columns.len() {
                    break;
                }
                if matches!(tc.attr("hMerge"), Some("1" | "true"))
                    || matches!(tc.attr("vMerge"), Some("1" | "true"))
                {
                    continue;
                }
                // A cell under an earlier span is ignored, as PowerPoint does; this also bounds the work to rows x
                // columns.
                if covered[r * columns.len() + at].is_some() {
                    continue;
                }
                let span = count(tc, "gridSpan").min(columns.len() - at);
                let row_span = count(tc, "rowSpan").min(rows.len() - r);
                let cell = self.cell(tc, at, span, row_span, scope)?;
                let id = cells.len();
                for i in r..r + cell.row_span {
                    for k in at..at + cell.span {
                        covered[i * columns.len() + k] = Some(id);
                    }
                }
                cells.push(cell);
                ids.push(id);
            }
            row_cells.push(ids);
        }
        edges(&mut cells, &row_cells, &covered, columns.len(), rows.len());

        let mut layout = Table {
            columns: columns.clone(),
            indent: 0.0,
            align: crate::model::Align::Left,
            right_to_left: false,
            rows: Vec::with_capacity(rows.len()),
        };
        let mut taken: Vec<Option<Cell>> = cells.into_iter().map(Some).collect();
        for (r, ids) in row_cells.iter().enumerate() {
            layout.rows.push(Row {
                cells: ids.iter().filter_map(|id| taken[*id].take()).collect(),
                height: row_heights[r],
                ..Row::default()
            });
        }
        // Cells, borders and margins were read from the first column; a right-to-left table puts that column on the
        // right.
        if flag(table.child(A, "tblPr").and_then(|t| t.attr("rtl"))) == Some(true) {
            layout.mirror();
        }

        let (left, top) = context.apply(x.x, x.y);
        Ok(Some(PptxShape {
            x: left,
            y: top,
            width: columns.iter().sum(),
            table: Some(PptxTable {
                x: left,
                y: top,
                table: layout,
            }),
            ..PptxShape::default()
        }))
    }

    fn cell(
        &mut self,
        tc: &Arc<Element>,
        column: usize,
        span: usize,
        row_span: usize,
        scope: &Scope,
    ) -> Result<Cell> {
        let tc_pr = tc.child(A, "tcPr");
        let paragraphs = match tc.child(A, "txBody") {
            Some(tx_body) => self.cell_paragraphs(tx_body, scope.colors)?,
            None => Vec::new(),
        };
        let fill = fill_of(tc_pr, scope.colors);
        if fill
            .as_ref()
            .is_some_and(|f| f.gradient && f.color.is_some())
        {
            self.skip(GRADIENT);
        }
        let margin = |name: &str, fallback: f64| {
            number(tc_pr.and_then(|t| t.attr(name)))
                .map_or(fallback, |emu| (emu / EMU_PER_POINT).clamp(0.0, MAX_SIDE))
        };
        let border = |name: &str| border(tc_pr.and_then(|t| t.child(A, name)), scope.colors);
        Ok(Cell {
            column,
            span,
            row_span,
            paragraphs,
            fill: fill.and_then(|f| f.color),
            left: border("lnL"),
            right: border("lnR"),
            top: border("lnT"),
            bottom: border("lnB"),
            margin_left: margin("marL", DEFAULT_CELL_SIDE),
            margin_right: margin("marR", DEFAULT_CELL_SIDE),
            margin_top: margin("marT", DEFAULT_CELL_EDGE),
            margin_bottom: margin("marB", DEFAULT_CELL_EDGE),
            valign: match tc_pr.and_then(|t| t.attr("anchor")) {
                Some("ctr") => VAlign::Center,
                Some("b") => VAlign::Bottom,
                _ => VAlign::Top,
            },
        })
    }
}

fn count(tc: &Element, name: &str) -> usize {
    number(tc.attr(name)).unwrap_or(1.0).clamp(1.0, 1000.0) as usize
}

fn border(ln: Option<&Arc<Element>>, colors: &super::colors::PptxColors) -> Option<Border> {
    let ln = ln?;
    let mut info = LineInfo::new();
    info.width = Some(1.0);
    apply_line(&mut info, Some(ln), colors, None);
    match (info.none, info.color, info.width) {
        (false, Some(color), Some(width)) if width > 0.0 => Some(Border { width, color }),
        _ => None,
    }
}

// Two cells that meet at an edge may both state a border; the wider one is drawn, the first on a tie.
fn edges(
    cells: &mut [Cell],
    rows: &[Vec<usize>],
    covered: &[Option<usize>],
    columns: usize,
    row_count: usize,
) {
    fn wider(a: Option<Border>, b: Option<Border>) -> Option<Border> {
        match (a, b) {
            (None, b) => b,
            (a, None) => a,
            (Some(a), Some(b)) => Some(if b.width > a.width { b } else { a }),
        }
    }
    for (r, ids) in rows.iter().enumerate() {
        for &id in ids {
            let (column, span, row_span) = (cells[id].column, cells[id].span, cells[id].row_span);
            let right = column + span;
            let below = r + row_span;
            if right < columns
                && let Some(next) = covered[r * columns + right]
                && next != id
            {
                let border = wider(cells[id].right, cells[next].left);
                cells[id].right = border;
                cells[next].left = border;
            }
            if below < row_count
                && let Some(under) = covered[below * columns + column]
                && under != id
            {
                let border = wider(cells[id].bottom, cells[under].top);
                cells[id].bottom = border;
                cells[under].top = border;
            }
        }
    }
}
