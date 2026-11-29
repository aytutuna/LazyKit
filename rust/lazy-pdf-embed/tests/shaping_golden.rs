// The shaping golden of the reference engines (testdata/pdf/shaping): lines of lines-input.txt shaped with the script
// font, and texts broken at a width.

mod common;

use common::{OneFont, assert_lines, blank, golden, n, points, script_font};
use lazy_pdf_embed::{BaseLevel, BuzzShaper, Embedder, FontStyles, LineShaper};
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

fn dump(font: &[u8], input: &str, buzz: bool) -> String {
    let mut out = String::new();
    let measure = TrueTypeFont::parse(font, 0).unwrap();
    let shaper = if buzz {
        LineShaper::with_shaper(measure, Box::new(BuzzShaper::new(font, 0).unwrap()))
    } else {
        LineShaper::new(measure)
    };
    let source = OneFont(font.to_vec());
    for row in input.split('\n') {
        if row.is_empty() || row.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = row
            .splitn(if row.starts_with("wrap") { 4 } else { 3 }, ' ')
            .collect();
        let text = parts[parts.len() - 1];
        if parts[0] == "line" {
            let line = shaper.shape(text, level(parts[1]));
            out += &format!("line {} {}\n", parts[1], points(text));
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
                        g.shaped.glyph,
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
            let mut doc = blank();
            let draw = Embedder::new(Some(&source))
                .add(
                    &mut doc,
                    "Script Sans",
                    FontStyles::REGULAR,
                    &[text.to_string()],
                    false,
                )
                .unwrap();
            let width: f64 = parts[2].parse().unwrap();
            let rtl = match parts[1] {
                "auto" => None,
                token => Some(token == "1"),
            };
            out += &format!("wrap {} {} {}\n", parts[1], parts[2], points(text));
            for line in draw.wrap(text, 10.0, width, rtl) {
                out += &format!("  {}\n", points(&line));
                let encoded: String = draw
                    .encode(&line)
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect();
                out += &format!(
                    "    width {} rtl {} encode {}\n",
                    n(draw.width(&line, 10.0)),
                    b(draw.is_right_to_left(&line)),
                    encoded
                );
            }
        }
    }
    out
}

#[test]
fn lines_and_wraps_match_the_golden_file() {
    let actual = dump(&script_font(), &golden("shaping/lines-input.txt"), false);
    assert_lines(&golden("shaping/lines-output.txt"), &actual);
}

#[test]
fn rustybuzz_gives_the_same_lines_where_the_font_has_no_tables() {
    // The script font has no substitution or positioning tables, so shaping it adds nothing to the cmap's glyphs, but
    // for one thing: rustybuzz places the points of the Hebrew row (lines 42 and 43 of the output) over their letters
    // by the shapes of the glyphs, drawn first and moved, where the cmap leaves them after the letter, unmoved.
    let actual = dump(&script_font(), &golden("shaping/lines-input.txt"), true);
    let expected = golden("shaping/lines-output.txt");
    let differing: Vec<usize> = expected
        .lines()
        .zip(actual.lines())
        .enumerate()
        .filter(|(_, (e, a))| e != a)
        .map(|(i, _)| i + 1)
        .collect();
    assert_eq!(expected.lines().count(), actual.lines().count());
    assert_eq!(differing, [42, 43]);
}
