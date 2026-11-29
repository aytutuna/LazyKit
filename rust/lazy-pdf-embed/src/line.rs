//! A line of text turned into glyphs in display order: bidi levels (UAX 9), directional runs, one glyph a code point
//! from the font's cmap, and the runs put in order. There is no joining or substitution yet, so Arabic letters stay
//! in their isolated forms; Hebrew and Latin are right.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use lazy_pdf_fonts::TrueTypeFont;
use lazy_pdf_text::{BidiParagraph, BidiType, bidi_mirror, bidi_type_of};

use crate::scripts::{is_invisible, needs_bidi};

const CACHE_LIMIT: usize = 2048;

/// One glyph of a shaped run. `advance` and the offsets are in 1/1000 em (y up); `cluster` is the UTF-16 index in
/// the run text of the first character the glyph stands for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShapedGlyph {
    pub glyph: i64,
    pub advance: f64,
    pub x_offset: f64,
    pub y_offset: f64,
    pub cluster: usize,
}

/// A glyph of a line with the stretch `start..end` (UTF-16 units) of the line's text it stands for. `mirrored`: the
/// glyph is the mirror image of the one the character has, as for a bracket in right-to-left text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineGlyph {
    pub shaped: ShapedGlyph,
    pub start: usize,
    pub end: usize,
    pub mirrored: bool,
}

/// One line of text ready to draw: `glyphs` in display order, left to right. `text` is the logical text without
/// control characters; `width` is in 1/1000 em.
#[derive(Debug, Clone, PartialEq)]
pub struct ShapedLine {
    pub text: String,
    pub glyphs: Vec<LineGlyph>,
    pub width: f64,
    /// The glyphs do not map one to one to the characters (ligatures, mirrored brackets), so copying them would not
    /// give `text`; the writer wraps the line in marked content with /ActualText.
    pub needs_actual_text: bool,
    pub right_to_left: bool,
}

impl ShapedLine {
    /// The text a reader gets back: `text` without direction marks and joiners.
    pub fn actual_text(&self) -> String {
        self.text
            .chars()
            .filter(|&c| !is_invisible(c as i32))
            .collect()
    }
}

/// The base direction of a line: the first strong character's, or forced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BaseLevel {
    Auto,
    Ltr,
    Rtl,
}

impl BaseLevel {
    fn paragraph_level(self) -> Option<i32> {
        match self {
            BaseLevel::Auto => None,
            BaseLevel::Ltr => Some(0),
            BaseLevel::Rtl => Some(1),
        }
    }
}

// What a cache entry is for: a line with a base direction, or one run in a direction the layout resolved.
#[derive(Hash, PartialEq, Eq)]
enum Key {
    Line(String, BaseLevel),
    Run(String, bool),
}

/// Shapes lines in one font. Lines are broken on logical text before this, so a line is one paragraph or the part of
/// one.
pub struct LineShaper {
    measure: TrueTypeFont,
    cache: Mutex<HashMap<Key, Arc<ShapedLine>>>,
}

impl LineShaper {
    pub fn new(measure: TrueTypeFont) -> LineShaper {
        LineShaper {
            measure,
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn font(&self) -> &TrueTypeFont {
        &self.measure
    }

    pub fn shape(&self, text: &str, base: BaseLevel) -> Arc<ShapedLine> {
        self.cached(Key::Line(text.to_string(), base), || self.build(text, base))
    }

    /// One run of a single direction, as a layout that has resolved the levels itself cuts it. Brackets are mirrored
    /// when it runs right to left.
    pub fn shape_run(&self, text: &str, right_to_left: bool) -> Arc<ShapedLine> {
        self.cached(Key::Run(text.to_string(), right_to_left), || {
            let clean = clean(text);
            let units: Vec<u16> = clean.encode_utf16().collect();
            let mut glyphs = Vec::new();
            let mirrored = !units.is_empty()
                && self.add_run(&mut glyphs, &units, 0, units.len(), right_to_left);
            finish(clean, &units, glyphs, mirrored, right_to_left)
        })
    }

    fn cached(&self, key: Key, make: impl FnOnce() -> ShapedLine) -> Arc<ShapedLine> {
        if let Some(known) = self.cache.lock().unwrap().get(&key) {
            return known.clone();
        }
        let line = Arc::new(make());
        let mut cache = self.cache.lock().unwrap();
        if cache.len() >= CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(key, line.clone());
        line
    }

    fn build(&self, text: &str, base: BaseLevel) -> ShapedLine {
        let clean = clean(text);
        let units: Vec<u16> = clean.encode_utf16().collect();
        let mut glyphs = Vec::new();
        let mut mirrored = false;
        let mut rtl = base == BaseLevel::Rtl;
        if !units.is_empty() && (base == BaseLevel::Rtl || needs_bidi(&clean)) {
            let paragraph = BidiParagraph::new(&clean, base.paragraph_level());
            rtl = paragraph.level == 1;
            let mut runs = runs(&paragraph.line_levels(0, units.len()));
            reorder(&mut runs);
            for (start, end, level) in runs {
                mirrored |= self.add_run(&mut glyphs, &units, start, end, level & 1 == 1);
            }
        } else if !units.is_empty() {
            self.add_run(&mut glyphs, &units, 0, units.len(), false);
        }
        finish(clean, &units, glyphs, mirrored, rtl)
    }

    // True when a character of the run was swapped for its mirror.
    fn add_run(
        &self,
        glyphs: &mut Vec<LineGlyph>,
        line: &[u16],
        start: usize,
        end: usize,
        rtl: bool,
    ) -> bool {
        let original = &line[start..end];
        let mut run = original.to_vec();
        let mut mirrored = false;
        if rtl {
            run = mirror(original, &mut mirrored);
        }
        let text = String::from_utf16_lossy(&run);
        let shaped = cmap_shape(&self.measure, &text, rtl);

        // A glyph stands for the text from its cluster to the next cluster start, whichever way the run is drawn.
        let mut starts: Vec<usize> = shaped.iter().map(|g| g.cluster.min(run.len())).collect();
        starts.sort_unstable();
        starts.dedup();
        let next_of: BTreeMap<usize, usize> = starts
            .iter()
            .enumerate()
            .map(|(i, &s)| (s, starts.get(i + 1).copied().unwrap_or(run.len())))
            .collect();
        for g in shaped {
            let from = g.cluster.min(run.len());
            glyphs.push(LineGlyph {
                shaped: g,
                start: start + from,
                end: start + next_of[&from],
                mirrored: mirrored && from < run.len() && run[from] != original[from],
            });
        }
        mirrored
    }
}

/// One glyph per code point from the cmap, no substitution and no positioning. A mark stays after its base when the
/// run is turned around, so the mark's own overhang lands on the base.
pub fn cmap_shape(font: &TrueTypeFont, text: &str, right_to_left: bool) -> Vec<ShapedGlyph> {
    let mut groups: Vec<Vec<ShapedGlyph>> = Vec::new();
    let mut index = 0;
    for c in text.chars() {
        let start = index;
        index += c.len_utf16();
        if is_invisible(c as i32) {
            continue;
        }
        let mut gid = font.glyph_for_code_point(i64::from(c as u32));
        if gid < 0 || gid >= font.glyph_count {
            gid = 0;
        }
        let glyph = ShapedGlyph {
            glyph: gid,
            advance: font.advance(gid) as f64 * 1000.0 / font.units_per_em as f64,
            x_offset: 0.0,
            y_offset: 0.0,
            cluster: start,
        };
        match groups.last_mut() {
            Some(last) if bidi_type_of(c as i32) == BidiType::Nsm => last.push(glyph),
            _ => groups.push(vec![glyph]),
        }
    }
    if right_to_left {
        groups.reverse();
    }
    groups.into_iter().flatten().collect()
}

fn clean(text: &str) -> String {
    text.chars()
        .filter(|&c| c as u32 >= 0x20 && !matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}'))
        .collect()
}

fn finish(
    clean: String,
    units: &[u16],
    glyphs: Vec<LineGlyph>,
    mirrored: bool,
    rtl: bool,
) -> ShapedLine {
    let expected = clean.chars().filter(|&c| !is_invisible(c as i32)).count();
    let needs_actual_text =
        mirrored || glyphs.len() != expected || glyphs.iter().any(|g| !is_one_rune(units, g));
    let width = glyphs.iter().map(|g| g.shaped.advance).sum();
    ShapedLine {
        text: clean,
        glyphs,
        width,
        needs_actual_text,
        right_to_left: rtl,
    }
}

fn is_one_rune(units: &[u16], g: &LineGlyph) -> bool {
    let Some(&first) = units.get(g.start) else {
        return false;
    };
    let length = match first {
        0xD800..=0xDBFF => match units.get(g.start + 1) {
            Some(0xDC00..=0xDFFF) => 2,
            _ => return false,
        },
        0xDC00..=0xDFFF => return false,
        _ => 1,
    };
    g.end - g.start == length
}

fn mirror(run: &[u16], changed: &mut bool) -> Vec<u16> {
    let mut out = Vec::with_capacity(run.len());
    for c in char::decode_utf16(run.iter().copied()) {
        let c = c.unwrap_or('\u{FFFD}');
        let m = bidi_mirror(c as i32);
        *changed |= m != c as i32;
        let m = char::from_u32(m as u32).unwrap_or(c);
        let mut buffer = [0u16; 2];
        out.extend_from_slice(m.encode_utf16(&mut buffer));
    }
    out
}

// Runs of equal level; a character the algorithm removed (level -1) ends a run and is not drawn.
fn runs(levels: &[i32]) -> Vec<(usize, usize, i32)> {
    let mut runs = Vec::new();
    let mut start = 0;
    for i in 1..=levels.len() {
        if i < levels.len() && levels[i] == levels[start] {
            continue;
        }
        if levels[start] >= 0 {
            runs.push((start, i, levels[start]));
        }
        start = i;
    }
    runs
}

// L2 on whole runs: from the highest level down to the lowest odd one, turn every stretch at that level or above.
fn reorder(runs: &mut [(usize, usize, i32)]) {
    let Some(highest) = runs.iter().map(|r| r.2).max() else {
        return;
    };
    let lowest_odd = runs
        .iter()
        .filter(|r| r.2 & 1 == 1)
        .map(|r| r.2)
        .min()
        .unwrap_or(i32::MAX);
    let mut level = highest;
    while level >= lowest_odd {
        let mut i = 0;
        while i < runs.len() {
            if runs[i].2 < level {
                i += 1;
                continue;
            }
            let mut j = i;
            while j + 1 < runs.len() && runs[j + 1].2 >= level {
                j += 1;
            }
            runs[i..=j].reverse();
            i = j + 1;
        }
        level -= 1;
    }
}
