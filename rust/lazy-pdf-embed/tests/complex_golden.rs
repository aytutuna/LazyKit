// Lines and wraps set with the Noto fonts (testdata/pdf/fonts/noto) by HarfRust. The reference has no output of its own
// for these: its Core takes the apps' shaper for them. The file was written by this test (REGENERATE=1) and checked by
// eye and against HarfBuzz itself; glyphs are shown by name so that a change reads.

mod common;

use common::{assert_lines, blank, golden, n, noto, points};
use lazy_pdf_embed::{
    BaseLevel, Embedder, FontFile, FontSource, FontStyles, HarfShaper, LineShaper,
};
use lazy_pdf_fonts::TrueTypeFont;

fn level(token: &str) -> BaseLevel {
    match token {
        "auto" => BaseLevel::Auto,
        "0" => BaseLevel::Ltr,
        _ => BaseLevel::Rtl,
    }
}

fn b(v: bool) -> &'static str {
    if v { "True" } else { "False" }
}

struct OneFont(Vec<u8>);

impl FontSource for OneFont {
    fn find(&self, _family: &str, _style: FontStyles) -> Option<FontFile> {
        Some(FontFile::new(self.0.clone()))
    }
}

fn dump(input: &str) -> String {
    let mut out = String::new();
    for row in input.split('\n') {
        if row.is_empty() || row.starts_with('#') {
            continue;
        }
        let wrap = row.starts_with("wrap");
        let parts: Vec<&str> = row.splitn(if wrap { 5 } else { 4 }, ' ').collect();
        let data = noto(parts[1]);
        let text = parts[parts.len() - 1];
        if !wrap {
            let measure = TrueTypeFont::parse(&data, 0).unwrap();
            let names = TrueTypeFont::parse(&data, 0).unwrap();
            let shaper =
                LineShaper::with_shaper(measure, Box::new(HarfShaper::new(&data, 0).unwrap()));
            let line = shaper.shape(text, level(parts[2]));
            out += &format!("line {} {} {}\n", parts[1], parts[2], points(text));
            out += &format!(
                "  rtl {} actual {} width {}\n",
                b(line.right_to_left),
                b(line.needs_actual_text),
                n(line.width)
            );
            let glyphs: Vec<String> = line
                .glyphs
                .iter()
                .map(|g| {
                    format!(
                        "{}:{}:{}:{}:{}-{}{}",
                        names
                            .glyph_name(g.shaped.glyph)
                            .unwrap_or_else(|| format!("g{}", g.shaped.glyph)),
                        n(g.shaped.advance),
                        n(g.shaped.x_offset),
                        n(g.shaped.y_offset),
                        g.start,
                        g.end,
                        if g.mirrored { "m" } else { "" }
                    )
                })
                .collect();
            out += &format!("  glyphs {}\n", glyphs.join(" "));
            out += &format!("  text {}\n", points(&line.actual_text()));
        } else {
            let source = OneFont(data);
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
            let width: f64 = parts[3].parse().unwrap();
            let rtl = match parts[2] {
                "auto" => None,
                token => Some(token == "1"),
            };
            out += &format!(
                "wrap {} {} {} {}\n",
                parts[1],
                parts[2],
                parts[3],
                points(text)
            );
            for line in draw.wrap(text, 10.0, width, rtl) {
                out += &format!("  {}\n", points(&line));
                out += &format!(
                    "    width {} rtl {}\n",
                    n(draw.width(&line, 10.0)),
                    b(draw.is_right_to_left(&line))
                );
            }
        }
    }
    out
}

#[test]
fn lines_and_wraps_match_the_golden_file() {
    let actual = dump(&golden("shaping/complex-input.txt"));
    if std::env::var_os("REGENERATE").is_some() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata/pdf/shaping/complex-output.txt");
        std::fs::write(path, &actual).unwrap();
    }
    assert_lines(&golden("shaping/complex-output.txt"), &actual);
}

// HarfBuzz itself, through hb-check.py (uharfbuzz), shapes the one-run lines of the input; the glyphs, advances, offsets
// and clusters of ours are the same. That keeps the golden file from being only a snapshot of this code.
#[test]
fn lines_match_harfbuzz() {
    let ours = dump(&golden("shaping/complex-input.txt"));
    let ours: Vec<&str> = ours.lines().collect();
    let theirs = golden("shaping/hb-output.txt");
    let theirs: Vec<&str> = theirs.lines().collect();
    assert!(theirs.len() >= 40);
    for pair in theirs.chunks(2) {
        let at = ours
            .iter()
            .position(|l| *l == pair[0])
            .unwrap_or_else(|| panic!("no line {}", pair[0]));
        assert_eq!(ours[at + 2], pair[1], "{}", pair[0]);
    }
}
