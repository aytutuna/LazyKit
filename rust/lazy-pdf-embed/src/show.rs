//! Showing shaped text with the content writer.

use lazy_pdf_fonts::ContentWriter;
use lazy_pdf_syntax::{Dict, Object, PdfString};

use crate::draw::DrawFont;
use crate::line::{BaseLevel, ShapedLine};

/// Shows the line of text in `font` set in `size`, in display order. A shaper's offsets and advances that differ from
/// the font's become `TJ` adjustments and `Ts` rises; a line whose glyphs do not map one to one to its characters is
/// wrapped in marked content with /ActualText, so that copying gives the logical text.
pub fn show(writer: &mut ContentWriter, font: &DrawFont, text: &str, size: f64) {
    show_line(writer, font, font.shaped(text, BaseLevel::Auto), text, size);
}

/// Shows a run whose direction the layout has already resolved.
pub fn show_run(
    writer: &mut ContentWriter,
    font: &DrawFont,
    text: &str,
    right_to_left: bool,
    size: f64,
) {
    show_line(writer, font, font.run(text, right_to_left), text, size);
}

fn hex(bytes: Vec<u8>) -> Object {
    Object::String(PdfString { bytes, hex: true })
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round_ties_even() / 1000.0
}

fn show_line(
    writer: &mut ContentWriter,
    font: &DrawFont,
    line: Option<std::sync::Arc<ShapedLine>>,
    text: &str,
    size: f64,
) {
    let Some(line) = line else {
        writer.show(&font.encode(text));
        return;
    };
    let actual = line.needs_actual_text || !font.maps_back(&line);
    if actual {
        let mut bytes = vec![0xFE, 0xFF];
        for unit in line.actual_text().encode_utf16() {
            bytes.extend_from_slice(&unit.to_be_bytes());
        }
        let mut properties = Dict::new();
        properties.insert("ActualText", hex(bytes));
        writer.op("BDC", &[Object::name("Span"), Object::Dict(properties)]);
    }

    let mut items: Vec<Object> = Vec::new();
    let mut codes: Vec<u8> = Vec::new();
    let mut adjusted = false;
    let mut carry = 0.0;
    let mut rise = 0.0;
    for entry in &line.glyphs {
        let glyph = entry.shaped;
        let lift = round3(glyph.y_offset * size / 1000.0);
        if lift != rise {
            close(writer, &mut items, &mut codes, &mut adjusted);
            writer.numbers("Ts", &[lift]);
            rise = lift;
        }
        // A TJ number moves the pen left by that much, so the glyph is drawn after -XOffset and the pen then put where
        // the shaper wants it.
        carry -= glyph.x_offset;
        adjust(&mut items, &mut codes, &mut adjusted, &mut carry);
        codes.extend_from_slice(&font.code_of(&line, entry));
        let drift = font.code_width(glyph.glyph) - glyph.advance;
        carry += glyph.x_offset + if drift.abs() > 0.5 { drift } else { 0.0 };
    }
    close(writer, &mut items, &mut codes, &mut adjusted);
    if rise != 0.0 {
        writer.numbers("Ts", &[0.0]);
    }
    if actual {
        writer.end_marked();
    }
}

fn adjust(items: &mut Vec<Object>, codes: &mut Vec<u8>, adjusted: &mut bool, carry: &mut f64) {
    *carry = round3(*carry);
    if *carry == 0.0 {
        return;
    }
    if !codes.is_empty() {
        items.push(hex(std::mem::take(codes)));
    }
    items.push(Object::real(*carry));
    *carry = 0.0;
    *adjusted = true;
}

fn close(
    writer: &mut ContentWriter,
    items: &mut Vec<Object>,
    codes: &mut Vec<u8>,
    adjusted: &mut bool,
) {
    if !codes.is_empty() {
        items.push(hex(std::mem::take(codes)));
    }
    if !items.is_empty() {
        let operand = if *adjusted {
            Object::Array(std::mem::take(items))
        } else {
            items.remove(0)
        };
        writer.op(if *adjusted { "TJ" } else { "Tj" }, &[operand]);
    }
    items.clear();
    *adjusted = false;
}
