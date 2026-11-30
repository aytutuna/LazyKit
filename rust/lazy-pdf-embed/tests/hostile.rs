// Font programs are hostile input: damaged files give no font and no panic.

mod common;

use common::{OneFont, blank, script_font};
use lazy_pdf_embed::{Embedder, FontStyles};

fn embed(font: Vec<u8>) -> bool {
    let mut doc = blank();
    let texts = ["abc אבג (דה) 12".to_string(), "ş ğ ı İ".to_string()];
    let source = OneFont(font);
    match Embedder::new(Some(&source)).add_covering(
        &mut doc,
        "Script Sans",
        FontStyles::BOLD,
        &texts,
    ) {
        Some(font) => {
            font.encode(&texts[0]);
            font.width(&texts[0], 12.0);
            font.wrap(&texts[0], 12.0, 20.0, None);
            true
        }
        None => false,
    }
}

#[test]
fn every_prefix_of_a_font_embeds_or_is_refused() {
    let font = script_font();
    assert!(embed(font.clone()));
    for length in 0..font.len() {
        embed(font[..length].to_vec());
    }
}

#[test]
fn flipped_bytes_do_not_panic() {
    let font = script_font();
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    for _ in 0..1000 {
        let mut damaged = font.clone();
        for _ in 0..1 + state % 4 {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let at = (state >> 33) as usize % damaged.len();
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            damaged[at] ^= (state >> 40) as u8 | 1;
        }
        embed(damaged);
    }
}

#[test]
fn no_source_means_no_font_file() {
    let mut doc = blank();
    let texts = ["ş".to_string()];
    assert!(
        Embedder::new(None)
            .add(&mut doc, "Arial", FontStyles::REGULAR, &texts, false)
            .is_none()
    );
    // Text a Standard 14 font shows needs no source.
    let texts = ["abc".to_string()];
    let font = Embedder::new(None)
        .add(&mut doc, "Arial", FontStyles::REGULAR, &texts, false)
        .unwrap();
    assert!(!font.is_embedded());
    assert_eq!(font.encode("a\u{20AC}"), vec![b'a', 0x80]);
}

fn script_draw(text: &str) -> (lazy_pdf_embed::DrawFont, lazy_pdf_syntax::Document) {
    let mut doc = blank();
    let source = OneFont(script_font());
    let font = Embedder::new(Some(&source))
        .add(
            &mut doc,
            "Script Sans",
            FontStyles::REGULAR,
            &[text.to_string()],
            false,
        )
        .unwrap();
    (font, doc)
}

#[test]
fn adding_up_widths_breaks_lines_where_measuring_them_does() {
    // The script font's widths are whole numbers, so the sums and the measures agree to the last digit.
    let text = "abc def fab cde fabcdef ".repeat(160);
    assert!(text.len() < lazy_pdf_embed::LONG_PARAGRAPH);
    let (font, _doc) = script_draw(&text);
    for width in [30.0, 77.0, 120.0, 900.0] {
        let measured = font.wrap(&text, 10.0, width, None);
        let summed = lazy_pdf_embed::wrap_sums(&text, 10.0, width, |t| font.width(t, 1000.0), true);
        assert_eq!(measured, summed, "{width}");
    }
}

#[test]
fn a_huge_paragraph_is_broken_in_linear_time() {
    let text = "abc def ".repeat(100_000);
    let (font, _doc) = script_draw("abc def");
    let started = std::time::Instant::now();
    let lines = font.wrap(&text, 12.0, 200.0, None);
    assert!(lines.len() > 1000);
    assert!(started.elapsed().as_secs() < 10);
}
