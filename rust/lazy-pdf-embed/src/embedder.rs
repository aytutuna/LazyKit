//! Adds fonts to a document for drawing new text. A Standard 14 font is used when the text fits WinAnsi and no font
//! file is wanted; anything else (Turkish ğ, ş, ı among it) is embedded from the file the font source gives, as a
//! subset Type0 font with Identity-H, /W and /ToUnicode.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::OnceLock;

use lazy_pdf_fonts::{
    EmbeddedFont, Standard14, TrueTypeFont, build_glyphs_parsed, unicode_of_glyph_name, win_ansi,
    write_to_unicode,
};
use lazy_pdf_syntax::{Dict, Document, Object, PdfString, Ref, Stream};

use crate::draw::DrawFont;
use crate::line::{BaseLevel, LineGlyph, LineShaper, ShapedLine};
use crate::scripts::{
    has_arabic, has_hebrew, is_complex, is_invisible, needs_joining, needs_shaping,
};
use crate::shaper::HarfShaper;
use crate::source::{FontFile, FontSource, FontStyles};
use crate::text::replace_line_endings;

const FALLBACK_FAMILIES: [&str; 9] = [
    "Arial",
    "Segoe UI",
    "Microsoft YaHei",
    "Yu Gothic",
    "Malgun Gothic",
    "Arial Unicode MS",
    "PingFang SC",
    "Hiragino Sans",
    "Apple SD Gothic Neo",
];
const HEBREW_FAMILIES: [&str; 6] = [
    "Segoe UI",
    "Arial",
    "Tahoma",
    "Times New Roman",
    "Arial Hebrew",
    "Arial Unicode MS",
];
const COMPLEX_FAMILIES: [&str; 12] = [
    "Nirmala UI",
    "Leelawadee UI",
    "Ebrima",
    "Segoe UI Historic",
    "Mongolian Baiti",
    "Estrangelo Edessa",
    "Tahoma",
    "Kohinoor Devanagari",
    "Kohinoor Bangla",
    "Tamil Sangam MN",
    "Thonburi",
    "Arial Unicode MS",
];
const ARABIC_FAMILIES: [&str; 6] = [
    "Segoe UI",
    "Tahoma",
    "Arial",
    "Times New Roman",
    "Geeza Pro",
    "Arial Unicode MS",
];

/// Adds fonts to documents. Each call adds a font of its own holding just the characters of its texts, so give it all
/// the text it is to draw.
pub struct Embedder<'a> {
    source: Option<&'a dyn FontSource>,
    check_scripts: bool,
}

/// A font chosen and built but not yet in a document, so that a caller can find out whether text can be drawn before
/// it changes anything.
pub struct Prepared {
    kind: PreparedKind,
}

enum PreparedKind {
    Standard(&'static Standard14),
    Embedded(Box<EmbeddedFont>, Box<LineShaper>),
}

impl Prepared {
    pub fn is_embedded(&self) -> bool {
        matches!(self.kind, PreparedKind::Embedded(..))
    }

    /// Code points of the text the font has no glyph for; they draw as .notdef.
    pub fn missing(&self) -> &[i64] {
        match &self.kind {
            PreparedKind::Embedded(font, _) => &font.missing,
            PreparedKind::Standard(_) => &[],
        }
    }

    /// The font for measuring and encoding text; its objects are written into a document by `DrawFont::write_to`.
    pub fn into_draw_font(self) -> DrawFont {
        match self.kind {
            PreparedKind::Standard(standard) => DrawFont::standard(standard),
            PreparedKind::Embedded(font, lines) => DrawFont::embedded(*font, *lines),
        }
    }

    /// Writes the font's objects into the document. None when the document has no object numbers left.
    pub fn add_to(self, doc: &mut Document) -> Option<DrawFont> {
        let font = self.into_draw_font();
        font.write_to(doc)?;
        Some(font)
    }
}

impl<'a> Embedder<'a> {
    /// Draws text a font lacks the shaping tables for with what the font has (its missing-glyph box for letters it has
    /// none of) instead of refusing the font. For callers that lay out with the same fonts and report what is missing.
    pub fn without_script_check(mut self) -> Embedder<'a> {
        self.check_scripts = false;
        self
    }

    pub fn new(source: Option<&'a dyn FontSource>) -> Embedder<'a> {
        Embedder {
            source,
            check_scripts: true,
        }
    }

    /// A font that can draw `texts`, or none when none can: no file from the source, a file that cannot be embedded,
    /// or a font file wanted and no source given. `embed` always embeds a font file, even for text a Standard 14
    /// font could draw.
    pub fn prepare(
        &self,
        family: &str,
        style: FontStyles,
        texts: &[String],
        embed: bool,
    ) -> Option<Prepared> {
        if !embed
            && let Some(standard) = find_standard(family, style).filter(|s| !s.is_symbolic())
            && texts.iter().all(|t| fits(t))
        {
            return Some(Prepared {
                kind: PreparedKind::Standard(standard),
            });
        }
        self.pick(&script_candidates(family, texts), style, texts)
    }

    /// Like `prepare`, but for text the family has no glyphs for it tries the fallback families and takes the first
    /// font that covers all of it, else the one that misses least. One font draws the whole text; check
    /// `Prepared::missing`.
    pub fn prepare_covering(
        &self,
        family: &str,
        style: FontStyles,
        texts: &[String],
    ) -> Option<Prepared> {
        // Text that fits WinAnsi needs no fallback; none lets the caller's Helvetica retry run.
        if texts.iter().all(|t| fits(t)) {
            return self.prepare(family, style, texts, false);
        }
        let mut names = script_candidates(family, texts);
        names.extend(FALLBACK_FAMILIES.iter().map(|s| s.to_string()));
        dedup_ignoring_case(&mut names);
        self.pick(&names, style, texts)
    }

    pub fn add(
        &self,
        doc: &mut Document,
        family: &str,
        style: FontStyles,
        texts: &[String],
        embed: bool,
    ) -> Option<DrawFont> {
        self.prepare(family, style, texts, embed)?.add_to(doc)
    }

    pub fn add_covering(
        &self,
        doc: &mut Document,
        family: &str,
        style: FontStyles,
        texts: &[String],
    ) -> Option<DrawFont> {
        self.prepare_covering(family, style, texts)?.add_to(doc)
    }

    fn pick(&self, families: &[String], style: FontStyles, texts: &[String]) -> Option<Prepared> {
        let source = self.source?;
        let mut best: Option<(EmbeddedFont, LineShaper)> = None;
        for name in families {
            let Some(file) = source.find(name, style) else {
                continue;
            };
            let Some(found) = try_font(&file, texts, self.check_scripts) else {
                continue;
            };
            let better = best
                .as_ref()
                .is_none_or(|b| found.0.missing.len() < b.0.missing.len());
            let done = found.0.missing.is_empty();
            if better {
                best = Some(found);
            }
            if done {
                break;
            }
        }
        let (font, lines) = best?;
        Some(Prepared {
            kind: PreparedKind::Embedded(Box::new(font), Box::new(lines)),
        })
    }
}

// The family asked for, then the fonts that carry the Hebrew or Arabic the texts hold.
fn script_candidates(family: &str, texts: &[String]) -> Vec<String> {
    let mut names = vec![family.to_string()];
    if has_arabic(texts) {
        names.extend(ARABIC_FAMILIES.iter().map(|s| s.to_string()));
    }
    if texts.iter().any(|t| {
        t.chars()
            .any(|c| is_complex(c as i32) || needs_joining(c as i32))
    }) {
        names.extend(COMPLEX_FAMILIES.iter().map(|s| s.to_string()));
    }
    if has_hebrew(texts) {
        names.extend(HEBREW_FAMILIES.iter().map(|s| s.to_string()));
    }
    dedup_ignoring_case(&mut names);
    names
}

fn dedup_ignoring_case(names: &mut Vec<String>) {
    let mut seen = BTreeSet::new();
    names.retain(|n| seen.insert(n.to_lowercase()));
}

// The font file's glyphs for the texts, and the pieces of the Type0 font made from them; none for a file that is no
// font this layer can embed.
fn try_font(
    file: &FontFile,
    texts: &[String],
    check_scripts: bool,
) -> Option<(EmbeddedFont, LineShaper)> {
    let measure = TrueTypeFont::parse(&file.data, file.collection_index)?;
    let lines = match if file.trusted {
        HarfShaper::trusted(&file.data, file.collection_index)
    } else {
        HarfShaper::new(&file.data, file.collection_index)
    } {
        Some(shaper) => LineShaper::with_shaper(measure, Box::new(shaper)),
        None => LineShaper::new(measure),
    };
    // A font without the tables its script needs would draw broken letters.
    if check_scripts && !texts.iter().all(|t| lines.supports(t)) {
        return None;
    }
    let measure = lines.font();
    let mut unicode_of: BTreeMap<i64, String> = BTreeMap::new();
    let mut missing: BTreeSet<i64> = BTreeSet::new();
    for text in texts {
        for paragraph in replace_line_endings(text, "\n").split('\n') {
            if !needs_shaping(paragraph) {
                collect_plain(paragraph, measure, &mut unicode_of, &mut missing);
                continue;
            }
            // The base direction may be set later, which changes which glyphs are mirrored.
            for base in [BaseLevel::Auto, BaseLevel::Ltr, BaseLevel::Rtl] {
                let line = lines.shape(paragraph, base);
                collect(&line, measure, &mut unicode_of, &mut missing);
            }
            // A word wider than its box is broken at a character, and the pieces are shaped with other forms of the
            // letters at their ends than the whole word was.
            for piece in word_pieces(paragraph) {
                let line = lines.shape(piece, BaseLevel::Auto);
                collect(&line, measure, &mut unicode_of, &mut missing);
            }
            // A longer word cannot be shaped in every piece. Where it has to be broken the ends of the pieces are drawn
            // with the isolated letters, which the font keeps for that, rather than with boxes.
            for word in paragraph.split(' ') {
                if word.chars().count() > MAX_WORD && word.chars().any(|c| needs_joining(c as i32))
                {
                    collect_plain(word, measure, &mut unicode_of, &mut missing);
                }
            }
        }
    }
    // Glyphs that only ever stood for part of a cluster still need a value for the code to be mapped.
    for text in unicode_of.values_mut() {
        if text.is_empty() {
            *text = "\u{200B}".to_string();
        }
    }
    let missing: Vec<i64> = missing.into_iter().collect();
    let (built, _) = build_glyphs_parsed(lines.font(), &file.data, &unicode_of, &missing);
    Some((built?, lines))
}

// Left-to-right text: the cmap glyph of each character.
fn collect_plain(
    paragraph: &str,
    measure: &TrueTypeFont,
    unicode_of: &mut BTreeMap<i64, String>,
    missing: &mut BTreeSet<i64>,
) {
    for c in paragraph.chars() {
        if (c as u32) < 0x20 || is_invisible(c as i32) {
            continue;
        }
        let gid = measure.glyph_for_code_point(i64::from(c as u32));
        if gid <= 0 || gid >= measure.glyph_count {
            missing.insert(i64::from(c as u32));
        } else {
            keep(unicode_of, gid, c.to_string());
        }
    }
}

// Where two texts share a glyph the lower one wins, as in the cmap path.
fn keep(unicode_of: &mut BTreeMap<i64, String>, gid: i64, text: String) {
    match unicode_of.get(&gid) {
        Some(known) if !known.is_empty() && (text.is_empty() || !units_less(&text, known)) => {}
        _ => {
            unicode_of.insert(gid, text);
        }
    }
}

fn units_less(a: &str, b: &str) -> bool {
    a.encode_utf16().lt(b.encode_utf16())
}

// The prefixes and suffixes of each word of joining letters, which is every piece a break inside the word can leave. A
// word of more than MAX_WORD characters is left out: shaping its pieces would take quadratic time, and such a word
// does not occur in text. Where one is broken anyway, its pieces end in isolated letters (see `try_font`).
const MAX_WORD: usize = 64;

fn word_pieces(paragraph: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    for word in paragraph.split(' ') {
        let marks: Vec<usize> = word.char_indices().map(|(at, _)| at).collect();
        if marks.len() < 2
            || marks.len() > MAX_WORD
            || !word.chars().any(|c| needs_joining(c as i32))
        {
            continue;
        }
        for &at in &marks[1..] {
            pieces.push(&word[..at]);
            pieces.push(&word[at..]);
        }
    }
    pieces
}

// What each glyph of the line stands for. A glyph that alone stands for a cluster gets its text, a ligature all the
// letters it joins. When a cluster has several glyphs (a letter and its mark that the shaper moved, a vowel sign drawn
// before its consonant), a glyph that is the cmap's own glyph for one of the cluster's letters stands for that letter,
// and the rest of the text goes to the first glyph left; the others stand for nothing of their own. A mirrored glyph
// depicts the mirror character.
fn collect(
    line: &ShapedLine,
    measure: &TrueTypeFont,
    unicode_of: &mut BTreeMap<i64, String>,
    missing: &mut BTreeSet<i64>,
) {
    let units: Vec<u16> = line.text.encode_utf16().collect();
    let mut clusters: Vec<((usize, usize), Vec<&LineGlyph>)> = Vec::new();
    let mut index: HashMap<(usize, usize), usize> = HashMap::new();
    for glyph in &line.glyphs {
        let key = (glyph.start, glyph.end);
        let at = *index.entry(key).or_insert_with(|| {
            clusters.push((key, Vec::new()));
            clusters.len() - 1
        });
        clusters[at].1.push(glyph);
    }
    for ((start, end), glyphs) in clusters {
        let slice = String::from_utf16_lossy(&units[start.min(units.len())..end.min(units.len())]);
        let mut letters: Vec<char> = slice.chars().filter(|&c| !is_invisible(c as i32)).collect();
        if glyphs[0].mirrored {
            for c in &mut letters {
                *c = char::from_u32(lazy_pdf_text::bidi_mirror(*c as i32) as u32).unwrap_or(*c);
            }
        }
        if let [only] = glyphs[..] {
            if only.shaped.glyph <= 0 {
                missing.extend(letters.iter().map(|&c| i64::from(c as u32)));
            } else {
                keep(unicode_of, only.shaped.glyph, letters.into_iter().collect());
            }
            continue;
        }
        let mut stands_for: Vec<Option<String>> = vec![None; glyphs.len()];
        for (i, glyph) in glyphs.iter().enumerate() {
            let gid = glyph.shaped.glyph;
            if gid > 0
                && let Some(at) = letters
                    .iter()
                    .position(|&c| measure.glyph_for_code_point(i64::from(c as u32)) == gid)
            {
                stands_for[i] = Some(letters.remove(at).to_string());
            }
        }
        if glyphs.iter().any(|g| g.shaped.glyph <= 0) {
            missing.extend(letters.drain(..).map(|c| i64::from(c as u32)));
        }
        // The letters left over belong to the glyph that takes space, not to a mark that sits on it.
        let carrier = (0..glyphs.len())
            .filter(|&i| stands_for[i].is_none() && glyphs[i].shaped.glyph > 0)
            .find(|&i| glyphs[i].shaped.advance > 0.0)
            .or_else(|| {
                (0..glyphs.len()).find(|&i| stands_for[i].is_none() && glyphs[i].shaped.glyph > 0)
            });
        if let Some(at) = carrier {
            stands_for[at] = Some(letters.into_iter().collect());
        }
        for (i, glyph) in glyphs.iter().enumerate() {
            if glyph.shaped.glyph > 0 {
                keep(
                    unicode_of,
                    glyph.shaped.glyph,
                    stands_for[i].take().unwrap_or_default(),
                );
            }
        }
    }
}

pub(crate) fn add_standard(doc: &mut Document, standard: &Standard14) -> Option<Ref> {
    let mut dict = Dict::new();
    dict.insert("Type", Object::name("Font"));
    dict.insert("Subtype", Object::name("Type1"));
    dict.insert("BaseFont", Object::name(&standard.name));
    dict.insert("Encoding", Object::name("WinAnsiEncoding"));
    doc.add(Object::Dict(dict)).ok()
}

fn find_standard(family: &str, style: FontStyles) -> Option<&'static Standard14> {
    let bold = if style.bold() { "Bold" } else { "" };
    let italics: &[&str] = if style.italic() {
        &["Italic", "Oblique"]
    } else {
        &[""]
    };
    for italic in italics {
        let suffix = format!("{bold}{italic}");
        let name = if suffix.is_empty() {
            family.to_string()
        } else {
            format!("{family}-{suffix}")
        };
        if let Some(found) = Standard14::find(&name) {
            return Some(found);
        }
    }
    None
}

fn win_ansi_codes() -> &'static HashMap<char, u8> {
    static CODES: OnceLock<HashMap<char, u8>> = OnceLock::new();
    CODES.get_or_init(|| {
        let mut map = HashMap::new();
        let table = win_ansi();
        for (code, name) in table.iter().enumerate().skip(32) {
            // The unused codes read as bullet in the table and must not claim it.
            if matches!(code, 127 | 129 | 141 | 143 | 144 | 157) {
                continue;
            }
            if let Some(name) = name
                && let Some(text) = unicode_of_glyph_name(name)
                && let Some(c) = text.chars().next()
            {
                map.entry(c).or_insert(code as u8);
            }
        }
        // Codes 160 and 173 show the space and hyphen glyphs, so the names alone never reach these.
        map.entry('\u{A0}').or_insert(160);
        map.entry('\u{AD}').or_insert(173);
        map
    })
}

pub(crate) fn win_ansi_code(c: char) -> u8 {
    win_ansi_codes().get(&c).copied().unwrap_or(b'?')
}

fn fits(text: &str) -> bool {
    text.chars()
        .all(|c| (c as u32) < 0x20 || win_ansi_codes().contains_key(&c))
}

fn flate(mut dict: Dict, data: &[u8]) -> Object {
    dict.insert("Filter", Object::name("FlateDecode"));
    Object::Stream(Stream::in_memory(
        dict,
        miniz_oxide::deflate::compress_to_vec_zlib(data, 6),
    ))
}

fn text_string(text: &str) -> Object {
    Object::String(PdfString {
        bytes: text.as_bytes().to_vec(),
        hex: false,
    })
}

// The objects of a Type0 font with Identity-H for the pieces `build_glyphs` made, in the order the reference adds them:
// the program, the descriptor, /ToUnicode, the CID font, the Type0 font.
pub(crate) fn add_type0(doc: &mut Document, font: &EmbeddedFont) -> Option<Ref> {
    let mut file_dict = Dict::new();
    file_dict.insert("Length1", Object::int(font.program.len() as i64));
    if font.is_cff {
        file_dict.insert("Subtype", Object::name("OpenType"));
    }
    let file = doc.add(flate(file_dict, &font.program)).ok()?;

    let d = &font.descriptor;
    let mut descriptor = Dict::new();
    descriptor.insert("Type", Object::name("FontDescriptor"));
    descriptor.insert("FontName", Object::name(&font.base_font));
    descriptor.insert("Flags", Object::int(d.flags));
    descriptor.insert(
        "FontBBox",
        Object::Array(d.font_bbox.iter().map(|&n| Object::int(n)).collect()),
    );
    descriptor.insert("ItalicAngle", Object::real(d.italic_angle));
    descriptor.insert("Ascent", Object::int(d.ascent));
    descriptor.insert("Descent", Object::int(d.descent));
    descriptor.insert("CapHeight", Object::int(d.cap_height));
    descriptor.insert("StemV", Object::int(d.stem_v));
    descriptor.insert(
        if font.is_cff {
            "FontFile3"
        } else {
            "FontFile2"
        },
        Object::Ref(file),
    );

    let mut widths = Vec::new();
    for run in &font.widths {
        widths.push(Object::int(run.first_cid));
        widths.push(Object::Array(
            run.widths.iter().map(|&w| Object::int(w)).collect(),
        ));
    }
    let mut info = Dict::new();
    info.insert("Registry", text_string("Adobe"));
    info.insert("Ordering", text_string("Identity"));
    info.insert("Supplement", Object::int(0));
    let mut cid = Dict::new();
    cid.insert("Type", Object::name("Font"));
    cid.insert(
        "Subtype",
        Object::name(if font.is_cff {
            "CIDFontType0"
        } else {
            "CIDFontType2"
        }),
    );
    cid.insert("BaseFont", Object::name(&font.base_font));
    cid.insert("CIDSystemInfo", Object::Dict(info));
    cid.insert(
        "FontDescriptor",
        Object::Ref(doc.add(Object::Dict(descriptor)).ok()?),
    );
    cid.insert("DW", Object::int(font.default_width));
    cid.insert("W", Object::Array(widths));
    if !font.is_cff {
        cid.insert("CIDToGIDMap", Object::name("Identity"));
    }

    let map: Vec<(i64, Vec<u16>)> = font
        .unicode_of_code
        .iter()
        .map(|(&code, text)| (code, text.encode_utf16().collect()))
        .collect();
    let cmap = write_to_unicode(&map, 2).ok()?;
    let to_unicode = doc.add(flate(Dict::new(), &cmap)).ok()?;

    let mut type0 = Dict::new();
    type0.insert("Type", Object::name("Font"));
    type0.insert("Subtype", Object::name("Type0"));
    type0.insert("BaseFont", Object::name(&font.base_font));
    type0.insert("Encoding", Object::name("Identity-H"));
    type0.insert(
        "DescendantFonts",
        Object::Array(vec![Object::Ref(doc.add(Object::Dict(cid)).ok()?)]),
    );
    type0.insert("ToUnicode", Object::Ref(to_unicode));
    doc.add(Object::Dict(type0)).ok()
}
