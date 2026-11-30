// A loca table whose glyphs overlap makes a small font ask for far more glyph data than it holds; the subsetter refuses
// it, by the size of the file, instead of building it.

mod common;

use lazy_pdf_fonts::{SubsetStatus, subset};

fn table(font: &[u8], tag: &[u8; 4]) -> (usize, usize) {
    let count = u16::from_be_bytes([font[4], font[5]]) as usize;
    for i in 0..count {
        let at = 12 + 16 * i;
        if &font[at..at + 4] == tag {
            let offset = u32::from_be_bytes(font[at + 8..at + 12].try_into().unwrap()) as usize;
            let length = u32::from_be_bytes(font[at + 12..at + 16].try_into().unwrap()) as usize;
            return (offset, length);
        }
    }
    panic!("no table");
}

fn script_font() -> Vec<u8> {
    common::golden_bytes("../pdf/shaping/script.ttf")
}

#[test]
fn a_sound_font_is_cut_down() {
    let font = script_font();
    let ids: Vec<i64> = (1..20).collect();
    assert_eq!(subset(&font, &ids, 0).status, SubsetStatus::Ok);
}

#[test]
fn overlapping_glyphs_are_refused() {
    let mut font = script_font();
    let (loca, loca_length) = table(&font, b"loca");
    let (_, glyf_length) = table(&font, b"glyf");
    // The font has the short loca: every even entry is 0 and every odd one the end of the glyf table, so each glyph
    // that has a start of 0 spans all of it.
    for i in 0..loca_length / 2 {
        let value: u16 = if i % 2 == 0 {
            0
        } else {
            (glyf_length / 2) as u16
        };
        font[loca + 2 * i..loca + 2 * i + 2].copy_from_slice(&value.to_be_bytes());
    }
    // One overlapping glyph is within the file; all of them are not.
    assert_eq!(subset(&font, &[1], 0).status, SubsetStatus::Ok);
    let ids: Vec<i64> = (1..(loca_length / 2) as i64 - 1).collect();
    let result = subset(&font, &ids, 0);
    assert_eq!(result.status, SubsetStatus::Unreadable);
    assert!(result.data.is_empty());
}
