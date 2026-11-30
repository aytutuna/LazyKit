// A glyph is under a mark where its ink is, not only where its advance box is: the outline of the embedded program
// decides, composites included, whatever its header says.

mod common;

use common::pdf::TestPdf;
use common::redact::mark;
use common::writers::open;
use lazy_pdf_edit::redact::{RedactError, RedactOptions, apply};

fn u16b(v: &mut Vec<u8>, n: u16) {
    v.extend_from_slice(&n.to_be_bytes());
}

fn i16b(v: &mut Vec<u8>, n: i16) {
    v.extend_from_slice(&n.to_be_bytes());
}

fn rect_glyph(x0: i16, y0: i16, x1: i16, y1: i16) -> Vec<u8> {
    let mut g = Vec::new();
    i16b(&mut g, 1);
    for n in [x0, y0, x1, y1] {
        i16b(&mut g, n);
    }
    u16b(&mut g, 3);
    u16b(&mut g, 0);
    g.extend_from_slice(&[1, 1, 1, 1]);
    for dx in [x0, x1 - x0, 0, x0 - x1] {
        i16b(&mut g, dx);
    }
    for dy in [y0, 0, y1 - y0, 0] {
        i16b(&mut g, dy);
    }
    g
}

// Glyph 1 is a small square, 2 a composite of it moved three em to the right whose header still claims the square's
// box, 3 a tall bar reaching far above and below the line.
fn composite_of(glyph: u16, dx: i16) -> Vec<u8> {
    let mut composite = Vec::new();
    i16b(&mut composite, -1);
    for n in [0, 0, 500, 700] {
        i16b(&mut composite, n);
    }
    u16b(&mut composite, 0x0003);
    u16b(&mut composite, glyph);
    i16b(&mut composite, dx);
    i16b(&mut composite, 0);
    composite
}

fn font() -> Vec<u8> {
    font_of(vec![
        Vec::new(),
        rect_glyph(0, 0, 500, 700),
        composite_of(1, 3000),
        rect_glyph(0, -1500, 500, 2000),
    ])
}

// The square under `depth` composites in a chain, the last of them moving it three em to the right.
fn chain(depth: u16) -> Vec<u8> {
    let mut glyphs = vec![Vec::new(), rect_glyph(0, 0, 500, 700)];
    for i in 1..=depth {
        glyphs.push(composite_of(i, if i == depth { 3000 } else { 0 }));
    }
    font_of(glyphs)
}

fn font_of(glyphs: Vec<Vec<u8>>) -> Vec<u8> {
    let (mut glyf, mut loca) = (Vec::new(), Vec::new());
    for g in &glyphs {
        loca.extend_from_slice(&(glyf.len() as u32).to_be_bytes());
        glyf.extend_from_slice(g);
        while glyf.len() % 4 != 0 {
            glyf.push(0);
        }
    }
    loca.extend_from_slice(&(glyf.len() as u32).to_be_bytes());
    let mut head = vec![0u8; 54];
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    head[50..52].copy_from_slice(&1i16.to_be_bytes());
    let mut maxp = vec![0u8; 32];
    maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    maxp[4..6].copy_from_slice(&(glyphs.len() as u16).to_be_bytes());
    let mut hhea = vec![0u8; 36];
    hhea[4..6].copy_from_slice(&800i16.to_be_bytes());
    hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
    hhea[34..36].copy_from_slice(&(glyphs.len() as u16).to_be_bytes());
    let mut hmtx = Vec::new();
    for _ in 0..glyphs.len() {
        u16b(&mut hmtx, 600);
        i16b(&mut hmtx, 0);
    }
    let tables: [(&[u8; 4], Vec<u8>); 6] = [
        (b"glyf", glyf),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"loca", loca),
        (b"maxp", maxp),
    ];
    let mut out = Vec::new();
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    u16b(&mut out, tables.len() as u16);
    out.extend_from_slice(&[0; 6]);
    let mut offset = 12 + 16 * tables.len();
    for (tag, data) in &tables {
        out.extend_from_slice(*tag);
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        offset += data.len().div_ceil(4) * 4;
    }
    for (_, data) in &tables {
        out.extend_from_slice(data);
        while out.len() % 4 != 0 {
            out.push(0);
        }
    }
    out
}

fn file(content: &str) -> Vec<u8> {
    file_with(&font(), content)
}

fn file_with(data: &[u8], content: &str) -> Vec<u8> {
    file_boxed(data, "0 -1500 3500 2000", content)
}

fn file_boxed(data: &[u8], bbox: &str, content: &str) -> Vec<u8> {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</Font <</F1 5 0 R>>>>>>",
    );
    pdf.stream(4, "", content.as_bytes());
    pdf.obj(
        5,
        "<</Type /Font /Subtype /Type0 /BaseFont /Probe /Encoding /Identity-H /DescendantFonts [6 0 R]>>",
    );
    pdf.obj(
        6,
        "<</Type /Font /Subtype /CIDFontType2 /BaseFont /Probe /CIDSystemInfo <</Registry (Adobe) /Ordering (Identity) /Supplement 0>> /FontDescriptor 7 0 R /DW 600 /CIDToGIDMap /Identity>>",
    );
    pdf.obj(
        7,
        &format!("<</Type /FontDescriptor /FontName /Probe /Flags 4 /FontBBox [{bbox}] /Ascent 800 /Descent -200 /ItalicAngle 0 /StemV 80 /FontFile2 8 0 R>>"),
    );
    pdf.stream(8, &format!("/Length1 {}", data.len()), data);
    pdf.finish()
}

fn content_of(bytes: &[u8]) -> String {
    let mut doc = open(bytes.to_vec());
    let page = doc.pages()[0].clone();
    String::from_utf8_lossy(&page.contents(&mut doc)).to_string()
}

// Text at (100, 700), 12 points: an advance box of 7.2 by 12 points. The mark is placed on the ink only.
fn remove(code: &str, left: f64, bottom: f64, right: f64, top: f64) -> String {
    let bytes = file(&format!("BT /F1 12 Tf 100 700 Td <{code}> Tj ET"));
    assert!(content_of(&bytes).contains(code));
    let mut doc = open(bytes);
    let done = apply(
        &mut doc,
        &[mark(0, left, bottom, right, top)],
        &RedactOptions::default(),
        None,
    )
    .unwrap();
    content_of(&done.bytes)
}

#[test]
fn outline_outside_the_box() {
    // The composite's ink is at 136 to 142 across, 700 to 708.4 up; its box is 100 to 107.2.
    assert!(!remove("0002", 130.0, 695.0, 150.0, 715.0).contains("0002"));
}

#[test]
fn ink_above_the_ascent_clamp() {
    // The bar reaches 24 points above the baseline; the box stops at 709.6.
    assert!(!remove("0003", 100.0, 716.0, 106.0, 722.0).contains("0003"));
}

#[test]
fn ink_below_the_descent_clamp() {
    // And 18 points below it; the box starts at 697.6.
    assert!(!remove("0003", 100.0, 683.0, 106.0, 690.0).contains("0003"));
}

#[test]
fn a_mark_clear_of_the_ink_and_the_box_leaves_the_glyph() {
    assert!(remove("0001", 130.0, 695.0, 150.0, 715.0).contains("0001"));
}

fn through_chain(depth: u16) -> Result<String, RedactError> {
    let code = format!("{:04X}", depth + 1);
    let bytes = file_with(
        &chain(depth),
        &format!("BT /F1 12 Tf 100 700 Td <{code}> Tj ET"),
    );
    let mut doc = open(bytes);
    let mark = mark(0, 130.0, 695.0, 150.0, 715.0);
    apply(&mut doc, &[mark], &RedactOptions::default(), None).map(|done| content_of(&done.bytes))
}

#[test]
fn a_chain_of_composites_within_the_limit_is_followed_to_its_ink() {
    // Eight composites over the square: the ink is at 136 to 142, under the mark.
    assert!(!through_chain(8).unwrap().contains("0009"));
    assert!(!through_chain(2).unwrap().contains("0003"));
}

#[test]
fn a_chain_past_the_limit_is_refused_not_read_as_no_ink() {
    for depth in [9, 10] {
        let result = through_chain(depth);
        assert!(
            matches!(result, Err(RedactError::NotUnderstood { page: 0, .. })),
            "{depth}: {result:?}"
        );
    }
}

fn plain_font_file(bbox_and_widths: &str, base: &str, content: &str) -> Vec<u8> {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</Font <</F1 5 0 R>>>>>>",
    );
    pdf.stream(4, "", content.as_bytes());
    pdf.obj(
        5,
        &format!(
            "<</Type /Font /Subtype /TrueType /BaseFont /{base} /FirstChar 105 /LastChar 105 /Widths [222] /Encoding /WinAnsiEncoding {bbox_and_widths}>>"
        ),
    );
    pdf.obj(
        6,
        "<</Type /FontDescriptor /FontName /Foo /Flags 32 /FontBBox [0 0 1 1] /Ascent 800 /Descent -200 /ItalicAngle 0 /StemV 80>>",
    );
    pdf.finish()
}

// "i" at 12 points from (100, 700): its box is 100 to 102.7 across.
fn kept(bytes: Vec<u8>, left: f64) -> bool {
    let mut doc = open(bytes);
    let done = apply(
        &mut doc,
        &[mark(0, left, 695.0, left + 1.0, 715.0)],
        &RedactOptions::default(),
        None,
    )
    .unwrap();
    content_of(&done.bytes).contains("(i)")
}

#[test]
fn a_standard_14_font_is_tested_by_its_afm_box_not_only_its_advance() {
    // Helvetica's box runs to a whole em right of the origin, 112 points; the narrow "i" ends at 102.7.
    let file = |content: &str| plain_font_file("", "Helvetica", content);
    let content = "BT /F1 12 Tf 100 700 Td (i) Tj ET";
    assert!(!kept(file(content), 108.0));
    assert!(kept(file(content), 114.0));
}

#[test]
fn another_font_the_file_does_not_hold_is_tested_by_its_descriptor_box_or_a_fixed_one() {
    let content = "BT /F1 12 Tf 100 700 Td (i) Tj ET";
    // A /FontBBox that holds the advance box and reaches 1.5 em: to 118.
    let wide = "/FontDescriptor 7 0 R";
    let pdf_bytes = |bbox: &str| {
        let mut p = TestPdf::new();
        p.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
        p.obj(
            2,
            "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
        );
        p.obj(
            3,
            "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</Font <</F1 5 0 R>>>>>>",
        );
        p.stream(4, "", content.as_bytes());
        p.obj(
            5,
            &format!("<</Type /Font /Subtype /TrueType /BaseFont /Foo /FirstChar 105 /LastChar 105 /Widths [222] /Encoding /WinAnsiEncoding {wide}>>"),
        );
        p.obj(
            7,
            &format!("<</Type /FontDescriptor /FontName /Foo /Flags 32 /FontBBox [{bbox}] /Ascent 800 /Descent -200 /ItalicAngle 0 /StemV 80>>"),
        );
        p.finish()
    };
    assert!(!kept(pdf_bytes("-100 -300 1500 1200"), 116.0));
    assert!(kept(pdf_bytes("-100 -300 1500 1200"), 120.0));
    // A box too small to hold the advance is not believed: the fixed one runs to 1.25 em, 115 points.
    assert!(!kept(pdf_bytes("0 0 1 1"), 113.0));
    assert!(kept(pdf_bytes("0 0 1 1"), 118.0));
}

#[test]
fn a_glyph_the_embedded_program_lacks_is_not_placed_by_a_box_too_small_to_hold_it() {
    let content = "BT /F1 12 Tf 100 700 Td <0000> Tj ET";
    let refused = |bbox: &str| {
        let mut doc = open(file_boxed(&font(), bbox, content));
        apply(
            &mut doc,
            &[mark(0, 130.0, 695.0, 150.0, 715.0)],
            &RedactOptions::default(),
            None,
        )
    };
    assert!(matches!(
        refused("0 0 1 1"),
        Err(RedactError::NotUnderstood { page: 0, .. })
    ));
    assert!(matches!(
        refused("0 0 0 0"),
        Err(RedactError::NotUnderstood { page: 0, .. })
    ));
    // One that holds the advance box and the ink of the other glyphs is used, and covers the mark.
    let done = refused("-100 -1500 3500 2000").unwrap();
    assert!(!content_of(&done.bytes).contains("0000"));
}

#[test]
fn a_program_that_does_not_load_is_not_a_font_the_viewer_draws() {
    let bytes = file_with(
        b"not a font program at all",
        "BT /F1 12 Tf 100 700 Td <0001> Tj ET",
    );
    let mut doc = open(bytes);
    let result = apply(
        &mut doc,
        &[mark(0, 130.0, 695.0, 150.0, 715.0)],
        &RedactOptions::default(),
        None,
    );
    match result {
        Err(RedactError::NotUnderstood { page: 0, reason }) => {
            assert_eq!(reason, "a glyph's outline could not be read whole")
        }
        other => panic!("not refused: {}", other.is_ok()),
    }
}

#[test]
fn damaged_ink_is_refused_with_its_own_reason() {
    match through_chain(10) {
        Err(RedactError::NotUnderstood { reason, .. }) => {
            assert_eq!(reason, "a glyph's outline could not be read whole")
        }
        other => panic!("not refused: {}", other.is_ok()),
    }
}

// "b" at 12 points from (100, 700) in Helvetica: the font's box ends at 112 across.
fn stroked(content: &str, left: f64) -> bool {
    let bytes = plain_font_file("", "Helvetica", content);
    let mut doc = open(bytes);
    let done = apply(
        &mut doc,
        &[mark(0, left, 695.0, left + 1.0, 715.0)],
        &RedactOptions::default(),
        None,
    )
    .unwrap();
    content_of(&done.bytes).contains("(b)") || content_of(&done.bytes).contains("(i)")
}

#[test]
fn stroked_text_reaches_half_the_line_width_past_its_outline() {
    // 50 wide: 25 each side, the miter limit of 1 gives 35 past the box at 112.
    let thick = "BT /F1 12 Tf 100 700 Td 50 w 1 M 1 Tr (i) Tj ET";
    assert!(!stroked(thick, 130.0));
    assert!(stroked(thick, 160.0));
    // The same text only filled has no such reach.
    assert!(stroked(
        "BT /F1 12 Tf 100 700 Td 50 w 1 M 0 Tr (i) Tj ET",
        130.0
    ));
    // Fill and stroke, and the clipping modes with a stroke.
    for mode in [2, 5, 6] {
        assert!(
            !stroked(
                &format!("BT /F1 12 Tf 100 700 Td 50 w 1 M {mode} Tr (i) Tj ET"),
                130.0
            ),
            "{mode}"
        );
    }
}

#[test]
fn the_line_width_is_taken_through_the_matrix() {
    // 0.5 wide under a scale of 100 is 50 on the page, with the text at the same place and size.
    let scaled = "q 100 0 0 100 0 0 cm 0.5 w 1 M 1 Tr BT /F1 0.12 Tf 1 7 Td (i) Tj ET Q";
    assert!(!stroked(scaled, 130.0));
    assert!(stroked(scaled, 160.0));
    // The miter limit lengthens the reach: 10 gives 250.
    assert!(!stroked(
        "BT /F1 12 Tf 100 700 Td 50 w 10 M 1 Tr (i) Tj ET",
        300.0
    ));
}
