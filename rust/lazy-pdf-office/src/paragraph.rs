//! Breaks a paragraph into lines at a width: greedy, as Word fits them, with no kerning.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use lazy_pdf_embed::{FontStyles, is_arabic, is_bidi_control, needs_bidi_cp};
use lazy_pdf_text::BidiParagraph;

use crate::error::{Error, Result};
use crate::fonts::{DEFAULT_FAMILY, FontFace, LayoutFonts};
use crate::linebreak::{self, OBJECT_CODE};
use crate::model::{Align, Field, LineRule, Paragraph, Picture, Run};

// What one character costs while its paragraph is laid out: the atom, its slots in the break tables and the growth
// slack of the vectors, as measured by tests/memory.rs.
const ATOM_BYTES: u64 = 256;

const TOLERANCE: f64 = 0.01;
const TAB_WIDTH: f64 = 36.0;

pub struct Atom {
    pub code: i32,
    pub run: Arc<Run>,
    pub run_face: Rc<FontFace>,
    pub face: Rc<FontFace>,
    pub size: f64,
    pub width: f64,
    /// For a picture in line: its height after it was fitted to the line.
    pub picture_height: f64,
    /// From the left edge of the text area.
    pub x: f64,
    /// Space added after the atom by justification.
    pub extra: f64,
    /// An explicit stop this tab runs to when the text is before it.
    pub stop: Option<f64>,
    /// The bidi embedding level; odd is right to left. Set only for a paragraph that needs the algorithm.
    pub level: i32,
    /// Where the atom starts in the text the bidi algorithm ran on.
    pub unit: usize,
}

impl Atom {
    pub fn picture(&self) -> Option<&Picture> {
        self.run
            .picture
            .as_ref()
            .filter(|_| self.code == OBJECT_CODE)
    }

    pub fn is_space(&self) -> bool {
        matches!(self.code, 0x20 | 0x2000..=0x2006 | 0x2008..=0x200A | 0x1680 | 0x205F)
    }

    pub fn is_tab(&self) -> bool {
        self.code == 9
    }

    pub fn is_newline(&self) -> bool {
        self.code == 10
    }

    pub fn is_zero_width(&self) -> bool {
        self.code == 0x200B || is_bidi_control(self.code)
    }

    pub fn is_right_to_left(&self) -> bool {
        self.level & 1 == 1
    }

    /// The left edge of the room the atom takes: justification adds its gap before a right-to-left atom.
    pub fn box_left(&self) -> f64 {
        if self.is_right_to_left() {
            self.x - self.extra
        } else {
            self.x
        }
    }

    pub fn box_right(&self) -> f64 {
        if self.is_right_to_left() {
            self.x + self.width
        } else {
            self.x + self.width + self.extra
        }
    }

    /// Takes room (or none) but draws nothing.
    pub fn is_blank(&self) -> bool {
        self.is_space() || self.is_tab() || self.is_newline() || self.is_zero_width()
    }
}

#[derive(Default)]
pub struct Line {
    pub atoms: Vec<Atom>,
    pub height: f64,
    /// From the top of the line.
    pub baseline: f64,
    pub start: f64,
}

/// Memory reserved for the characters of a paragraph; it goes back to the budget when the lines are no longer held.
pub struct MemoryShare {
    memory: Rc<Cell<u64>>,
    held: u64,
}

impl Drop for MemoryShare {
    fn drop(&mut self) {
        self.memory.set(self.memory.get() + self.held);
    }
}

pub struct ParagraphLines<'a> {
    pub source: &'a Paragraph,
    pub lines: Vec<Line>,
    pub complex_script: bool,
    pub share: MemoryShare,
}

impl ParagraphLines<'_> {
    pub fn height(&self) -> f64 {
        self.lines.iter().map(|l| l.height).sum()
    }
}

/// `max_height`: the tallest a picture may be, so that one always fits a page.
pub fn run<'a>(
    paragraph: &'a Paragraph,
    fonts: &LayoutFonts,
    area_width: f64,
    max_height: f64,
    field: Option<&dyn Fn(Field) -> String>,
) -> Result<ParagraphLines<'a>> {
    let mut result = ParagraphLines {
        source: paragraph,
        lines: Vec::new(),
        complex_script: false,
        share: MemoryShare {
            memory: fonts.memory(),
            held: 0,
        },
    };
    fonts.spend(1)?;
    let (mut atoms, bidi_needed) = make_atoms(paragraph, fonts, field, &mut result)?;
    let order = if bidi_needed || paragraph.right_to_left {
        Some(bidi_text(&mut atoms, paragraph))
    } else {
        None
    };
    let align = if paragraph.right_to_left {
        paragraph.align.mirrored()
    } else {
        paragraph.align
    };
    if let Some(label_tab) = paragraph.label_tab
        && let Some(atom) = atoms.iter_mut().find(|a| a.is_tab())
    {
        atom.stop = Some(label_tab);
    }
    let left = paragraph.left.max(0.0);
    let first = (paragraph.left + paragraph.first_line).max(0.0);
    let right = (area_width - paragraph.right.max(0.0)).max(left.max(first) + 1.0);
    fit(&mut atoms, right - left.min(first), max_height, paragraph);

    let codes: Vec<i32> = atoms.iter().map(|a| a.code).collect();
    let breaks = linebreak::opportunities(&codes);
    let justify = align == Align::Justify;
    let mut line = Line {
        start: first,
        ..Line::default()
    };
    let mut x = first;
    let mut i = 0;
    let n = atoms.len();
    // The atoms move into lines as they are placed.
    let mut pending: Vec<Option<Atom>> = atoms.into_iter().map(Some).collect();
    while i < n {
        let mut end = i + 1;
        while end < n && !breaks[end] {
            end += 1;
        }
        let mut visible = end;
        while visible > i && {
            let a = pending[visible - 1].as_ref().unwrap();
            a.is_blank() && !a.is_tab()
        } {
            visible -= 1;
        }

        let mut reach = x;
        for k in i..visible {
            let a = pending[k].as_mut().unwrap();
            reach += step(a, reach, left, right, false);
        }
        let too_wide = reach > right + TOLERANCE;
        if too_wide && !line.atoms.is_empty() {
            finish(
                &mut result,
                std::mem::take(&mut line),
                right,
                justify,
                paragraph,
                align,
                order.as_ref(),
                area_width,
                fonts,
            )?;
            line = Line {
                start: left,
                ..Line::default()
            };
            x = left;
            continue;
        }
        for k in i..end {
            // A segment wider than the line is cut where it runs out.
            if too_wide && k < visible && !line.atoms.is_empty() {
                let a = pending[k].as_mut().unwrap();
                if x + step(a, x, left, right, false) > right + TOLERANCE {
                    finish(
                        &mut result,
                        std::mem::take(&mut line),
                        right,
                        justify,
                        paragraph,
                        align,
                        order.as_ref(),
                        area_width,
                        fonts,
                    )?;
                    line = Line {
                        start: left,
                        ..Line::default()
                    };
                    x = left;
                }
            }
            let mut atom = pending[k].take().unwrap();
            atom.x = x;
            x += step(&mut atom, x, left, right, true);
            line.atoms.push(atom);
        }
        if line.atoms.last().is_some_and(|a| a.is_newline()) {
            finish(
                &mut result,
                std::mem::take(&mut line),
                right,
                false,
                paragraph,
                align,
                order.as_ref(),
                area_width,
                fonts,
            )?;
            line = Line {
                start: left,
                ..Line::default()
            };
            x = left;
        }
        i = end;
    }
    finish(
        &mut result,
        line,
        right,
        false,
        paragraph,
        align,
        order.as_ref(),
        area_width,
        fonts,
    )?;
    Ok(result)
}

// A picture wider or taller than the room shrinks, keeping its shape. The height leaves room for the descent, the
// multiple spacing and the space around the paragraph, so the line still fits.
fn fit(atoms: &mut [Atom], width: f64, height: f64, paragraph: &Paragraph) {
    let mut room = height - paragraph.before - paragraph.after;
    if paragraph.rule == LineRule::Multiple && paragraph.line_spacing > 1.0 {
        room /= paragraph.line_spacing;
    }
    for atom in atoms.iter_mut() {
        if atom.picture().is_none() {
            continue;
        }
        let limit = room - atom.run_face.descent * atom.size;
        let scale = f64::min(
            1.0,
            f64::min(
                width.max(1.0) / atom.width,
                limit.max(1.0) / atom.picture_height,
            ),
        );
        atom.width *= scale;
        atom.picture_height *= scale;
    }
}

// The width an atom takes at x. A tab runs to the hanging indent or the next default stop, never past the right edge.
fn step(atom: &mut Atom, x: f64, left: f64, right: f64, place: bool) -> f64 {
    if !atom.is_tab() {
        return atom.width;
    }
    let mut stop = if x < left - TOLERANCE {
        left
    } else {
        ((x / TAB_WIDTH).floor() + 1.0) * TAB_WIDTH
    };
    if let Some(explicit) = atom.stop
        && x < explicit - TOLERANCE
    {
        stop = if x < left - TOLERANCE {
            left.min(explicit)
        } else {
            explicit
        };
    }
    let width = (stop.min(right.max(x)) - x).max(0.0);
    if place {
        atom.width = width;
    }
    width
}

fn face_of(run: &Run, fonts: &LayoutFonts) -> Result<Rc<FontFace>> {
    let style = FontStyles::new(run.bold, run.italic);
    fonts
        .find(&run.family, style)
        .or_else(|| fonts.find(DEFAULT_FAMILY, style))
        .ok_or_else(|| Error::unsupported("No font file can draw this text."))
}

pub fn size_of(run: &Run) -> f64 {
    if run.size > 0.0 {
        run.size.min(1000.0)
    } else {
        11.0
    }
}

fn make_atoms(
    paragraph: &Paragraph,
    fonts: &LayoutFonts,
    field: Option<&dyn Fn(Field) -> String>,
    result: &mut ParagraphLines,
) -> Result<(Vec<Atom>, bool)> {
    let mut bidi = false;
    let mut atoms: Vec<Atom> = Vec::with_capacity(
        paragraph
            .runs
            .iter()
            .map(|r| r.text.len())
            .sum::<usize>()
            .min(1 << 20),
    );
    for run in &paragraph.runs {
        let face = face_of(run, fonts)?;
        let size = size_of(run);
        if let Some(picture) = &run.picture {
            fonts.spend(1)?;
            fonts.hold(ATOM_BYTES)?;
            result.share.held += ATOM_BYTES;
            atoms.push(Atom {
                code: OBJECT_CODE,
                run: run.clone(),
                run_face: face.clone(),
                face,
                size,
                width: picture.width,
                picture_height: picture.height,
                x: 0.0,
                extra: 0.0,
                stop: None,
                level: 0,
                unit: 0,
            });
            continue;
        }
        let shown;
        let text: &str = match field {
            Some(f) if run.field != Field::None => {
                shown = f(run.field);
                &shown
            }
            _ => &run.text,
        };
        for ch in text.chars() {
            let code = ch as i32;
            if matches!(code, 0xAD | 0x200C | 0x200D | 0x2060 | 0xFEFF | OBJECT_CODE)
                || (code < 0x20 && code != 9 && code != 10)
                || (0x7F..0xA0).contains(&code)
            {
                continue;
            }
            fonts.spend(1)?;
            fonts.hold(ATOM_BYTES)?;
            result.share.held += ATOM_BYTES;
            bidi |= run.rtl || needs_bidi_cp(code);
            if matches!(code, 0x0900..=0x0EFF | 0x0F00..=0x109F | 0x1780..=0x17FF) {
                result.complex_script = true;
            }
            let mut atom = Atom {
                code,
                run: run.clone(),
                run_face: face.clone(),
                face: face.clone(),
                size,
                width: 0.0,
                picture_height: 0.0,
                x: 0.0,
                extra: 0.0,
                stop: None,
                level: 0,
                unit: 0,
            };
            if !atom.is_blank() || atom.is_space() {
                atom.face = fonts.choose(&face, code);
                atom.width = atom.face.advance(code) * size;
            }
            atoms.push(atom);
        }
    }
    measure_joined(&mut atoms, fonts);
    Ok((atoms, bidi))
}

fn is_arabic_atom(atom: &Atom) -> bool {
    atom.picture().is_none() && is_arabic(atom.code)
}

// The writer draws an Arabic stretch with the joined glyphs of the shaper, whose advances differ from the isolated
// letters'. Each glyph's advance goes to the atom its cluster starts in; the rest of a ligature gets none.
fn measure_joined(atoms: &mut [Atom], fonts: &LayoutFonts) {
    if !fonts.source().shaping() {
        return;
    }
    let mut i = 0;
    while i < atoms.len() {
        if !is_arabic_atom(&atoms[i]) {
            i += 1;
            continue;
        }
        let mut end = i + 1;
        while end < atoms.len()
            && is_arabic_atom(&atoms[end])
            && Arc::ptr_eq(&atoms[end].run, &atoms[i].run)
            && Rc::ptr_eq(&atoms[end].face, &atoms[i].face)
        {
            end += 1;
        }
        let mut text = String::new();
        let mut starts = Vec::with_capacity(end - i);
        let mut units = 0;
        for a in &atoms[i..end] {
            starts.push(units);
            units += a.code_utf16();
            text.push(char::from_u32(a.code as u32).unwrap_or('\u{FFFD}'));
        }
        if let Some(glyphs) = fonts.shape(&atoms[i].face, &text, true) {
            for a in &mut atoms[i..end] {
                a.width = 0.0;
            }
            let size = atoms[i].size;
            for glyph in glyphs {
                let cluster = glyph.cluster.min(units.saturating_sub(1));
                let at = match starts.binary_search(&cluster) {
                    Ok(at) => at,
                    Err(at) => at - 1,
                };
                atoms[i + at].width += glyph.advance / 1000.0 * size;
            }
        }
        i = end;
    }
}

impl Atom {
    fn code_utf16(&self) -> usize {
        if self.code > 0xFFFF { 2 } else { 1 }
    }
}

// The text the bidi algorithm runs on: one character an atom (a tab and a line break are neutral), and a
// right-to-left run inside a left-to-right paragraph embedded, so that the neutral characters in it go with its
// direction.
fn bidi_text(atoms: &mut [Atom], paragraph: &Paragraph) -> BidiParagraph {
    let mut text = String::with_capacity(atoms.len() + 2);
    let mut units = 0usize;
    let mut embedded = false;
    for atom in atoms.iter_mut() {
        let inside = atom.run.rtl && !paragraph.right_to_left;
        if inside != embedded {
            text.push(if inside { '\u{202B}' } else { '\u{202C}' });
            units += 1;
            embedded = inside;
        }
        atom.unit = units;
        if atom.is_newline() {
            text.push(' ');
            units += 1;
        } else {
            text.push(char::from_u32(atom.code as u32).unwrap_or('\u{FFFD}'));
            units += atom.code_utf16();
        }
    }
    if embedded {
        text.push('\u{202C}');
    }
    BidiParagraph::new(&text, Some(i32::from(paragraph.right_to_left)))
}

fn finish(
    result: &mut ParagraphLines,
    mut line: Line,
    right: f64,
    justify: bool,
    paragraph: &Paragraph,
    align: Align,
    bidi: Option<&BidiParagraph>,
    area_width: f64,
    fonts: &LayoutFonts,
) -> Result<()> {
    align_line(&mut line, right, align, justify);
    if let Some(bidi) = bidi {
        reorder(&mut line, bidi, paragraph.right_to_left, area_width);
    }
    measure(&mut line, paragraph, fonts)?;
    fonts.spend(1)?;
    result.lines.push(line);
    Ok(())
}

fn align_line(line: &mut Line, right: f64, align: Align, justify: bool) {
    let Some(ink) = line.atoms.iter().rposition(|a| !a.is_blank() || a.is_tab()) else {
        return;
    };
    let last = &line.atoms[ink];
    let room = (right - line.start - (last.x + last.width - line.start)).max(0.0);
    if align == Align::Center || align == Align::Right {
        let shift = if align == Align::Center {
            room / 2.0
        } else {
            room
        };
        for a in &mut line.atoms {
            a.x += shift;
        }
    } else if justify && room > 0.0 && !line.atoms.iter().any(|a| a.is_tab()) {
        let gaps = line.atoms[..ink].iter().filter(|a| a.code == 0x20).count();
        if gaps == 0 {
            return;
        }
        let extra = room / gaps as f64;
        let mut shift = 0.0;
        for (k, a) in line.atoms.iter_mut().enumerate() {
            a.x += shift;
            if k < ink && a.code == 0x20 {
                a.extra = extra;
                shift += extra;
            }
        }
    }
}

// The atoms were placed in logical order from the start edge. Put them in display order (L2), left to right, from
// where the line starts: the left of the text area, or for a right-to-left paragraph the right edge, which the area
// width gives.
fn reorder(line: &mut Line, bidi: &BidiParagraph, right_to_left: bool, area_width: f64) {
    let atoms = &mut line.atoms;
    if atoms.is_empty() {
        return;
    }
    let first = atoms[0].unit;
    let end = atoms[atoms.len() - 1].unit + atoms[atoms.len() - 1].code_utf16();
    let levels = bidi.line_levels(first, end);
    for atom in atoms.iter_mut() {
        atom.level = match levels.get(atom.unit - first) {
            Some(&l) if l >= 0 => l,
            _ => bidi.level,
        };
    }

    let mut visual: Vec<usize> = (0..atoms.len()).collect();
    let highest = atoms.iter().map(|a| a.level).max().unwrap_or(0);
    let lowest_odd = atoms
        .iter()
        .filter(|a| a.is_right_to_left())
        .map(|a| a.level)
        .min()
        .unwrap_or(i32::MAX);
    let mut level = highest;
    while level >= lowest_odd {
        let mut i = 0;
        while i < visual.len() {
            if atoms[visual[i]].level < level {
                i += 1;
                continue;
            }
            let mut j = i;
            while j + 1 < visual.len() && atoms[visual[j + 1]].level >= level {
                j += 1;
            }
            visual[i..=j].reverse();
            i = j + 1;
        }
        level -= 1;
    }

    let total: f64 = atoms.iter().map(|a| a.width + a.extra).sum();
    let mut x = if right_to_left {
        area_width - atoms[0].x - total
    } else {
        atoms[0].x
    };
    for k in visual {
        let atom = &mut atoms[k];
        atom.x = x + if atom.is_right_to_left() {
            atom.extra
        } else {
            0.0
        };
        x += atom.width + atom.extra;
    }
}

// A single-spaced line is the tallest ascent plus the deepest descent, the line gap included; the extra of a larger
// spacing goes above the text, as in Word.
fn measure(line: &mut Line, paragraph: &Paragraph, fonts: &LayoutFonts) -> Result<()> {
    let (mut ascent, mut descent) = (0.0f64, 0.0f64);
    if !line.atoms.is_empty() {
        for a in &line.atoms {
            let body = if a.picture().is_none() {
                a.run_face.ascent * a.size
            } else {
                a.picture_height
            };
            ascent = ascent.max(body + a.run.shift.max(0.0));
            descent = descent.max(a.run_face.descent * a.size + (-a.run.shift).max(0.0));
        }
    } else {
        let default = Arc::new(Run::default());
        let run = paragraph.runs.first().unwrap_or(&default);
        let face = face_of(run, fonts)?;
        ascent = face.ascent * size_of(run);
        descent = face.descent * size_of(run);
    }
    let natural = ascent + descent;
    let spacing = if paragraph.line_spacing > 0.0 {
        paragraph.line_spacing
    } else {
        1.0
    };
    line.height = match paragraph.rule {
        LineRule::Exact => spacing,
        LineRule::AtLeast => natural.max(spacing),
        LineRule::Multiple => natural * spacing,
    };
    line.baseline = line.height - descent;
    Ok(())
}
