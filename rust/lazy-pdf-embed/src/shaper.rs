//! Turning one run of text into positioned glyphs: the trait the line shaper calls, and the HarfRust implementation
//! that joins Arabic and its relatives, builds Indic syllables and places marks.

use harfrust::{
    Buffer, BufferFlags, ClusterLevel, Direction, Font, Script as HarfScript, ShapeOptions,
    ShaperFont, Tag,
};
use ttf_parser::{Face, Tag as TtfTag};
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

/// HarfRust over the bytes of one font file.
pub struct HarfShaper {
    data: Vec<u8>,
    index: u32,
    font: Font,
}

// A damaged font can still trip an assertion in a parser; the file is then one that cannot be shaped, not a reason to
// stop. (Where panics abort, as on wasm32, only fonts the app knows may be shaped.)
fn guarded<T>(work: impl FnOnce() -> Option<T>) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).ok()?
}

// Where a panic aborts (wasm32) it cannot be caught, and a damaged font can make the parsers panic, so there only fonts
// the app ships and knows are shaped: the SHA-256 of each file is on this list. The Noto fonts of the tests are the
// starting entries; an app adds the fonts it bundles.
const KNOWN_FONTS: &[&str] = &[
    "bdff3e5659d67e67def05b33f749683b9376ae819d65d3dd62ac4640b3aaef48",
    "b55c62ee531e3214da6c0701daecea89a52ba42db7d8206b92e6b51f397a3193",
    "4e3c66638958c3e2ab5d37f47a8deb89fffeb7be9985c665a519bbc7ba762313",
    "cdefaf8efd47045f6820928eba84db5bed7557539328952b5f828315485e02ee",
    "10f9066fe5cedcaa41c17d471bcadc7fb22880ce81ff2c06578671768ff44fbb",
    "c756efb2c40f754107d76fa4e401fc3b8b7edec5cc65db549d3d0236ac6d08a1",
    "4440929bf1a47bb50179e8d8495641d208c63d607355e451f29ea2d3e5343290",
    "3c0a186feb3c63c7f6d63e1511dcdc144e745ae09b98e217c83f3e317974f6f9",
    "61cf814eec46b294d6ea4401ac295d0cecd5207bd2331dcc5a15e7301d30ee44",
];

fn is_known(data: &[u8]) -> bool {
    use sha2::{Digest, Sha256};
    let digest: String = Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    KNOWN_FONTS.contains(&digest.as_str())
}
impl HarfShaper {
    /// None when the file is not a font HarfRust reads.
    pub fn new(data: &[u8], collection_index: i64) -> Option<HarfShaper> {
        let index = u32::try_from(collection_index).ok()?;
        if cfg!(target_arch = "wasm32") && !is_known(data) {
            return None;
        }
        let font = guarded(|| Font::new(data.to_vec(), index))?;
        Some(HarfShaper {
            data: data.to_vec(),
            index,
            font,
        })
    }

    fn face(&self) -> Option<Face<'_>> {
        Face::parse(&self.data, self.index).ok()
    }

    fn shape_run(&self, text: &str, right_to_left: bool) -> Option<Vec<ShapedGlyph>> {
        let shaper_font = ShaperFont::new(&self.font);
        let scale = 1000.0 / f64::from(self.font.units_per_em());
        let direction = if right_to_left {
            Direction::RightToLeft
        } else {
            Direction::LeftToRight
        };
        let mut pieces = Vec::new();
        let mut unit = 0;
        for (start, end, script) in segments(text) {
            let mut buffer = Buffer::new();
            for c in text[start..end].chars() {
                if keep(c) {
                    buffer.push(c as u32, u32::try_from(unit).unwrap_or(u32::MAX));
                }
                unit += c.len_utf16();
            }
            if buffer.is_empty() {
                continue;
            }
            buffer.set_direction(direction);
            buffer.set_script(harf_script(script));
            buffer.set_cluster_level(ClusterLevel::MonotoneCharacters);
            buffer.set_flags(
                BufferFlags::BEGINNING_OF_TEXT
                    | BufferFlags::END_OF_TEXT
                    | BufferFlags::REMOVE_DEFAULT_IGNORABLES
                    | BufferFlags::DO_NOT_INSERT_DOTTED_CIRCLE,
            );
            // A buffer that could not grow or a misuse of the API is a run the font cannot shape.
            harfrust::shape(&shaper_font, &mut buffer, ShapeOptions::new()).ok()?;
            if !buffer.allocation_successful() {
                return None;
            }
            let glyphs: Vec<ShapedGlyph> = buffer
                .glyph_infos()
                .iter()
                .zip(buffer.glyph_positions())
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

impl Shaper for HarfShaper {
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

fn harf_script(script: Script) -> Option<HarfScript> {
    if script == Script::Common {
        return None;
    }
    let name = script.short_name().as_bytes();
    let tag: [u8; 4] = name.try_into().ok()?;
    HarfScript::from_iso15924_tag(Tag::new(&tag))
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

// Whether the font can set the script: its substitution tables list the script (or DFLT, which is what HarfRust falls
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
        .find_map(|tag| gsub.scripts.index(TtfTag::from_bytes(tag)))
        .or_else(|| gsub.scripts.index(TtfTag::from_bytes(b"DFLT")));
    let Some(system) = found
        .and_then(|i| gsub.scripts.get(i))
        .and_then(|s| s.default_language)
    else {
        return false;
    };
    let listed: Vec<TtfTag> = system
        .required_feature
        .into_iter()
        .chain(system.feature_indices)
        .filter_map(|i| gsub.features.get(i))
        .map(|f| f.tag)
        .collect();
    let has = |names: &[&[u8; 4]]| {
        names
            .iter()
            .any(|n| listed.contains(&TtfTag::from_bytes(n)))
    };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_known_fonts_are_the_noto_files_of_the_test_data() {
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/pdf/fonts/noto");
        let mut found = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "ttf") {
                assert!(is_known(&std::fs::read(&path).unwrap()), "{path:?}");
                found += 1;
            }
        }
        assert_eq!(found, KNOWN_FONTS.len());
        assert!(!is_known(b"not a listed font"));
    }
}
