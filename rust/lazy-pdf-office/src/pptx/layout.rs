//! Sets the slides of a presentation on pages the size of the slide: the background, the fill of every shape and its
//! text, which goes through the paragraph layout like Word text. There is no paginator; a shape's text that does not fit
//! runs over the edge of the shape, as it does in PowerPoint. A table is measured like one in a document and put on the
//! slide whole.

use super::model::{PptxBody, PptxPresentation, PptxShape};
use crate::error::{Error, Result};
use crate::fonts::LayoutFonts;
use crate::model::{
    Align, COMPLEX_SCRIPT, Field, Layout, Page, Paragraph, PlacedBox, PlacedImage, PlacedRect,
    Skipped, VAlign,
};
use crate::paginator::{BOX_BYTES, emit_line, emit_table};
use crate::paragraph::{self, Line};
use crate::table;

const WIDE: f64 = 1e7;
const MAX_BOXES: usize = 4_000_000;
const COMMAND_BYTES: u64 = 64;

pub fn layout(presentation: &PptxPresentation, fonts: &LayoutFonts) -> Result<Layout> {
    let mut pages = Vec::with_capacity(presentation.slides.len());
    let mut complex = 0;
    let mut total = 0;
    for slide in &presentation.slides {
        let mut boxes: Vec<PlacedBox> = Vec::new();
        if let Some(background) = &slide.background {
            if let Some(color) = background.color {
                boxes.push(PlacedBox::Rect(PlacedRect {
                    x: 0.0,
                    y: 0.0,
                    width: presentation.width,
                    height: presentation.height,
                    color,
                }));
            }
            if let Some(backdrop) = &background.picture {
                boxes.push(PlacedBox::Image(PlacedImage {
                    x: 0.0,
                    y: 0.0,
                    width: presentation.width,
                    height: presentation.height,
                    source: backdrop.clone(),
                    rotation: 0.0,
                    flip_h: false,
                }));
            }
        }
        let number = slide.number.to_string();
        let mut held = 0;
        for shape in &slide.shapes {
            fonts.spend(1)?;
            draw(shape, fonts, &number, &mut boxes, &mut complex)?;
            if total + boxes.len() > MAX_BOXES {
                return Err(Error::unsupported("The presentation is too large."));
            }
            let cost = cost(&boxes[held..]);
            fonts.hold(cost)?;
            held = boxes.len();
        }
        total += boxes.len();
        pages.push(Page {
            width: presentation.width,
            height: presentation.height,
            boxes,
        });
    }

    let mut skipped = presentation.skipped.clone();
    if complex > 0 {
        match skipped.iter_mut().find(|s| s.kind == COMPLEX_SCRIPT) {
            Some(s) => s.count += complex,
            None => skipped.push(Skipped {
                kind: COMPLEX_SCRIPT.to_string(),
                count: complex,
            }),
        }
    }
    Ok(Layout {
        pages,
        skipped,
        missing: fonts.missing.borrow().iter().copied().collect(),
    })
}

// What the boxes cost once their page is done: a fixed share each and the commands of an outline.
fn cost(boxes: &[PlacedBox]) -> u64 {
    boxes
        .iter()
        .map(|b| match b {
            PlacedBox::Path(p) => BOX_BYTES + COMMAND_BYTES * p.commands.len() as u64,
            _ => BOX_BYTES,
        })
        .sum()
}

fn draw(
    shape: &PptxShape,
    fonts: &LayoutFonts,
    number: &str,
    boxes: &mut Vec<PlacedBox>,
    complex: &mut usize,
) -> Result<()> {
    if let Some(fill) = shape.fill
        && shape.width > 0.0
        && shape.height > 0.0
    {
        boxes.push(PlacedBox::Rect(PlacedRect {
            x: shape.x,
            y: shape.y,
            width: shape.width,
            height: shape.height,
            color: fill,
        }));
    }
    if let Some(picture) = &shape.picture {
        boxes.push(PlacedBox::Image(picture.clone()));
    }
    boxes.extend(shape.paths.iter().cloned().map(PlacedBox::Path));
    if let Some(placed) = &shape.table {
        let width = placed.table.columns.iter().sum::<f64>().max(1.0);
        let lines = table::measure(&placed.table, fonts, width, WIDE, complex)?;
        emit_table(boxes, &lines, placed.x, placed.y);
    }
    if let Some(body) = &shape.body {
        text(shape, body, fonts, number, boxes, complex)?;
    }
    Ok(())
}

fn text(
    shape: &PptxShape,
    body: &PptxBody,
    fonts: &LayoutFonts,
    number: &str,
    boxes: &mut Vec<PlacedBox>,
    complex: &mut usize,
) -> Result<()> {
    let inner = (shape.width - body.left - body.right).max(1.0);
    let room = shape.height - body.top - body.bottom;
    let unwrapped: Vec<Paragraph> = if body.wrap {
        Vec::new()
    } else {
        body.paragraphs.iter().map(unwrapped).collect()
    };
    let field = |_: Field| number.to_string();
    let mut laid = Vec::with_capacity(body.paragraphs.len());
    for (i, paragraph) in body.paragraphs.iter().enumerate() {
        let (source, width) = if body.wrap {
            (paragraph, inner)
        } else {
            (&unwrapped[i], WIDE)
        };
        let lines = paragraph::run(source, fonts, width, WIDE, Some(&field))?;
        if lines.complex_script {
            *complex += 1;
        }
        laid.push(lines);
    }

    // PowerPoint ignores the space before the first paragraph and after the last one.
    let mut height = 0.0;
    for (i, lines) in laid.iter().enumerate() {
        height += lines.height();
        if i > 0 {
            height += lines.source.before;
        }
        if i + 1 < laid.len() {
            height += lines.source.after;
        }
    }
    let mut y = shape.y
        + body.top
        + match body.anchor {
            VAlign::Center => (room - height) / 2.0,
            VAlign::Bottom => room - height,
            VAlign::Top => 0.0,
        };
    let left = shape.x + body.left;
    for (i, lines) in laid.iter().enumerate() {
        if i > 0 {
            y += lines.source.before;
        }
        for line in &lines.lines {
            let shift = if body.wrap {
                0.0
            } else {
                shift(
                    line,
                    body.paragraphs[i].align,
                    inner,
                    lines.source.right_to_left,
                )
            };
            emit_line(boxes, line, left + shift, y);
            y += line.height;
        }
        if i + 1 < laid.len() {
            y += lines.source.after;
        }
    }
    Ok(())
}

// Text that does not wrap is laid out on a line without end and then moved so that its alignment holds against the
// shape. A right-to-left paragraph starts at the right edge of the line without end, so it is first brought back to the
// left.
fn unwrapped(p: &Paragraph) -> Paragraph {
    Paragraph {
        runs: p.runs.clone(),
        align: if p.right_to_left {
            Align::Right
        } else {
            Align::Left
        },
        left: p.left,
        right: 0.0,
        first_line: p.first_line,
        before: p.before,
        after: p.after,
        line_spacing: p.line_spacing,
        rule: p.rule,
        label_tab: p.label_tab,
        right_to_left: p.right_to_left,
        ..Paragraph::default()
    }
}

fn shift(line: &Line, align: Align, inner: f64, right_to_left: bool) -> f64 {
    let inked: Vec<_> = line.atoms.iter().filter(|a| !a.is_blank()).collect();
    if inked.is_empty() {
        return 0.0;
    }
    if right_to_left {
        let start = inked.iter().map(|a| a.x).fold(f64::INFINITY, f64::min);
        let end = inked
            .iter()
            .map(|a| a.box_right())
            .fold(f64::NEG_INFINITY, f64::max);
        let width = end - start;
        return -start
            + match align {
                Align::Left => 0.0,
                Align::Center => (inner - width) / 2.0,
                _ => inner - width,
            };
    }
    if matches!(align, Align::Left | Align::Justify) {
        return 0.0;
    }
    // Atoms stay in logical order after reordering, so the last one is not necessarily the rightmost.
    let end = inked
        .iter()
        .map(|a| a.x + a.width)
        .fold(f64::NEG_INFINITY, f64::max);
    if align == Align::Center {
        (inner - (end - line.start)) / 2.0 - line.start
    } else {
        inner - end
    }
}
