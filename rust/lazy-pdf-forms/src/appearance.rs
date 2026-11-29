//! Draws the /AP /N streams of widgets from the field's value, /DA, /Q and the widget's /MK. The system renderer
//! ignores /NeedAppearances, so every value that changes goes through here.

use lazy_pdf_annots::border::{self, BorderStyle};
use lazy_pdf_annots::canvas::Canvas;
use lazy_pdf_annots::default_appearance;
use lazy_pdf_annots::util;
use lazy_pdf_fonts::Standard14;
use lazy_pdf_syntax::{Dict, Document, Object};

use crate::font::{FormFont, replace_line_endings};
use crate::model::{Field, FieldKind, Widget, flag};

const MIN_AUTO_SIZE: f64 = 4.0;
const MAX_AUTO_MULTILINE: f64 = 12.0;
const MAX_SIZE: f64 = 200.0;
/// A comb field with more cells than this is drawn as one line of text, without dividers.
const MAX_COMB_CELLS: i64 = 1000;
const SELECTION: [f64; 3] = [0.6, 0.75, 0.85];

const CHECK: char = '4';
const CIRCLE: char = 'l';
const CROSS: char = '8';
const DIAMOND: char = 'u';
const SQUARE: char = 'n';
const STAR: char = 'H';

/// What a widget's /MK, border and /DA say about how it is drawn (ISO 32000-1 12.5.5, 12.7.3.3, 12.5.6.19).
pub struct Look {
    pub rect_width: f64,
    pub rect_height: f64,
    pub rotation: i64,
    pub background: Option<Vec<f64>>,
    pub border_color: Option<Vec<f64>>,
    pub border_width: f64,
    pub style: BorderStyle,
    pub dash: Vec<f64>,
    pub caption: Option<String>,
    pub text_color: Vec<f64>,
    pub font_size: f64,
    pub font_name: String,
    pub alignment: i64,
}

fn color_of(doc: &mut Document, mk: Option<&Dict>, key: &str) -> Option<Vec<f64>> {
    let numbers = util::numbers(doc, mk.and_then(|d| d.get(key)));
    matches!(numbers.len(), 1 | 3 | 4).then_some(numbers)
}

impl Look {
    /// The size of the space the appearance is drawn in: the rectangle turned by /MK /R.
    pub fn width(&self) -> f64 {
        if self.rotation % 180 == 0 {
            self.rect_width
        } else {
            self.rect_height
        }
    }

    pub fn height(&self) -> f64 {
        if self.rotation % 180 == 0 {
            self.rect_height
        } else {
            self.rect_width
        }
    }

    /// Where the border ends and the content may start: bevels and insets take twice the width.
    pub fn inset(&self) -> f64 {
        if self.border_color.is_none() {
            0.0
        } else if matches!(self.style, BorderStyle::Beveled | BorderStyle::Inset) {
            2.0 * self.border_width
        } else {
            self.border_width
        }
    }

    pub fn of(doc: &mut Document, field: &Field, widget: &Widget) -> Look {
        let d = &widget.dict;
        let mk = util::dict(doc, d, "MK");
        let border = border::read(doc, d);
        let da = util::text(doc, d, "DA").or_else(|| field.default_appearance.clone());
        let parsed = default_appearance::parse(da.as_deref());
        let r = mk
            .as_ref()
            .and_then(|m| util::integer(doc, m, "R"))
            .unwrap_or(0);
        let rotation = (r % 360 + 360) % 360 / 90 * 90;
        let stroke = color_of(doc, mk.as_ref(), "BC");
        let alignment = util::integer(doc, d, "Q").unwrap_or(field.alignment);
        Look {
            rect_width: widget.rect.width(),
            rect_height: widget.rect.height(),
            rotation,
            background: color_of(doc, mk.as_ref(), "BG"),
            border_width: if stroke.is_none() { 0.0 } else { border.width },
            border_color: stroke,
            style: border.style,
            dash: border.dash,
            caption: mk.as_ref().and_then(|m| util::text(doc, m, "CA")),
            text_color: parsed.color.unwrap_or_else(|| vec![0.0]),
            font_size: parsed.size.unwrap_or(0.0),
            font_name: parsed.font.unwrap_or_else(|| "Helv".into()),
            alignment,
        }
    }
}

fn new_canvas(look: &Look) -> Canvas {
    Canvas::new(0.0, 0.0, look.width(), look.height())
}

// The form's BBox is the unrotated drawing space; /Matrix turns it into the widget's rectangle.
fn finish(canvas: Canvas, look: &Look) -> lazy_pdf_syntax::Stream {
    let mut stream = canvas.into_stream();
    let (w, h) = (look.rect_width, look.rect_height);
    let m: [f64; 6] = match look.rotation {
        90 => [0.0, 1.0, -1.0, 0.0, w, 0.0],
        180 => [-1.0, 0.0, 0.0, -1.0, w, h],
        270 => [0.0, -1.0, 1.0, 0.0, 0.0, h],
        _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
    };
    stream.dict.insert(
        "Matrix",
        Object::Array(m.iter().map(|n| Object::real(*n)).collect()),
    );
    stream
}

fn frame(c: &mut Canvas, look: &Look, ellipse: bool) {
    let (w, h, bw) = (look.width(), look.height(), look.border_width);
    if let Some(background) = &look.background
        && c.color(Some(background), false)
    {
        if ellipse {
            c.ellipse(0.0, 0.0, w, h);
        } else {
            c.w.rect(0.0, 0.0, w, h);
        }
        c.w.fill();
    }
    let Some(border_color) = &look.border_color else {
        return;
    };
    if bw <= 0.0 || !c.color(Some(border_color), true) {
        return;
    }
    if look.style == BorderStyle::Underline {
        c.stroke_style(bw, None);
        c.move_to(0.0, bw / 2.0).line_to(w, bw / 2.0);
        c.w.stroke();
        return;
    }
    let dash: Option<Vec<f64>> = (look.style == BorderStyle::Dashed).then(|| {
        if look.dash.is_empty() {
            vec![3.0]
        } else {
            look.dash.clone()
        }
    });
    c.stroke_style(bw, dash.as_deref());
    if ellipse {
        c.ellipse(bw / 2.0, bw / 2.0, w - bw / 2.0, h - bw / 2.0);
    } else {
        c.w.rect(bw / 2.0, bw / 2.0, w - bw, h - bw);
    }
    c.w.stroke();
    if ellipse || !matches!(look.style, BorderStyle::Beveled | BorderStyle::Inset) {
        return;
    }
    let raised = look.style == BorderStyle::Beveled;
    c.color(Some(if raised { &[1.0] } else { &[0.5] }), false);
    c.polyline(
        &[
            (bw, bw),
            (bw, h - bw),
            (w - bw, h - bw),
            (w - 2.0 * bw, h - 2.0 * bw),
            (2.0 * bw, h - 2.0 * bw),
            (2.0 * bw, 2.0 * bw),
        ],
        true,
    );
    c.w.fill();
    c.color(Some(if raised { &[0.5] } else { &[0.75] }), false);
    c.polyline(
        &[
            (w - bw, h - bw),
            (w - bw, bw),
            (bw, bw),
            (2.0 * bw, 2.0 * bw),
            (w - 2.0 * bw, 2.0 * bw),
            (w - 2.0 * bw, h - 2.0 * bw),
        ],
        true,
    );
    c.w.fill();
}

type Placed = (String, f64, f64);

// Text goes in marked content /Tx and a clip of the field's interior, as Acrobat writes it.
fn show_lines(
    doc: &mut Document,
    c: &mut Canvas,
    look: &Look,
    font: &FormFont,
    size: f64,
    lines: &[Placed],
) {
    let name = c.add_font(doc, font.reference);
    let inset = look.inset();
    c.w.begin_marked("Tx").save();
    c.w.rect(
        inset,
        inset,
        (look.width() - 2.0 * inset).max(0.0),
        (look.height() - 2.0 * inset).max(0.0),
    )
    .clip();
    c.color(Some(&look.text_color), false);
    c.w.begin_text().font(&name, size);
    for (text, x, y) in lines {
        if text.is_empty() {
            continue;
        }
        c.w.text_matrix([1.0, 0.0, 0.0, 1.0, *x, *y]);
        font.show(&mut c.w, text, size);
    }
    c.w.end_text().restore().end_marked();
}

fn bullets(font: &FormFont, text: &str) -> String {
    let mark = if font.can_show("\u{2022}") {
        '\u{2022}'
    } else {
        '*'
    };
    text.chars().map(|_| mark).collect()
}

// A field with no /Q starts text on the right when the text is right to left.
fn aligned(look: &Look, font: &FormFont, line: &str) -> i64 {
    if look.alignment == 0 && font.is_right_to_left(line) {
        2
    } else {
        look.alignment
    }
}

fn aligned_x(alignment: i64, width: f64, pad: f64, text_width: f64) -> f64 {
    match alignment {
        1 => (width - text_width) / 2.0,
        2 => width - pad - text_width,
        _ => pad,
    }
}

// 12.7.4.3: with the size 0 a multiline field starts at 12 points and shrinks until the text fits.
fn multiline(
    font: &FormFont,
    text: &str,
    look: &Look,
    available_width: f64,
    pad: f64,
) -> (f64, Vec<String>) {
    let height = look.height() - 2.0 * pad;
    if look.font_size > 0.0 {
        return (
            look.font_size,
            font.wrap(text, look.font_size, available_width),
        );
    }
    let mut size = MAX_AUTO_MULTILINE;
    loop {
        let lines = font.wrap(text, size, available_width);
        if size <= MIN_AUTO_SIZE || lines.len() as f64 * font.line_height(size) <= height {
            return (size, lines);
        }
        size -= 0.5;
    }
}

fn set_normal(doc: &mut Document, widget: &Widget, normal: Object) {
    let Some(number) = widget.number else {
        return;
    };
    let live = match doc.get(number).as_deref().and_then(|o| o.as_dict()) {
        Some(d) => d.clone(),
        None => return,
    };
    let mut ap = util::dict(doc, &live, "AP").unwrap_or_default();
    ap.insert("N", normal);
    util::edit(doc, number, |d| d.insert("AP", Object::Dict(ap)));
}

fn add_stream(doc: &mut Document, stream: lazy_pdf_syntax::Stream) -> Object {
    match doc.add(Object::Stream(stream)) {
        Ok(r) => Object::Ref(r),
        Err(_) => Object::Null,
    }
}

/// Replaces the widget's /AP. `display` is the text shown (formatted, for text and choice fields) and `font` the font
/// it is set in; a check box or radio button needs no font; `on_state` names the "on" state of a button that has none
/// yet. Signature fields are left as they are.
pub fn apply(
    doc: &mut Document,
    field: &Field,
    widget: &Widget,
    font: Option<&FormFont>,
    display: &str,
    color: Option<&[f64]>,
    on_state: Option<&str>,
) {
    if widget.rect.is_empty() || field.kind == FieldKind::Signature {
        return;
    }
    let mut look = Look::of(doc, field, widget);
    if let Some(color) = color {
        look.text_color = color.to_vec();
    }
    match field.kind {
        FieldKind::CheckBox | FieldKind::Radio => buttons(doc, field, widget, &look, on_state),
        FieldKind::PushButton => {
            if util::dict(doc, &widget.dict, "MK").is_some_and(|mk| mk.contains_key("I")) {
                return;
            }
            let Some(font) = font else {
                return;
            };
            let stream = push_button(doc, &look, font);
            let normal = add_stream(doc, stream);
            set_normal(doc, widget, normal);
        }
        FieldKind::ListBox => {
            let Some(font) = font else {
                return;
            };
            let stream = list_box(doc, field, &look, font);
            let normal = add_stream(doc, stream);
            set_normal(doc, widget, normal);
        }
        _ => {
            let Some(font) = font else {
                return;
            };
            let stream = text_field(doc, field, &look, font, display);
            let normal = add_stream(doc, stream);
            set_normal(doc, widget, normal);
        }
    }
}

fn text_field(
    doc: &mut Document,
    field: &Field,
    look: &Look,
    font: &FormFont,
    display: &str,
) -> lazy_pdf_syntax::Stream {
    let mut c = new_canvas(look);
    frame(&mut c, look, false);
    let mut text = if field.has(flag::PASSWORD) {
        bullets(font, display)
    } else {
        display.to_string()
    };
    if text.is_empty() {
        return finish(c, look);
    }
    let inset = look.inset();
    let pad = inset + 1.0;
    let available_width = (look.width() - 2.0 * pad).max(1.0);
    let line_fit = (look.height() - 2.0 * inset - 2.0) / (font.ascent - font.descent);

    if field.has(flag::COMB)
        && field.max_length > 0
        && field.max_length <= MAX_COMB_CELLS
        && !field.has(flag::MULTILINE)
    {
        comb(doc, &mut c, field, look, font, &text);
    } else if field.has(flag::MULTILINE) {
        let (size, lines) = multiline(font, &text, look, available_width, pad);
        let mut y = look.height() - pad - font.ascent * size;
        let mut placed: Vec<Placed> = Vec::new();
        for line in lines {
            let x = aligned_x(
                aligned(look, font, &line),
                look.width(),
                pad,
                font.width(&line, size),
            );
            placed.push((line, x, y));
            y -= font.line_height(size);
        }
        show_lines(doc, &mut c, look, font, size, &placed);
    } else {
        text = replace_line_endings(&text, " ");
        let mut size = if look.font_size > 0.0 {
            look.font_size
        } else {
            MAX_SIZE.min(MIN_AUTO_SIZE.max(line_fit))
        };
        let mut width = font.width(&text, size);
        if look.font_size <= 0.0 && width > available_width {
            size = MIN_AUTO_SIZE.max(size * available_width / width);
        }
        width = font.width(&text, size);
        let baseline = (look.height() - font.line_height(size)) / 2.0 - font.descent * size;
        let x = aligned_x(aligned(look, font, &text), look.width(), pad, width);
        show_lines(doc, &mut c, look, font, size, &[(text, x, baseline)]);
    }
    finish(c, look)
}

fn comb(
    doc: &mut Document,
    c: &mut Canvas,
    field: &Field,
    look: &Look,
    font: &FormFont,
    text: &str,
) {
    let chars: Vec<String> = text
        .chars()
        .take(field.max_length as usize)
        .map(|r| r.to_string())
        .collect();
    let inset = look.inset();
    let max = field.max_length as f64;
    let cell = (look.width() - 2.0 * inset) / max;
    let mut size = look.font_size;
    if size <= 0.0 {
        size = MAX_SIZE.min(
            MIN_AUTO_SIZE.max((look.height() - 2.0 * inset - 2.0) / (font.ascent - font.descent)),
        );
        let widest = chars
            .iter()
            .map(|ch| font.width(ch, 1.0))
            .fold(f64::MIN, f64::max);
        if widest * size > cell - 1.0 {
            size = MIN_AUTO_SIZE.max((cell - 1.0) / widest);
        }
    }
    if let Some(border) = &look.border_color
        && look.border_width > 0.0
        && c.color(Some(border), true)
    {
        c.stroke_style(look.border_width, None);
        for i in 1..field.max_length {
            let x = inset + cell * i as f64;
            c.move_to(x, 0.0).line_to(x, look.height());
        }
        c.w.stroke();
    }
    let baseline = (look.height() - font.line_height(size)) / 2.0 - font.descent * size;
    // A short text sits at the start, in the middle or at the end of the cells as /Q says.
    let offset = (max - chars.len() as f64) * cell * look.alignment as f64 / 2.0;
    let placed: Vec<Placed> = chars
        .iter()
        .enumerate()
        .map(|(i, ch)| {
            (
                ch.clone(),
                inset + offset + cell * i as f64 + (cell - font.width(ch, size)) / 2.0,
                baseline,
            )
        })
        .collect();
    show_lines(doc, c, look, font, size, &placed);
}

fn list_box(
    doc: &mut Document,
    field: &Field,
    look: &Look,
    font: &FormFont,
) -> lazy_pdf_syntax::Stream {
    let mut c = new_canvas(look);
    frame(&mut c, look, false);
    let inset = look.inset();
    let pad = inset + 1.0;
    let size = if look.font_size > 0.0 {
        look.font_size
    } else {
        MAX_AUTO_MULTILINE
    };
    let row = font.line_height(size);
    let visible = (((look.height() - 2.0 * pad) / row) as i64).max(1);
    let selected = selected_indexes(doc, field);
    let count = field.options.len() as i64;
    let mut top = util::integer(doc, &field.dict, "TI")
        .unwrap_or(0)
        .clamp(0, (count - 1).max(0));
    if let Some(&first) = selected.first() {
        if first < top {
            top = first;
        } else if first >= top.saturating_add(visible) {
            top = first.saturating_sub(visible).saturating_add(1);
        }
    }
    top = top.clamp(0, (count - visible).max(0));
    if let Some(number) = field.number {
        util::edit(doc, number, |d| {
            if top > 0 {
                d.insert("TI", Object::int(top));
            } else {
                d.remove("TI");
            }
        });
    }
    let mut lines: Vec<Placed> = Vec::new();
    let mut i = top;
    while i < count && i < top.saturating_add(visible).saturating_add(1) {
        let row_top = look.height() - pad - (i - top) as f64 * row;
        if selected.contains(&i) && c.color(Some(&SELECTION), false) {
            c.w.rect(inset, row_top - row, look.width() - 2.0 * inset, row)
                .fill();
        }
        let display = &field.options[i as usize].display;
        lines.push((
            display.clone(),
            aligned_x(look.alignment, look.width(), pad, font.width(display, size)),
            row_top - font.ascent * size,
        ));
        i += 1;
    }
    show_lines(doc, &mut c, look, font, size, &lines);
    finish(c, look)
}

/// /I names the selected items by index; without it the values in /V are looked up in /Opt.
pub fn selected_indexes(doc: &mut Document, field: &Field) -> Vec<i64> {
    let mut chosen = Vec::new();
    if let Some(indexes) = util::array(doc, &field.dict, "I") {
        for item in &indexes {
            let value = doc
                .resolve(item)
                .and_then(|v| v.as_number().and_then(|n| n.integer()));
            if let Some(i) = value.filter(|i| *i >= 0 && (*i as usize) < field.options.len()) {
                chosen.push(i);
            }
        }
    } else {
        for (i, option) in field.options.iter().enumerate() {
            if field.selected.contains(&option.export) {
                chosen.push(i as i64);
            }
        }
    }
    chosen.sort_unstable();
    chosen
}

fn buttons(
    doc: &mut Document,
    field: &Field,
    widget: &Widget,
    look: &Look,
    on_state: Option<&str>,
) {
    let on = widget
        .on_state
        .clone()
        .or_else(|| on_state.map(String::from))
        .unwrap_or_else(|| "Yes".into());
    let mark = look
        .caption
        .as_deref()
        .and_then(|c| c.chars().next())
        .unwrap_or(if field.kind == FieldKind::Radio {
            CIRCLE
        } else {
            CHECK
        });
    let round = field.kind == FieldKind::Radio && mark == CIRCLE;
    let on_stream = button_state(doc, look, mark, round, true);
    let on_object = add_stream(doc, on_stream);
    let off_stream = button_state(doc, look, mark, round, false);
    let off_object = add_stream(doc, off_stream);
    let mut states = Dict::new();
    states.insert(&on, on_object);
    states.insert("Off", off_object);
    set_normal(doc, widget, Object::Dict(states));
}

fn button_state(
    doc: &mut Document,
    look: &Look,
    mark: char,
    round: bool,
    is_on: bool,
) -> lazy_pdf_syntax::Stream {
    let mut c = new_canvas(look);
    frame(&mut c, look, round);
    if is_on {
        draw_mark(doc, &mut c, look, mark);
    }
    finish(c, look)
}

fn draw_mark(doc: &mut Document, c: &mut Canvas, look: &Look, mark: char) {
    let available = (look.width().min(look.height()) - 2.0 * (look.inset() + 1.0)).max(1.0);
    let s = if look.font_size > 0.0 {
        look.font_size.min(available)
    } else {
        available
    };
    let (cx, cy) = (look.width() / 2.0, look.height() / 2.0);
    c.w.begin_marked("Tx").save();
    c.color(Some(&look.text_color), false);
    c.color(Some(&look.text_color), true);
    match mark {
        CHECK => {
            c.w.numbers("J", &[1.0])
                .numbers("j", &[1.0])
                .line_width(0.14 * s);
            c.move_to(cx - 0.30 * s, cy - 0.02 * s)
                .line_to(cx - 0.08 * s, cy - 0.26 * s)
                .line_to(cx + 0.32 * s, cy + 0.30 * s);
            c.w.stroke();
        }
        CROSS => {
            c.w.numbers("J", &[1.0]).line_width(0.14 * s);
            c.move_to(cx - 0.28 * s, cy - 0.28 * s)
                .line_to(cx + 0.28 * s, cy + 0.28 * s);
            c.move_to(cx - 0.28 * s, cy + 0.28 * s)
                .line_to(cx + 0.28 * s, cy - 0.28 * s);
            c.w.stroke();
        }
        CIRCLE => {
            c.ellipse(cx - 0.3 * s, cy - 0.3 * s, cx + 0.3 * s, cy + 0.3 * s);
            c.w.fill();
        }
        DIAMOND => {
            c.polyline(
                &[
                    (cx, cy + 0.38 * s),
                    (cx + 0.38 * s, cy),
                    (cx, cy - 0.38 * s),
                    (cx - 0.38 * s, cy),
                ],
                true,
            );
            c.w.fill();
        }
        SQUARE => {
            c.w.rect(cx - 0.28 * s, cy - 0.28 * s, 0.56 * s, 0.56 * s)
                .fill();
        }
        STAR => {
            let mut points = Vec::new();
            for i in 0..10 {
                let r = (if i % 2 == 0 { 0.44 } else { 0.18 }) * s;
                let angle = std::f64::consts::PI / 2.0 + f64::from(i) * std::f64::consts::PI / 5.0;
                points.push((cx + r * angle.cos(), cy + r * angle.sin() - 0.02 * s));
            }
            c.polyline(&points, true);
            c.w.fill();
        }
        other => dingbat(doc, c, other, s, cx, cy),
    }
    c.w.restore().end_marked();
}

fn dingbat(doc: &mut Document, c: &mut Canvas, mark: char, size: f64, cx: f64, cy: f64) {
    let Some(zapf) = Standard14::find("ZapfDingbats") else {
        return;
    };
    let mut font = Dict::new();
    font.insert("Type", Object::name("Font"));
    font.insert("Subtype", Object::name("Type1"));
    font.insert("BaseFont", Object::name(&zapf.name));
    let Ok(reference) = doc.add(Object::Dict(font)) else {
        return;
    };
    let code = (mark as u32 & 0xFF) as u8;
    let width = zapf.built_in_encoding()[usize::from(code)]
        .and_then(|glyph| zapf.width_of(glyph))
        .map_or(800.0, |w| w as f64);
    let name = c.add_font(doc, reference);
    c.w.begin_text()
        .font(&name, size)
        .text_matrix([
            1.0,
            0.0,
            0.0,
            1.0,
            cx - width * size / 2000.0,
            cy - 0.35 * size,
        ])
        .show(&[code]);
    c.w.end_text();
}

fn push_button(doc: &mut Document, look: &Look, font: &FormFont) -> lazy_pdf_syntax::Stream {
    let mut c = new_canvas(look);
    frame(&mut c, look, false);
    let Some(caption) = look.caption.as_deref().filter(|c| !c.is_empty()) else {
        return finish(c, look);
    };
    let pad = look.inset() + 1.0;
    let mut size = look.font_size;
    if size <= 0.0 {
        size =
            MAX_SIZE
                .min(MIN_AUTO_SIZE.max(
                    (look.height() - 2.0 * look.inset() - 2.0) / (font.ascent - font.descent),
                ));
        let width = font.width(caption, size);
        if width > look.width() - 2.0 * pad {
            size = MIN_AUTO_SIZE.max(size * (look.width() - 2.0 * pad) / width);
        }
    }
    let baseline = (look.height() - font.line_height(size)) / 2.0 - font.descent * size;
    let x = (look.width() - font.width(caption, size)) / 2.0;
    show_lines(
        doc,
        &mut c,
        look,
        font,
        size,
        &[(caption.to_string(), x, baseline)],
    );
    finish(c, look)
}
