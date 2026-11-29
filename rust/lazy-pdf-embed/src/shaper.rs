//! Turning one run of text into positioned glyphs: the trait the line shaper calls, and the rustybuzz implementation
//! that joins Arabic and its relatives, builds Indic syllables and places marks.

use rustybuzz::ttf_parser::Tag;
use rustybuzz::{
    BufferClusterLevel, BufferFlags, Direction, Face, Script as BuzzScript, UnicodeBuffer,
};
use unicode_script::{Script, UnicodeScript};

use crate::line::ShapedGlyph;
use crate::scripts::{is_invisible, needs_joining};

/// Shapes the text of one run, which has a single direction.
pub trait Shaper: Send + Sync {
    /// The glyphs of `text`, left to right as they are drawn, so a right-to-left run comes back reversed. The text is
    /// logical (not mirrored); the shaper mirrors paired characters of a right-to-left run itself. Advances and
    /// offsets are in 1/1000 em, y up; a cluster is a UTF-16 index into `text`. None when the font cannot be shaped,
    /// which leaves the line to the cmap.
    fn shape(&self, text: &str, right_to_left: bool) -> Option<Vec<ShapedGlyph>>;

    /// Whether the font has what the scripts of `text` need to be set right: the substitution tables that join or
    /// build its letters. A font that lacks them would draw the letters unjoined, which is broken text.
    fn supports(&self, text: &str) -> bool;
}

/// rustybuzz over the bytes of one font file.
pub struct BuzzShaper {
    data: Vec<u8>,
    index: u32,
}

// A damaged font can trip an assertion in the parser; the file is then one that cannot be shaped, not a reason to stop.
fn guarded<T>(work: impl FnOnce() -> Option<T>) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).ok()?
}

impl BuzzShaper {
    /// None when the file is not a font rustybuzz reads.
    pub fn new(data: &[u8], collection_index: i64) -> Option<BuzzShaper> {
        let index = u32::try_from(collection_index).ok()?;
        guarded(|| Face::from_slice(data, index).map(|_| ()))?;
        Some(BuzzShaper {
            data: data.to_vec(),
            index,
        })
    }

    fn face(&self) -> Option<Face<'_>> {
        Face::from_slice(&self.data, self.index)
    }

    fn shape_run(&self, text: &str, right_to_left: bool) -> Option<Vec<ShapedGlyph>> {
        let face = self.face()?;
        let scale = 1000.0 / f64::from(face.units_per_em());
        let direction = if right_to_left {
            Direction::RightToLeft
        } else {
            Direction::LeftToRight
        };
        let mut pieces = Vec::new();
        let mut unit = 0;
        for (start, end, script) in segments(text) {
            let mut buffer = UnicodeBuffer::new();
            for c in text[start..end].chars() {
                if keep(c) {
                    buffer.add(c, u32::try_from(unit).unwrap_or(u32::MAX));
                }
                unit += c.len_utf16();
            }
            if buffer.is_empty() {
                continue;
            }
            buffer.set_direction(direction);
            if let Some(script) = buzz_script(script) {
                buffer.set_script(script);
            }
            buffer.set_cluster_level(BufferClusterLevel::MonotoneCharacters);
            buffer.set_flags(
                BufferFlags::BEGINNING_OF_TEXT
                    | BufferFlags::END_OF_TEXT
                    | BufferFlags::REMOVE_DEFAULT_IGNORABLES
                    | BufferFlags::DO_NOT_INSERT_DOTTED_CIRCLE,
            );
            let out = rustybuzz::shape(&face, &[], buffer);
            let glyphs: Vec<ShapedGlyph> = out
                .glyph_infos()
                .iter()
                .zip(out.glyph_positions())
                .map(|(info, pos)| ShapedGlyph {
                    glyph: i64::from(info.glyph_id),
                    advance: f64::from(pos.x_advance) * scale,
                    x_offset: f64::from(pos.x_offset) * scale,
                    y_offset: f64::from(pos.y_offset) * scale,
                    cluster: info.cluster as usize,
                })
                .collect();
            pieces.push(glyphs);
        }
        // The pieces follow each other in the text; drawn right to left the last one is leftmost.
        if right_to_left {
            pieces.reverse();
        }
        Some(pieces.into_iter().flatten().collect())
    }
}

impl Shaper for BuzzShaper {
    fn shape(&self, text: &str, right_to_left: bool) -> Option<Vec<ShapedGlyph>> {
        guarded(|| self.shape_run(text, right_to_left))
    }

    fn supports(&self, text: &str) -> bool {
        guarded(|| {
            let face = self.face()?;
            Some(
                tabled_scripts(text)
                    .into_iter()
                    .all(|script| has_tables(&face, script)),
            )
        })
        .unwrap_or(false)
    }
}

// Joiners and non-joiners decide how letters connect, so they go to the shaper; the other marks that only set a
// direction carry nothing to shape.
fn keep(c: char) -> bool {
    !is_invisible(c as i32) || matches!(c, '\u{200C}' | '\u{200D}')
}

/// The stretches of the text of one script each: a mark or a neutral character goes with the letter before it, and
/// the neutral characters at the start with the first letter after them.
pub(crate) fn segments(text: &str) -> Vec<(usize, usize, Script)> {
    let mut scripts: Vec<(usize, Option<Script>)> = text
        .char_indices()
        .map(|(at, c)| {
            let script = c.script();
            (
                at,
                (!matches!(script, Script::Common | Script::Inherited | Script::Unknown))
                    .then_some(script),
            )
        })
        .collect();
    let first = scripts.iter().find_map(|s| s.1);
    let mut current = first;
    for entry in &mut scripts {
        match entry.1 {
            Some(script) => current = Some(script),
            None => entry.1 = current,
        }
    }
    let mut segments: Vec<(usize, usize, Script)> = Vec::new();
    for (at, script) in scripts {
        let script = script.unwrap_or(Script::Common);
        match segments.last_mut() {
            Some(last) if last.2 == script => {}
            _ => segments.push((at, at, script)),
        }
    }
    for i in 0..segments.len() {
        segments[i].1 = segments.get(i + 1).map_or(text.len(), |next| next.0);
    }
    segments
}

fn buzz_script(script: Script) -> Option<BuzzScript> {
    if script == Script::Common {
        return None;
    }
    let name = script.short_name().as_bytes();
    let tag: [u8; 4] = name.try_into().ok()?;
    BuzzScript::from_iso15924_tag(Tag::from_bytes(&tag))
}

// The OpenType script tags a font lists for the script, newest first, when the script needs substitution tables to be
// drawn right. Latin, Hebrew, Greek, Thai and the like are fine with the cmap alone and have none.
fn needed_tags(script: Script) -> Option<&'static [&'static [u8; 4]]> {
    Some(match script {
        Script::Arabic => &[b"arab"],
        Script::Syriac => &[b"syrc"],
        Script::Nko => &[b"nko "],
        Script::Mongolian => &[b"mong"],
        Script::Mandaic => &[b"mand"],
        Script::Adlam => &[b"adlm"],
        Script::Hanifi_Rohingya => &[b"rohg"],
        Script::Devanagari => &[b"dev2", b"deva"],
        Script::Bengali => &[b"bng2", b"beng"],
        Script::Gurmukhi => &[b"gur2", b"guru"],
        Script::Gujarati => &[b"gjr2", b"gujr"],
        Script::Oriya => &[b"ory2", b"orya"],
        Script::Tamil => &[b"tml2", b"taml"],
        Script::Telugu => &[b"tel2", b"telu"],
        Script::Kannada => &[b"knd2", b"knda"],
        Script::Malayalam => &[b"mlm2", b"mlym"],
        Script::Sinhala => &[b"sinh"],
        Script::Khmer => &[b"khmr"],
        Script::Myanmar => &[b"mym2", b"mymr"],
        Script::Tibetan => &[b"tibt"],
        _ => return None,
    })
}

// Whether the font can set the script: its substitution tables list the script (or DFLT, which is what rustybuzz falls
// back to) with the features that do the work, or it is an Apple font with a morx table. A joining script needs its
// final form and an initial or medial one; the others need any of the features that build a syllable.
fn has_tables(face: &Face, script: Script) -> bool {
    let Some(tags) = needed_tags(script) else {
        return true;
    };
    if face.tables().morx.is_some() {
        return true;
    }
    let Some(gsub) = face.tables().gsub else {
        return false;
    };
    let found = tags
        .iter()
        .find_map(|tag| gsub.scripts.index(Tag::from_bytes(tag)))
        .or_else(|| gsub.scripts.index(Tag::from_bytes(b"DFLT")));
    let Some(system) = found
        .and_then(|i| gsub.scripts.get(i))
        .and_then(|s| s.default_language)
    else {
        return false;
    };
    let listed: Vec<Tag> = system
        .required_feature
        .into_iter()
        .chain(system.feature_indices)
        .filter_map(|i| gsub.features.get(i))
        .map(|f| f.tag)
        .collect();
    let has = |names: &[&[u8; 4]]| names.iter().any(|n| listed.contains(&Tag::from_bytes(n)));
    if is_joining_script(script) {
        has(&[b"fina", b"fin2", b"fin3"]) && has(&[b"init", b"medi", b"med2"])
    } else {
        has(&[
            b"akhn", b"half", b"pref", b"blwf", b"pstf", b"vatu", b"cjct", b"abvs", b"blws",
            b"pres", b"psts", b"abvf", b"blwm", b"abvm", b"locl", b"ccmp",
        ])
    }
}

/// Whether a script of the text needs substitution tables, so that a font without a shaper cannot draw it right.
pub(crate) fn needs_tables(text: &str) -> bool {
    !tabled_scripts(text).is_empty()
}

// The scripts of the text whose letters the font must join or build. The digits and other characters of a joining
// script that do not join are no reason to ask.
fn tabled_scripts(text: &str) -> Vec<Script> {
    let mut found = Vec::new();
    for c in text.chars() {
        let script = c.script();
        if needed_tags(script).is_some()
            && (!is_joining_script(script) || needs_joining(c as i32))
            && !found.contains(&script)
        {
            found.push(script);
        }
    }
    found
}

fn is_joining_script(script: Script) -> bool {
    matches!(
        script,
        Script::Arabic
            | Script::Syriac
            | Script::Nko
            | Script::Mongolian
            | Script::Mandaic
            | Script::Adlam
            | Script::Hanifi_Rohingya
    )
}
