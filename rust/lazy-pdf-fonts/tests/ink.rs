// Where the ink of an embedded glyph is: the outline carried through the program's whole FontMatrix, and through the
// plain 1/1000 as well.

mod common;

use common::cff_builder;
use common::pdf::TestPdf;
use common::type1_builder::{Wrapper, build};
use lazy_pdf_fonts::{CffFont, Ink, PdfFont, Type1Font};
use lazy_pdf_syntax::{Document, Object, Rect};

fn font_of(pdf: &TestPdf) -> PdfFont {
    let mut doc = Document::open(pdf.finish(), Box::new(lazy_pdf_fonts::StandardFilters)).unwrap();
    let Some(Object::Dict(dict)) = doc.get(5).as_deref().cloned() else {
        panic!("no font");
    };
    PdfFont::new(&mut doc, &dict)
}

fn through(m: [f64; 6], b: &lazy_pdf_fonts::Bounds) -> Rect {
    let corners = [
        (b.x_min, b.y_min),
        (b.x_max, b.y_min),
        (b.x_max, b.y_max),
        (b.x_min, b.y_max),
    ];
    let mut r = Rect {
        left: f64::MAX,
        bottom: f64::MAX,
        right: f64::MIN,
        top: f64::MIN,
    };
    for (x, y) in corners {
        let (px, py) = (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
        r.left = r.left.min(px);
        r.right = r.right.max(px);
        r.bottom = r.bottom.min(py);
        r.top = r.top.max(py);
    }
    r
}

fn holds(outer: &Rect, inner: &Rect) -> bool {
    outer.left <= inner.left + 1e-9
        && outer.bottom <= inner.bottom + 1e-9
        && outer.right >= inner.right - 1e-9
        && outer.top >= inner.top - 1e-9
}

fn type1_ink(matrix: &str) -> (Ink, Rect, Rect) {
    let mut data = build(Wrapper::Binary, 4, false);
    let from = b"[0.001 0 0 0.001 0 0]";
    let at = data.windows(from.len()).position(|w| w == from).unwrap();
    let text = matrix.as_bytes().to_vec();
    data.splice(at..at + from.len(), text);
    let program = Type1Font::parse(&data).unwrap();
    let bounds = program.outline("A").unwrap().bounds().unwrap();
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(2, "<</Type /Pages /Kids [] /Count 0>>");
    pdf.obj(
        5,
        "<</Type /Font /Subtype /Type1 /BaseFont /TestFont /FirstChar 65 /LastChar 65 /Widths [500] /FontDescriptor 6 0 R /Encoding <</Type /Encoding /Differences [65 /A]>>>>",
    );
    pdf.obj(6, "<</Type /FontDescriptor /FontName /TestFont /Flags 4 /FontBBox [0 0 1000 1000] /Ascent 800 /Descent -200 /ItalicAngle 0 /StemV 80 /FontFile 7 0 R>>");
    pdf.stream(7, "/Length1 10 /Length2 10 /Length3 0", &data);
    let font = font_of(&pdf);
    let ink = font.ink(&font.read(&[65]).1);
    let numbers: Vec<f64> = matrix
        .trim_matches(['[', ']'])
        .split_whitespace()
        .map(|n| n.parse().unwrap())
        .collect();
    let m = [
        numbers[0], numbers[1], numbers[2], numbers[3], numbers[4], numbers[5],
    ];
    (
        ink,
        through(m, &bounds),
        through([0.001, 0.0, 0.0, 0.001, 0.0, 0.0], &bounds),
    )
}

#[test]
fn a_type_1_program_is_measured_through_its_font_matrix_and_through_the_plain_one() {
    for matrix in [
        "[0.001 0 0 0.001 3 0]",
        "[0.004 0 0 0.004 0 0]",
        "[0.001 0.0005 0 0.001 0 2]",
    ] {
        let (ink, own, plain) = type1_ink(matrix);
        let Ink::Box(found) = ink else {
            panic!("{matrix}: {ink:?}");
        };
        assert!(
            holds(&found, &own),
            "{matrix}: {found:?} does not hold {own:?}"
        );
        assert!(
            holds(&found, &plain),
            "{matrix}: {found:?} does not hold {plain:?}"
        );
    }
}

#[test]
fn a_cid_keyed_cff_glyph_is_measured_through_its_font_dicts_matrix_too() {
    // The top matrix and the first font DICT's, with a shear and a move in the second.
    let data = cff_builder::cid_keyed(Some(&[3, 0, 0, 3, 0, 0]), Some(&[2, 0, 1, 2, 5, 0]));
    let program = CffFont::parse(&data).unwrap();
    let gid = program.glyph_for_cid(10);
    let bounds = program.outline(gid).unwrap().bounds().unwrap();
    // fd applied first, then the top one.
    let (fd, top) = (
        [2.0, 0.0, 1.0, 2.0, 5.0, 0.0],
        [3.0, 0.0, 0.0, 3.0, 0.0, 0.0],
    );
    let combined = [
        fd[0] * top[0] + fd[1] * top[2],
        fd[0] * top[1] + fd[1] * top[3],
        fd[2] * top[0] + fd[3] * top[2],
        fd[2] * top[1] + fd[3] * top[3],
        fd[4] * top[0] + fd[5] * top[2] + top[4],
        fd[4] * top[1] + fd[5] * top[3] + top[5],
    ];
    assert_eq!(program.glyph_matrix(gid), combined);
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(2, "<</Type /Pages /Kids [] /Count 0>>");
    pdf.obj(5, "<</Type /Font /Subtype /Type0 /BaseFont /Cid /Encoding /Identity-H /DescendantFonts [6 0 R]>>");
    pdf.obj(
        6,
        "<</Type /Font /Subtype /CIDFontType0 /BaseFont /Cid /CIDSystemInfo <</Registry (Adobe) /Ordering (Identity) /Supplement 0>> /DW 500 /FontDescriptor 7 0 R>>",
    );
    pdf.obj(7, "<</Type /FontDescriptor /FontName /Cid /Flags 4 /FontBBox [0 0 1000 1000] /Ascent 800 /Descent -200 /ItalicAngle 0 /StemV 80 /FontFile3 8 0 R>>");
    pdf.stream(8, "/Subtype /CIDFontType0C", &data);
    let font = font_of(&pdf);
    let Ink::Box(found) = font.ink(&font.read(&[0, 10]).1) else {
        panic!("no ink");
    };
    assert!(holds(&found, &through(combined, &bounds)), "{found:?}");
    assert!(holds(
        &found,
        &through([0.001, 0.0, 0.0, 0.001, 0.0, 0.0], &bounds)
    ));
    // A shear and a move are in the box: it is wider than the scaled outline alone.
    let scaled = through([6.0, 0.0, 0.0, 6.0, 0.0, 0.0], &bounds);
    assert!(found.right > scaled.right || found.top > scaled.top || found.left < scaled.left);
}
