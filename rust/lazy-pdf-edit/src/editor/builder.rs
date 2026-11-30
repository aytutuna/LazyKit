//! Turns new text into pieces in the font of the text it replaces, or a stand-in where that font lacks the glyphs.

use std::collections::HashMap;
use std::sync::Arc;

use lazy_pdf_embed::{DrawFont, Embedder, FontSource, needs_bidi, show};
use lazy_pdf_fonts::{ContentWriter, PdfFont};
use lazy_pdf_syntax::{Document, Object, Page};

use super::batch::{Conflict, EditBatch};
use super::codec::{FontCodec, font_match};
use super::model::{EditGlyph, PageUnit};
use super::patch::ShowItem;

/// A font that stood in for the one in the file because that one had no glyph for some characters.
#[derive(Debug, Clone, PartialEq)]
pub struct FontSubstitution {
    /// The base font name of the font in the file.
    pub original: String,
    /// The family the stand-in was asked for.
    pub replacement: String,
    /// The characters it draws.
    pub characters: String,
    /// The stand-in is embedded in the file; otherwise it is a Standard 14 font.
    pub embedded: bool,
}

/// One character of new text, ready for a show operator.
#[derive(Clone)]
pub struct EditPiece {
    pub text: String,
    pub bytes: Vec<u8>,
    /// How far it moves the text position, in text space units (character and word spacing and horizontal scaling in).
    pub advance: f64,
    /// The resource name of the stand-in font; none for the font in force.
    pub font: Option<String>,
    /// The stand-in font the bytes were made in; its pieces are shaped together when the line is written.
    pub draw: Option<Arc<DrawFont>>,
    /// The piece is a whole shaped run: `text` is its logical text and `bytes` is not used.
    pub shaped: bool,
    /// A space the font has no glyph for is a move instead, in thousandths of the size.
    pub shift: Option<f64>,
}

fn same_draw(a: &Option<Arc<DrawFont>>, b: &Option<Arc<DrawFont>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

fn runes(text: &str) -> Vec<String> {
    text.chars()
        .filter(|&c| c as u32 >= 0x20 || c == '\t')
        .map(|c| if c == '\t' { " ".into() } else { c.to_string() })
        .collect()
}

struct StandIn {
    draw: Arc<DrawFont>,
    name: String,
    covered: String,
}

pub struct TextBuilder<'a> {
    fonts: Option<&'a dyn FontSource>,
    codecs: HashMap<usize, FontCodec>,
    stand: HashMap<usize, StandIn>,
    made: Vec<(FontSubstitution, String)>,
}

impl<'a> TextBuilder<'a> {
    pub fn new(fonts: Option<&'a dyn FontSource>) -> TextBuilder<'a> {
        TextBuilder {
            fonts,
            codecs: HashMap::new(),
            stand: HashMap::new(),
            made: Vec::new(),
        }
    }

    /// The stand-ins whose font is still in the batch; one taken back with its edit is not reported.
    pub fn substitutions(&self, batch: &EditBatch) -> Vec<FontSubstitution> {
        self.made
            .iter()
            .filter(|(_, name)| batch.has_resource(name))
            .map(|(info, _)| info.clone())
            .collect()
    }

    fn codec(&mut self, font: &Arc<PdfFont>) -> &FontCodec {
        self.codecs
            .entry(Arc::as_ptr(font) as usize)
            .or_insert_with(|| FontCodec::new(font))
    }

    /// The pieces of `text` in the font of `anchor`; fails with the reason when the text cannot be shown.
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        &mut self,
        doc: &mut Document,
        page: &Page,
        batch: &mut EditBatch,
        unit: &PageUnit,
        anchor: &EditGlyph,
        text: &str,
    ) -> Result<Vec<EditPiece>, Conflict> {
        let chars = runes(text);
        let mut pieces: Vec<Option<EditPiece>> = vec![None; chars.len()];
        let mut missing = Vec::new();
        let bidi = self.fonts.is_some() && needs_bidi(text);
        for (i, r) in chars.iter().enumerate() {
            let code = self.codec(&anchor.font).get(r).cloned();
            if let Some(code) = code {
                let advance = (code.width / 1000.0 * anchor.font_size
                    + anchor.char_spacing
                    + if code.is_space {
                        anchor.word_spacing
                    } else {
                        0.0
                    })
                    * anchor.scale;
                pieces[i] = Some(EditPiece {
                    text: r.clone(),
                    bytes: code.bytes,
                    advance,
                    font: None,
                    draw: None,
                    shaped: false,
                    shift: None,
                });
            } else if r == " " {
                pieces[i] = Some(EditPiece {
                    text: r.clone(),
                    bytes: Vec::new(),
                    advance: 0.25 * anchor.font_size * anchor.scale,
                    font: None,
                    draw: None,
                    shaped: false,
                    shift: Some(-250.0),
                });
            } else {
                missing.push(i);
            }
        }
        if bidi {
            // The font in the file draws characters one by one in logical order, so text with right-to-left characters
            // goes whole into a stand-in that `items` shapes. When no stand-in can be had the pieces stay as they are,
            // unless a glyph is missing anyway.
            let mut all: Vec<Option<EditPiece>> = vec![None; chars.len()];
            let every: Vec<usize> = (0..chars.len()).collect();
            match self.substitute(doc, page, batch, unit, anchor, &chars, &mut all, &every) {
                Ok(()) => pieces = all,
                Err(e) if missing.is_empty() => {
                    let _ = e;
                }
                Err(e) => return Err(e),
            }
        } else if !missing.is_empty() {
            self.substitute(
                doc,
                page,
                batch,
                unit,
                anchor,
                &chars,
                &mut pieces,
                &missing,
            )?;
        }
        Ok(pieces.into_iter().flatten().collect())
    }

    #[allow(clippy::too_many_arguments)]
    fn substitute(
        &mut self,
        doc: &mut Document,
        page: &Page,
        batch: &mut EditBatch,
        unit: &PageUnit,
        anchor: &EditGlyph,
        chars: &[String],
        pieces: &mut [Option<EditPiece>],
        missing: &[usize],
    ) -> Result<(), Conflict> {
        let fonts = self
            .fonts
            .ok_or_else(|| Conflict::new("No font has these letters."))?;
        if unit.states.at(anchor.op).font.is_none() {
            return Err(Conflict::new("The font is set outside this form."));
        }
        // The whole text goes to the embedder: joined forms depend on the neighbours, so distinct characters would miss them.
        let needed: String = missing.iter().map(|&i| chars[i].as_str()).collect();
        let key = Arc::as_ptr(&anchor.font) as usize;
        // An edit taken back removes its resources; a stand-in named by one is no longer there.
        let known = self
            .stand
            .get(&key)
            .is_some_and(|s| batch.has_resource(&s.name));
        let covered_before = if known {
            self.stand[&key].covered.clone()
        } else {
            String::new()
        };
        if !known || !covered_before.contains(&needed) {
            let covered = covered_before + &needed;
            let (families, style) = font_match(&anchor.font);
            let embedder = Embedder::new(Some(fonts));
            let mut chosen = None;
            let mut family = families[0].clone();
            for candidate in &families {
                family = candidate.clone();
                if let Some(prepared) = embedder.prepare(
                    candidate,
                    style,
                    std::slice::from_ref(&covered),
                    anchor.font.is_embedded,
                ) {
                    chosen = Some(prepared);
                    break;
                }
            }
            let prepared = chosen.ok_or_else(|| Conflict::new("No font has these letters."))?;
            if !prepared.missing().is_empty() {
                let absent: String = prepared
                    .missing()
                    .iter()
                    .filter_map(|m| u32::try_from(*m).ok().and_then(char::from_u32))
                    .collect();
                return Err(Conflict(format!("No font has {absent}.")));
            }
            let embedded = prepared.is_embedded();
            let draw = prepared
                .add_to(doc)
                .ok_or_else(|| Conflict::new("The file has no object numbers left."))?;
            let name = batch.add_resource(doc, page, "Font", Object::Ref(draw.reference()));
            let mut distinct = String::new();
            for c in needed.chars() {
                if !distinct.contains(c) {
                    distinct.push(c);
                }
            }
            self.made.push((
                FontSubstitution {
                    original: anchor.font.name.clone(),
                    replacement: family,
                    characters: distinct,
                    embedded,
                },
                name.clone(),
            ));
            self.stand.insert(
                key,
                StandIn {
                    draw: Arc::new(draw),
                    name,
                    covered,
                },
            );
        }
        let stand = &self.stand[&key];
        for &i in missing {
            let r = &chars[i];
            let width = stand.draw.width(r, 1000.0);
            let word = r == " " && !stand.draw.is_embedded();
            pieces[i] = Some(EditPiece {
                text: r.clone(),
                bytes: stand.draw.encode(r),
                font: Some(stand.name.clone()),
                draw: Some(stand.draw.clone()),
                shaped: false,
                shift: None,
                advance: (width / 1000.0 * anchor.font_size
                    + anchor.char_spacing
                    + if word { anchor.word_spacing } else { 0.0 })
                    * anchor.scale,
            });
        }
        Ok(())
    }
}

/// Joins consecutive pieces of one stand-in font with right-to-left characters into one piece, so that it is shaped and
/// written in display order and measured by what the shaper makes of it. `right_to_left` is the direction of the
/// paragraph the line belongs to; a line that would start the other way gets a direction mark. Pieces with no such text
/// stay as they are.
pub fn shape(
    pieces: Vec<EditPiece>,
    anchor: &EditGlyph,
    size: Option<f64>,
    right_to_left: Option<bool>,
) -> Vec<EditPiece> {
    let em = size.unwrap_or(anchor.font_size);
    let mut result = Vec::new();
    let mut i = 0;
    while i < pieces.len() {
        let mut end = i + 1;
        if let Some(draw) = pieces[i].draw.clone()
            && pieces[i].shift.is_none()
            && !pieces[i].shaped
        {
            while end < pieces.len()
                && same_draw(&pieces[end].draw, &pieces[i].draw)
                && pieces[end].font == pieces[i].font
                && pieces[end].shift.is_none()
                && !pieces[end].shaped
            {
                end += 1;
            }
            let mut text: String = pieces[i..end].iter().map(|p| p.text.as_str()).collect();
            if needs_bidi(&text) && draw.is_embedded() {
                if let Some(rtl) = right_to_left
                    && draw.is_right_to_left(&text) != rtl
                {
                    text.insert(0, if rtl { '\u{200F}' } else { '\u{200E}' });
                }
                if let Some(line) = draw.shaped(&text, lazy_pdf_embed::BaseLevel::Auto) {
                    result.push(EditPiece {
                        text,
                        bytes: Vec::new(),
                        font: pieces[i].font.clone(),
                        draw: Some(draw),
                        shaped: true,
                        shift: None,
                        advance: (line.width / 1000.0 * em
                            + anchor.char_spacing * line.glyphs.len() as f64)
                            * anchor.scale,
                    });
                    i = end;
                    continue;
                }
            }
        }
        result.push(pieces[i].clone());
        i += 1;
    }
    result
}

/// The pieces as show items. A stand-in font is selected before its characters and the font in force at `at` selected
/// again after them; `shift` is a move along the line in thousandths of the size.
pub fn items(
    unit: &PageUnit,
    at: &EditGlyph,
    pieces: &[EditPiece],
    shift: f64,
) -> Result<Vec<ShowItem>, Conflict> {
    let mut items: Vec<ShowItem> = Vec::new();
    if shift != 0.0 {
        items.push(ShowItem::Shift(-shift));
    }
    let mut run: Vec<u8> = Vec::new();
    let mut font: Option<String> = None;
    fn flush(items: &mut Vec<ShowItem>, run: &mut Vec<u8>) {
        if !run.is_empty() {
            items.push(ShowItem::Text(std::mem::take(run)));
        }
    }
    let select = |next: Option<&String>,
                  items: &mut Vec<ShowItem>,
                  run: &mut Vec<u8>,
                  font: &mut Option<String>|
     -> Result<(), Conflict> {
        if next == font.as_ref() {
            return Ok(());
        }
        flush(items, run);
        match next {
            Some(name) => {
                let mut w = ContentWriter::new();
                w.font(name, at.font_size);
                items.push(ShowItem::Ops(w.into_bytes()));
            }
            None => {
                let current = unit
                    .states
                    .at(at.op)
                    .font
                    .clone()
                    .ok_or_else(|| Conflict::new("The font is set outside this form."))?;
                let mut w = ContentWriter::new();
                w.add(&current);
                items.push(ShowItem::Ops(w.into_bytes()));
            }
        }
        *font = next.cloned();
        Ok(())
    };
    for piece in pieces {
        if let Some(move_by) = piece.shift {
            select(None, &mut items, &mut run, &mut font)?;
            flush(&mut items, &mut run);
            items.push(ShowItem::Shift(move_by));
            continue;
        }
        select(piece.font.as_ref(), &mut items, &mut run, &mut font)?;
        if piece.shaped {
            flush(&mut items, &mut run);
            let mut w = ContentWriter::new();
            if let Some(draw) = &piece.draw {
                show(&mut w, draw, &piece.text, at.font_size);
            }
            items.push(ShowItem::Ops(w.into_bytes()));
            continue;
        }
        run.extend_from_slice(&piece.bytes);
    }
    select(None, &mut items, &mut run, &mut font)?;
    flush(&mut items, &mut run);
    Ok(items)
}
