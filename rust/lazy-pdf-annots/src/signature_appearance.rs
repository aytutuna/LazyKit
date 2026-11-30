//! The appearance of a visible signature: a form XObject with the text. The picture and ink the reference puts on the
//! left are not ported yet, so the text gets the whole width.

use lazy_pdf_embed::{DrawFont, show};
use lazy_pdf_syntax::{Document, Object, Ref};

use crate::canvas::Canvas;

const MARGIN: f64 = 3.0;

/// What fits in a box of `width` by `height`: the text is left out, and no font need be embedded, when it has no room.
pub fn shows_text(width: f64, height: f64, text: &str) -> bool {
    !text.is_empty() && width - 2.0 * MARGIN > 0.0 && height - 2.0 * MARGIN > 0.0
}

/// The appearance for a widget on a page turned `rotate` degrees clockwise: it is drawn upright as the page is shown,
/// and its /Matrix turns it back into the page's own space (12.5.5). `width` and `height` are the widget's as the page
/// shows it.
pub fn draw(
    doc: &mut Document,
    width: f64,
    height: f64,
    rotate: i64,
    text: &str,
    font: Option<&DrawFont>,
) -> Option<Ref> {
    let mut canvas = Canvas::new(0.0, 0.0, width, height);
    if let Some(font) = font
        && shows_text(width, height, text)
    {
        draw_text(
            doc,
            &mut canvas,
            font,
            text,
            MARGIN,
            width - 2.0 * MARGIN,
            height - 2.0 * MARGIN,
        );
    }
    let mut form = canvas.into_stream();
    if rotate != 0 {
        let (a, b) = match rotate {
            90 => (0, 1),
            180 => (-1, 0),
            _ => (0, -1),
        };
        form.dict.insert(
            "Matrix",
            Object::Array(
                [a, b, -b, a, 0, 0]
                    .iter()
                    .map(|n| Object::int(*n))
                    .collect(),
            ),
        );
    }
    doc.add(Object::Stream(form)).ok()
}

fn draw_text(
    doc: &mut Document,
    canvas: &mut Canvas,
    font: &DrawFont,
    text: &str,
    left: f64,
    width: f64,
    height: f64,
) {
    let mut size = 12.0;
    let mut lines = font.wrap(text, size, width, None);
    while size > 4.0 && lines.len() as f64 * font.line_height(size) > height {
        size -= 0.5;
        lines = font.wrap(text, size, width, None);
    }
    let name = canvas.add_font(doc, font.reference());
    let line_height = font.line_height(size);
    let top = MARGIN + height - font.ascent * size;
    canvas
        .w
        .begin_text()
        .font(&name, size)
        .fill_gray(0.0)
        .move_text(left, top);
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            canvas.w.move_text(0.0, -line_height);
        }
        show(&mut canvas.w, font, line, size);
    }
    canvas.w.end_text();
}
