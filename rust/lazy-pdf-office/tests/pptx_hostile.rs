// Presentations made to use up memory or time: each must be refused or finished quickly, not run away.

mod common;

use std::time::{Duration, Instant};

use common::fonts;
use lazy_office_zip::Entry;
use lazy_pdf_office::{Budget, Problem, from_powerpoint, layout_presentation, read_pptx};

const NS: &str = "xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" \
    xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
    xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/";
const ML: &str = "application/vnd.openxmlformats-officedocument.presentationml.";

fn part(root: &str, inside: &str) -> String {
    format!("<?xml version=\"1.0\"?><{root} {NS}>{inside}</{root}>")
}

fn rels(list: &str) -> String {
    format!(
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{list}</Relationships>"
    )
}

fn tree(shapes: &str) -> String {
    format!("<p:cSld><p:spTree>{shapes}</p:spTree></p:cSld>")
}

// The same slide `slides` times, over a layout and master with the given shapes.
fn deck(slides: usize, slide: &str, layout: &str, master: &str) -> Vec<u8> {
    let mut entries = Vec::new();
    let mut ids = String::new();
    let mut presentation_rels = String::new();
    let mut types = String::new();
    for n in 1..=slides {
        ids.push_str(&format!("<p:sldId id=\"{}\" r:id=\"s{n}\"/>", 255 + n));
        presentation_rels.push_str(&format!(
            "<Relationship Id=\"s{n}\" Type=\"{REL}slide\" Target=\"slides/slide{n}.xml\"/>"
        ));
        types.push_str(&format!(
            "<Override PartName=\"/ppt/slides/slide{n}.xml\" ContentType=\"{ML}slide+xml\"/>"
        ));
        entries.push(Entry::new(
            format!("ppt/slides/slide{n}.xml"),
            part("p:sld", slide),
        ));
        entries.push(Entry::new(
            format!("ppt/slides/_rels/slide{n}.xml.rels"),
            rels(&format!(
                "<Relationship Id=\"l\" Type=\"{REL}slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/>"
            )),
        ));
    }
    entries.push(Entry::new(
        "ppt/slideLayouts/slideLayout1.xml",
        part("p:sldLayout", layout),
    ));
    entries.push(Entry::new(
        "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
        rels(&format!(
            "<Relationship Id=\"m\" Type=\"{REL}slideMaster\" Target=\"../slideMasters/slideMaster1.xml\"/>"
        )),
    ));
    entries.push(Entry::new(
        "ppt/slideMasters/slideMaster1.xml",
        part("p:sldMaster", master),
    ));
    entries.push(Entry::new(
        "ppt/slideMasters/_rels/slideMaster1.xml.rels",
        rels(&format!(
            "<Relationship Id=\"t\" Type=\"{REL}theme\" Target=\"../theme/theme1.xml\"/>"
        )),
    ));
    entries.push(Entry::new(
        "ppt/theme/theme1.xml",
        part("a:theme", "<a:themeElements/>"),
    ));
    entries.push(Entry::new(
        "ppt/presentation.xml",
        part(
            "p:presentation",
            &format!("<p:sldIdLst>{ids}</p:sldIdLst><p:sldSz cx=\"9144000\" cy=\"6858000\"/>"),
        ),
    ));
    entries.push(Entry::new(
        "ppt/_rels/presentation.xml.rels",
        rels(&presentation_rels),
    ));
    entries.push(Entry::new(
        "[Content_Types].xml",
        format!(
            "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Override PartName=\"/ppt/presentation.xml\" ContentType=\"{ML}presentation.main+xml\"/>{types}\
             <Override PartName=\"/ppt/slideLayouts/slideLayout1.xml\" ContentType=\"{ML}slideLayout+xml\"/>\
             <Override PartName=\"/ppt/slideMasters/slideMaster1.xml\" ContentType=\"{ML}slideMaster+xml\"/>\
             <Override PartName=\"/ppt/theme/theme1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.theme+xml\"/></Types>"
        ),
    ));
    entries.push(Entry::new(
        "_rels/.rels",
        rels(&format!(
            "<Relationship Id=\"rId1\" Type=\"{REL}officeDocument\" Target=\"ppt/presentation.xml\"/>"
        )),
    ));
    lazy_office_zip::make(&entries).unwrap()
}

fn one(slide: &str) -> Vec<u8> {
    deck(1, slide, &tree(""), &tree(""))
}

fn shape(text: &str) -> String {
    format!(
        "<p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"S\"/><p:cNvSpPr txBox=\"1\"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"3000000\" cy=\"300000\"/></a:xfrm><a:prstGeom prst=\"rect\"/></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/>{text}</p:txBody></p:sp>"
    )
}

fn paragraphs(n: usize) -> String {
    "<a:p><a:r><a:t>x</a:t></a:r></a:p>".repeat(n)
}

fn run(data: &[u8]) -> Result<usize, Problem> {
    let start = Instant::now();
    let result = read_pptx(data)
        .and_then(|p| layout_presentation(&p, &fonts(), Budget::for_input(data.len())))
        .map(|l| l.pages.len())
        .map_err(|e| e.problem);
    assert!(
        start.elapsed() < Duration::from_secs(30),
        "took {:?}",
        start.elapsed()
    );
    result
}

#[test]
fn plain_deck_is_accepted() {
    assert_eq!(
        run(&deck(
            3,
            &tree(&shape(&paragraphs(2))),
            &tree(""),
            &tree("")
        )),
        Ok(3)
    );
}

#[test]
fn too_many_slides_are_refused() {
    let data = deck(1001, &tree(""), &tree(""), &tree(""));
    assert!(matches!(run(&data), Err(Problem::Unsupported)));
}

#[test]
fn shapes_past_the_limit_are_left_out() {
    let data = one(&tree(&shape("<a:p/>").repeat(5001)));
    assert_eq!(run(&data), Ok(1));
}

#[test]
fn paragraphs_past_the_limit_are_cut() {
    assert_eq!(run(&one(&tree(&shape(&paragraphs(5001))))), Ok(1));
}

#[test]
fn paragraphs_spread_over_shapes_are_capped_in_total() {
    // Each shape and each slide is under its own limit; the total is not.
    let slide = tree(&shape(&paragraphs(4000)).repeat(100));
    assert!(run(&one(&slide)).is_err());
}

#[test]
fn deep_groups_do_not_overflow_the_stack() {
    let depth = 5000;
    let mut slide = String::new();
    for _ in 0..depth {
        slide.push_str("<p:grpSp><p:nvGrpSpPr><p:cNvPr id=\"3\" name=\"G\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>");
    }
    slide.push_str(&shape("<a:p><a:r><a:t>deep</a:t></a:r></a:p>"));
    slide.push_str(&"</p:grpSp>".repeat(depth));
    let _ = run(&one(&tree(&slide)));
}

#[test]
fn oversized_table_is_left_out_before_it_is_allocated() {
    let columns = "<a:gridCol w=\"1000\"/>".repeat(4000);
    let row = format!(
        "<a:tr h=\"1000\">{}</a:tr>",
        "<a:tc><a:txBody><a:bodyPr/><a:p/></a:txBody></a:tc>".repeat(4000)
    );
    let slide = format!(
        "<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id=\"2\" name=\"T\"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"3000000\" cy=\"3000000\"/></p:xfrm><a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/table\"><a:tbl><a:tblGrid>{columns}</a:tblGrid>{row}</a:tbl></a:graphicData></a:graphic></p:graphicFrame>"
    );
    assert_eq!(run(&one(&tree(&slide))), Ok(1));
}

#[test]
fn master_shapes_repeated_on_every_slide_are_counted() {
    let master = tree(&shape(&paragraphs(1)).repeat(4000));
    let data = deck(1000, &tree(""), &tree(""), &master);
    assert!(run(&data).is_err());
}

#[test]
fn a_tiny_budget_ends_in_an_error() {
    let data = deck(2, &tree(&shape(&paragraphs(50))), &tree(""), &tree(""));
    let presentation = read_pptx(&data).unwrap();
    let small = Budget {
        work: 10,
        bytes: 1 << 10,
    };
    let result = layout_presentation(&presentation, &fonts(), small);
    assert!(result.is_err());
}

#[test]
fn text_that_is_not_a_presentation_is_refused() {
    assert!(run(b"not a package").is_err());
    let mut ole = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    ole.resize(600, 0);
    assert!(run(&ole).is_err());
}

#[test]
fn a_word_package_is_not_a_presentation() {
    let word = lazy_office_zip::make(&[
        Entry::new("word/document.xml", "<w:document/>"),
        Entry::new(
            "[Content_Types].xml",
            "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/></Types>",
        ),
    ])
    .unwrap();
    assert!(run(&word).is_err());
}

#[test]
fn whole_conversion_finishes_on_many_placeholders() {
    let ph = |i: usize| {
        format!(
            "<p:sp><p:nvSpPr><p:cNvPr id=\"{i}\" name=\"P\"/><p:cNvSpPr/><p:nvPr><p:ph type=\"body\" idx=\"{i}\"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>x</a:t></a:r></a:p></p:txBody></p:sp>"
        )
    };
    let shapes: String = (0..2000).map(ph).collect();
    let data = deck(1, &tree(&shapes), &tree(&shapes), &tree(&shapes));
    let fonts = fonts();
    let start = Instant::now();
    let _ = from_powerpoint(&data, &fonts);
    assert!(start.elapsed() < Duration::from_secs(30));
}
