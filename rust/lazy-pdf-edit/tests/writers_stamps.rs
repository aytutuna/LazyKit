// The writers golden's stamp cases: watermark, header and footer, Bates numbers.

mod common;

use common::writers::{blank, cases_of, dump, script_font};
use lazy_pdf_edit::stamp::{BatesSpec, HeaderFooterBand, HeaderFooterSpec, Stamper, WatermarkSpec};
use lazy_pdf_embed::FontStyles;

#[test]
fn the_watermark_cases_are_the_golden_file() {
    let source = script_font();
    let mut checked = 0;
    for (command, text, expected) in cases_of("watermark") {
        let mut doc = blank();
        Stamper::new(Some(&source))
            .add_watermark(
                &mut doc,
                &WatermarkSpec {
                    text,
                    font_family: "Script Sans".into(),
                    font_style: FontStyles::BOLD,
                    ..WatermarkSpec::default()
                },
            )
            .unwrap();
        assert_eq!(dump(&mut doc), expected, "{command}");
        checked += 1;
    }
    assert_eq!(checked, 2);
}

#[test]
fn the_header_cases_are_the_golden_file() {
    let source = script_font();
    let mut checked = 0;
    for (command, text, expected) in cases_of("header") {
        let mut doc = blank();
        Stamper::new(Some(&source))
            .add_header_footer(
                &mut doc,
                &HeaderFooterSpec {
                    header: HeaderFooterBand::new("", &text, ""),
                    footer: HeaderFooterBand::new(&text, "", ""),
                    font_family: "Script Sans".into(),
                    ..HeaderFooterSpec::default()
                },
            )
            .unwrap();
        assert_eq!(dump(&mut doc), expected, "{command}");
        checked += 1;
    }
    assert_eq!(checked, 2);
}

#[test]
fn the_bates_cases_are_the_golden_file() {
    let source = script_font();
    let mut checked = 0;
    for (command, text, expected) in cases_of("bates") {
        let mut doc = blank();
        Stamper::new(Some(&source))
            .add_header_footer(
                &mut doc,
                &HeaderFooterSpec {
                    footer: HeaderFooterBand::new("", "{bates}", ""),
                    font_family: "Script Sans".into(),
                    bates: Some(BatesSpec::new(&text, &format!(" {text}"), 3, 1)),
                    ..HeaderFooterSpec::default()
                },
            )
            .unwrap();
        assert_eq!(dump(&mut doc), expected, "{command}");
        checked += 1;
    }
    assert_eq!(checked, 3);
}
