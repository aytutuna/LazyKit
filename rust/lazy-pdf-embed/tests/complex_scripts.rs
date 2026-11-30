// Complex scripts set by HarfRust with the Noto fonts of testdata/pdf/fonts/noto: what each script needs (joining,
// ligatures, conjuncts, reordering, marks), that text copied back is the logical text, and that a font without the
// tables a script needs is not used for it.

mod common;

use std::collections::HashMap;

use common::{OneFont, blank, layout, noto, page_with, script_font};
use lazy_pdf_embed::{
    BaseLevel, DrawFont, Embedder, FontFile, FontSource, FontStyles, HarfShaper, LineShaper,
};
use lazy_pdf_fonts::{PdfFont, StandardFilters, TrueTypeFont};
use lazy_pdf_syntax::Document;
use lazy_pdf_text::{TextPage, TextPageOptions};

struct Glyph {
    name: String,
    advance: f64,
    x: f64,
    y: f64,
    start: usize,
    end: usize,
}

fn shape(font: &str, text: &str) -> Vec<Glyph> {
    let data = noto(font);
    let shaper = LineShaper::with_shaper(
        TrueTypeFont::parse(&data, 0).unwrap(),
        Box::new(HarfShaper::new(&data, 0).unwrap()),
    );
    let names = TrueTypeFont::parse(&data, 0).unwrap();
    shaper
        .shape(text, BaseLevel::Auto)
        .glyphs
        .iter()
        .map(|g| Glyph {
            name: names.glyph_name(g.shaped.glyph).unwrap_or_default(),
            advance: g.shaped.advance,
            x: g.shaped.x_offset,
            y: g.shaped.y_offset,
            start: g.start,
            end: g.end,
        })
        .collect()
}

fn names(font: &str, text: &str) -> Vec<String> {
    shape(font, text).into_iter().map(|g| g.name).collect()
}

fn has(glyphs: &[String], part: &str) -> bool {
    glyphs.iter().any(|n| n.contains(part))
}

#[test]
fn arabic_joins_and_lam_alef_forms_a_ligature() {
    // Drawn left to right, so the alef comes first.
    assert_eq!(
        names("SansArabic", "\u{644}\u{627}"),
        ["uni0627.fina.rlig", "uni0644.init.rlig"]
    );
    let word = names("SansArabic", "\u{645}\u{631}\u{62D}\u{628}\u{627}");
    assert!(has(&word, "uni0627.fina") && has(&word, "uni0645.init") && has(&word, "uni062D"));
    assert!(!word.iter().any(|n| n == ".notdef"));
}

#[test]
fn arabic_marks_sit_on_their_letters() {
    // Fatha and shadda on lam, kasra under beh.
    let glyphs = shape("SansArabic", "\u{628}\u{650}\u{644}\u{64E}\u{651}");
    let marks: Vec<&Glyph> = glyphs.iter().filter(|g| g.advance == 0.0).collect();
    assert!(marks.len() >= 3);
    assert!(marks.iter().all(|g| g.x != 0.0 || g.y != 0.0));
    assert!(glyphs.iter().all(|g| g.end > g.start));
}

#[test]
fn persian_and_urdu_letters_are_all_in_the_font_and_join() {
    for text in [
        "\u{67E}\u{627}\u{6A9}\u{633}\u{62A}\u{627}\u{646} \u{686}\u{6CC}\u{646} \u{698}\u{627}\u{644}\u{647} \u{6AF}\u{644}",
        "\u{679}\u{6BE}\u{6CC}\u{6A9} \u{6C1}\u{6D2} \u{688}\u{627}\u{6A9}\u{679}\u{631} \u{6BA}\u{6D2}",
    ] {
        let glyphs = names("SansArabic", text);
        assert!(!glyphs.iter().any(|n| n == ".notdef"), "{text}");
        assert!(has(&glyphs, ".init") && has(&glyphs, ".fina"), "{text}");
    }
}

#[test]
fn syriac_nko_and_mongolian_take_their_joined_forms() {
    let syriac = names("SansSyriac", "\u{712}\u{72A}\u{72B}\u{71D}\u{72C}");
    assert!(has(&syriac, ".init") && has(&syriac, ".medi") && has(&syriac, ".fina"));
    let nko = names("SansNKo", "\u{7D2}\u{7DE}\u{7CF}");
    assert!(has(&nko, ".init") && has(&nko, ".medi") && has(&nko, ".fina"));
    let mongolian = names(
        "SansMongolian",
        "\u{182E}\u{1823}\u{1829}\u{182D}\u{1823}\u{182F}",
    );
    assert!(has(&mongolian, ".init") && has(&mongolian, ".medi") && has(&mongolian, ".fina"));
    // The ligature of two letters is one glyph standing for both.
    assert!(
        shape("SansMongolian", "\u{1823}\u{1829}\u{182D}\u{1823}\u{182F}")
            .iter()
            .any(|g| g.end - g.start == 2)
    );
}

#[test]
fn devanagari_builds_conjuncts_places_reph_and_reorders_matras() {
    // k + virama + ssa is one glyph for three characters.
    let conjunct = shape("SansDevanagari", "\u{915}\u{94D}\u{937}");
    assert_eq!(conjunct.len(), 1);
    assert_eq!((conjunct[0].start, conjunct[0].end), (0, 3));
    // Ra + virama before a consonant is reph, drawn over it with no width of its own.
    let reph = shape("SansDevanagari", "\u{915}\u{930}\u{94D}\u{92E}");
    assert!(
        reph.iter()
            .any(|g| g.name.starts_with("reph") && g.advance == 0.0)
    );
    // The short i sign is typed after its consonant and drawn before it.
    let matra = shape("SansDevanagari", "\u{915}\u{93F}");
    assert!(matra[0].name.starts_with("iMatra") && matra[1].name == "ka-deva");
    // A conjunct with a vowel sign.
    let shri = names("SansDevanagari", "\u{936}\u{94D}\u{930}\u{940}");
    assert_eq!(shri, ["sh_ra-deva", "iiMatra-deva"]);
    let jnana = names("SansDevanagari", "\u{91C}\u{94D}\u{91E}\u{93E}\u{928}");
    assert!(!jnana.iter().any(|n| n == ".notdef"));
}

#[test]
fn bengali_and_tamil_build_conjuncts_and_split_vowels() {
    assert_eq!(
        names("SansBengali", "\u{995}\u{9CD}\u{9B7}"),
        ["k_ssa-beng"]
    );
    // The two-part vowel signs surround or precede their consonant.
    assert!(names("SansBengali", "\u{995}\u{9CC}").len() >= 3);
    assert_eq!(
        names("SansTamil", "\u{B95}\u{BCA}"),
        ["evowelsigntamil", "katamil", "aavowelsigntamil"]
    );
    let sri = names("SansTamil", "\u{BB8}\u{BCD}\u{BB0}\u{BC0}");
    assert!(!sri.iter().any(|n| n == ".notdef"));
}

#[test]
fn thai_marks_have_no_width_and_move_with_their_letter() {
    let glyphs = shape("SansThai", "\u{E1B}\u{E39}\u{E48}");
    let marks: Vec<&Glyph> = glyphs.iter().filter(|g| g.advance == 0.0).collect();
    assert_eq!(marks.len(), 2);
    assert!(marks.iter().any(|g| g.x != 0.0 || g.y != 0.0));
    // Sara am is built from nikhahit and sara aa.
    let nam = shape("SansThai", "\u{E19}\u{E49}\u{E33}");
    assert!(nam.len() >= 3 && nam.iter().any(|g| g.advance == 0.0));
}

#[test]
fn hebrew_points_are_marks_on_their_letters() {
    // Shin with a sin dot and a qamats, drawn right to left.
    let glyphs = shape("SansHebrew", "\u{5E9}\u{5C1}\u{5B8}");
    assert_eq!(glyphs.len(), 3);
    let marks: Vec<&Glyph> = glyphs.iter().filter(|g| g.advance == 0.0).collect();
    assert_eq!(marks.len(), 2);
    assert!(marks.iter().all(|g| g.x != 0.0));
}

// The page, reopened, and the text a reader finds on it.
fn extracted(font: &str, text: &str) -> String {
    let source = OneFont(noto(font));
    let mut doc = blank();
    let draw = Embedder::new(Some(&source))
        .add(
            &mut doc,
            "Noto",
            FontStyles::REGULAR,
            &[text.to_string()],
            true,
        )
        .unwrap();
    let bytes = page_with(doc, &draw, &[text], 18.0);
    let mut doc = Document::open(bytes, Box::new(StandardFilters)).unwrap();
    let pages = doc.pages();
    TextPage::create(&mut doc, &pages[0], &TextPageOptions::default())
        .text()
        .trim()
        .to_string()
}

const LINES: [(&str, &str); 9] = [
    (
        "SansArabic",
        "\u{644}\u{627} \u{645}\u{631}\u{62D}\u{628}\u{627} \u{628}\u{650}\u{633}\u{652}\u{645}\u{650}",
    ),
    (
        "SansArabic",
        "\u{67E}\u{627}\u{6A9}\u{633}\u{62A}\u{627}\u{646} \u{679}\u{6BE}\u{6CC}\u{6A9}",
    ),
    (
        "SansSyriac",
        "\u{712}\u{72A}\u{72B}\u{71D}\u{72C} \u{712}\u{72A}\u{710}",
    ),
    ("SansNKo", "\u{7D2}\u{7DE}\u{7CF} \u{7DE}\u{7CA}"),
    (
        "SansDevanagari",
        "\u{915}\u{94D}\u{937}\u{924}\u{94D}\u{930}\u{93F}\u{92F} \u{915}\u{930}\u{94D}\u{92E} \u{915}\u{93F}\u{924}\u{93E}\u{92C}",
    ),
    (
        "SansBengali",
        "\u{9AC}\u{9BE}\u{982}\u{9B2}\u{9BE} \u{995}\u{9CD}\u{9B7} \u{995}\u{9CC}\u{9A4}\u{9C1}\u{995}",
    ),
    (
        "SansTamil",
        "\u{BA4}\u{BAE}\u{BBF}\u{BB4}\u{BCD} \u{B95}\u{BCA} \u{B95}\u{BCC}",
    ),
    (
        "SansThai",
        "\u{E20}\u{E32}\u{E29}\u{E32}\u{E44}\u{E17}\u{E22} \u{E19}\u{E49}\u{E33} \u{E1B}\u{E39}\u{E48}",
    ),
    (
        "SansHebrew",
        "\u{5E9}\u{5C1}\u{5B8}\u{5DC}\u{5D5}\u{5B9}\u{5DD}",
    ),
];

#[test]
fn copying_shaped_text_gives_the_logical_text() {
    for (font, text) in LINES {
        assert_eq!(extracted(font, text), text, "{font}");
    }
}

// What a reader that ignores /ActualText gets: the ToUnicode map alone, over the codes the line shows.
fn through_to_unicode(font: &str, text: &str) -> String {
    let source = OneFont(noto(font));
    let mut doc = blank();
    let draw = Embedder::new(Some(&source))
        .add(
            &mut doc,
            "Noto",
            FontStyles::REGULAR,
            &[text.to_string()],
            true,
        )
        .unwrap();
    let reference = draw.write_to(&mut doc).unwrap();
    let object = doc.get(reference.number).unwrap().clone();
    let lazy_pdf_syntax::Object::Dict(dict) = &*object else {
        panic!("no font dictionary");
    };
    PdfFont::new(&mut doc, dict).to_text(&draw.encode(text))
}

#[test]
fn the_to_unicode_map_gives_a_ligature_its_letters() {
    // Lam and alef are two glyphs here, in display order; a conjunct is one glyph for all its letters.
    assert_eq!(
        through_to_unicode("SansArabic", "\u{644}\u{627}"),
        "\u{627}\u{644}"
    );
    for (font, text) in [
        ("SansDevanagari", "\u{915}\u{94D}\u{937}"),
        ("SansBengali", "\u{995}\u{9CD}\u{9B7}"),
        (
            "SansMongolian",
            "\u{182E}\u{1823}\u{1829}\u{182D}\u{1823}\u{182F}",
        ),
    ] {
        assert_eq!(through_to_unicode(font, text), text, "{font}");
    }
}

fn draws(font: &DrawFont, text: &str) -> bool {
    font.missing().is_empty() && !font.encode(text).is_empty()
}

struct Families(HashMap<&'static str, Vec<u8>>);

impl FontSource for Families {
    fn find(&self, family: &str, _style: FontStyles) -> Option<FontFile> {
        self.0.get(family).map(|d| FontFile::new(d.clone()))
    }
}

#[test]
fn a_font_without_the_tables_of_a_script_is_not_used_for_it() {
    let arabic = ["\u{645}\u{631}\u{62D}\u{628}\u{627}".to_string()];
    let devanagari = ["\u{915}\u{94D}\u{937}".to_string()];
    let mut doc = blank();
    // A Thai font carries no substitution tables for these scripts.
    let thai = Families(HashMap::from([("Thai", noto("SansThai"))]));
    for texts in [&arabic, &devanagari] {
        let embedder = Embedder::new(Some(&thai));
        assert!(
            embedder
                .add(&mut doc, "Thai", FontStyles::REGULAR, texts, false)
                .is_none()
        );
        assert!(
            embedder
                .add_covering(&mut doc, "Thai", FontStyles::REGULAR, texts)
                .is_none()
        );
    }
    // A script that needs none is still drawn with it.
    let thai_text = ["\u{E20}\u{E32}".to_string()];
    let font = Embedder::new(Some(&thai))
        .add(&mut doc, "Thai", FontStyles::REGULAR, &thai_text, false)
        .unwrap();
    assert!(draws(&font, &thai_text[0]));
    // The family asked for is passed over for one that has the tables.
    let both = Families(HashMap::from([
        ("Thai", noto("SansThai")),
        ("Nirmala UI", noto("SansDevanagari")),
        ("Segoe UI", noto("SansArabic")),
    ]));
    for (texts, family) in [(&devanagari, "Nirmala UI"), (&arabic, "Segoe UI")] {
        let font = Embedder::new(Some(&both))
            .add_covering(&mut doc, "Thai", FontStyles::REGULAR, texts)
            .unwrap_or_else(|| panic!("{family}"));
        assert!(draws(&font, &texts[0]), "{family}");
    }
}

fn accepts(scripts: &[&[u8; 4]], features: &[&[u8; 4]], text: &str) -> bool {
    let lookups = [0u8, 0];
    let font = layout::with_tables(&script_font(), &lookups, &lookups, scripts, features);
    let mut doc = blank();
    let source = OneFont(font);
    Embedder::new(Some(&source))
        .add(
            &mut doc,
            "F",
            FontStyles::REGULAR,
            &[text.to_string()],
            true,
        )
        .is_some()
}

#[test]
fn a_font_needs_the_features_that_join_or_build_not_only_the_script_record() {
    let arabic = "\u{645}\u{631}\u{62D}\u{628}\u{627}";
    let devanagari = "\u{915}\u{94D}\u{937}";
    // Features under DFLT are what HarfRust uses for a script the font does not list.
    assert!(accepts(&[b"DFLT"], &[b"fina", b"init", b"medi"], arabic));
    assert!(accepts(&[b"arab"], &[b"fina", b"init", b"medi"], arabic));
    assert!(accepts(&[b"dev2"], &[b"akhn", b"half"], devanagari));
    assert!(accepts(&[b"DFLT"], &[b"akhn"], devanagari));
    // The script is listed but nothing joins or builds, or the features belong to another script.
    assert!(!accepts(&[b"arab"], &[b"liga"], arabic));
    assert!(!accepts(&[b"arab"], &[b"fina"], arabic));
    assert!(!accepts(&[b"DFLT"], &[b"kern", b"liga"], arabic));
    assert!(!accepts(&[b"dev2"], &[b"kern"], devanagari));
    assert!(!accepts(&[b"latn"], &[b"fina", b"init", b"medi"], arabic));
}

// A joining word longer than the 64 characters whose pieces are shaped ahead is broken where it overflows, into pieces
// whose end forms the font was not built with: they are drawn with isolated letters, never as .notdef (code 0).
#[test]
fn a_piece_of_a_very_long_joining_word_is_never_drawn_as_a_box() {
    let word = "\u{645}\u{631}\u{62D}\u{628}\u{627}".repeat(30);
    let source = OneFont(noto("SansArabic"));
    let mut doc = blank();
    let draw = Embedder::new(Some(&source))
        .add(
            &mut doc,
            "Noto",
            FontStyles::REGULAR,
            std::slice::from_ref(&word),
            true,
        )
        .unwrap();
    assert!(draw.missing().is_empty());
    let lines = draw.wrap(&word, 12.0, 60.0, None);
    assert!(lines.len() > 3);
    for line in &lines {
        let codes = draw.encode(line);
        assert!(!codes.is_empty());
        assert!(codes.chunks(2).all(|c| c != [0, 0]), "{line:?}");
    }
}

#[test]
fn a_trusted_font_file_is_shaped_like_any_other() {
    struct Trusted(Vec<u8>);
    impl FontSource for Trusted {
        fn find(&self, _family: &str, _style: FontStyles) -> Option<FontFile> {
            Some(FontFile::trusted(self.0.clone()))
        }
    }
    let text = "\u{644}\u{627}".to_string();
    let mut doc = blank();
    let source = Trusted(noto("SansArabic"));
    let draw = Embedder::new(Some(&source))
        .add(
            &mut doc,
            "Noto",
            FontStyles::REGULAR,
            std::slice::from_ref(&text),
            true,
        )
        .unwrap();
    assert_eq!(draw.encode(&text).len(), 4);
}
