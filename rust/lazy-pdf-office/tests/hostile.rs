// Files made to use up memory or time: each must be refused or finished quickly, not run away.

mod common;

use std::time::{Duration, Instant};

use common::fonts;
use lazy_office_zip::Entry;
use lazy_pdf_office::{Budget, Problem, layout, read_docx};

fn package(document: &str) -> Vec<u8> {
    let ns = "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"";
    let xml =
        format!("<?xml version=\"1.0\"?><w:document {ns}><w:body>{document}</w:body></w:document>");
    package_of(vec![
        Entry::new("word/document.xml", xml.into_bytes()),
        Entry::new(
            "[Content_Types].xml",
            "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
             <Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/></Types>",
        ),
        Entry::new(
            "_rels/.rels",
            "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
             <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/></Relationships>",
        ),
    ])
}

fn package_of(entries: Vec<Entry>) -> Vec<u8> {
    lazy_office_zip::make(&entries).unwrap()
}

fn refused(data: &[u8]) -> Problem {
    let start = Instant::now();
    let error = match read_docx(data) {
        Err(e) => e,
        Ok(document) => layout(&document, &fonts(), Budget::for_input(data.len()))
            .expect_err("the file was accepted"),
    };
    assert!(
        start.elapsed() < Duration::from_secs(30),
        "took {:?}",
        start.elapsed()
    );
    error.problem
}

// A package whose entries are deflated, which the stored-only writer cannot make.
fn deflated(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut directory = Vec::new();
    for (name, data) in entries {
        let zlib = lazy_pdf_filters::encode::flate(data, 6);
        let packed = &zlib[2..zlib.len() - 4];
        let crc = lazy_office_zip::crc32(data);
        let offset = out.len() as u32;
        for (target, central) in [(&mut out, false), (&mut directory, true)] {
            target.extend(if central {
                [0x50, 0x4B, 1, 2]
            } else {
                [0x50, 0x4B, 3, 4]
            });
            if central {
                target.extend(20u16.to_le_bytes());
            }
            target.extend(20u16.to_le_bytes());
            target.extend(0u16.to_le_bytes());
            target.extend(8u16.to_le_bytes());
            target.extend(0u16.to_le_bytes());
            target.extend(0x21u16.to_le_bytes());
            target.extend(crc.to_le_bytes());
            target.extend((packed.len() as u32).to_le_bytes());
            target.extend((data.len() as u32).to_le_bytes());
            target.extend((name.len() as u16).to_le_bytes());
            target.extend(0u16.to_le_bytes());
            if central {
                target.extend([0u8; 10]);
                target.extend(offset.to_le_bytes());
            }
            target.extend(name.as_bytes());
            if !central {
                target.extend(packed);
            }
        }
    }
    let at = out.len() as u32;
    out.extend(&directory);
    out.extend([0x50, 0x4B, 5, 6, 0, 0, 0, 0]);
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend((directory.len() as u32).to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

#[test]
fn a_part_that_inflates_far_past_its_size_is_refused() {
    let xml = format!(
        "<?xml version=\"1.0\"?><w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body><w:p/>{}</w:body></w:document>",
        " ".repeat(24 << 20)
    );
    let data = deflated(&[
        ("word/document.xml", xml.into_bytes()),
        (
            "[Content_Types].xml",
            b"<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"/>"
                .to_vec(),
        ),
    ]);
    assert!(data.len() < 100_000);
    assert_eq!(refused(&data), Problem::Unsupported);
}

#[test]
fn a_deflated_package_that_is_not_a_bomb_is_read() {
    let xml = "<?xml version=\"1.0\"?><w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body><w:p><w:r><w:t>hi</w:t></w:r></w:p></w:body></w:document>";
    let data = deflated(&[
        ("word/document.xml", xml.as_bytes().to_vec()),
        (
            "[Content_Types].xml",
            b"<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/></Types>".to_vec(),
        ),
        (
            "_rels/.rels",
            b"<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/></Relationships>".to_vec(),
        ),
    ]);
    let document = read_docx(&data).unwrap();
    assert_eq!(document.sections.len(), 1);
}

#[test]
fn too_many_entries_are_refused() {
    let entries = (0..20_001)
        .map(|i| Entry::new(format!("p/{i}.xml"), vec![b'x']))
        .collect();
    assert_eq!(refused(&package_of(entries)), Problem::Unsupported);
}

#[test]
fn deeply_nested_elements_are_refused() {
    let nested = "<w:sdt><w:sdtContent>".repeat(100) + &"</w:sdtContent></w:sdt>".repeat(100);
    assert_eq!(refused(&package(&nested)), Problem::Unsupported);
}

#[test]
fn too_many_elements_are_refused() {
    let many = "<w:p/>".repeat(1_100_000);
    assert_eq!(refused(&package(&many)), Problem::Unsupported);
}

#[test]
fn a_doctype_is_refused() {
    let data = package("<w:p/>");
    let text = String::from_utf8_lossy(&data).to_string();
    assert!(!text.is_empty());
    let xml = "<?xml version=\"1.0\"?><!DOCTYPE d [<!ENTITY a \"aaaa\">]><w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body>&a;</w:body></w:document>";
    let entries = vec![
        Entry::new("word/document.xml", xml),
        Entry::new(
            "[Content_Types].xml",
            "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/></Types>",
        ),
        Entry::new(
            "_rels/.rels",
            "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/></Relationships>",
        ),
    ];
    assert_eq!(refused(&package_of(entries)), Problem::Unsupported);
}

#[test]
fn more_pages_than_the_limit_are_refused() {
    let breaks = "<w:p><w:r><w:br w:type=\"page\"/><w:t>x</w:t></w:r></w:p>".repeat(10_100);
    assert_eq!(refused(&package(&breaks)), Problem::Unsupported);
}

#[test]
fn layout_stops_when_its_work_runs_out() {
    let words = "<w:p><w:r><w:t>one two three four five six seven eight nine ten</w:t></w:r></w:p>"
        .repeat(2000);
    let data = package(&words);
    let document = read_docx(&data).unwrap();
    let error = layout(
        &document,
        &fonts(),
        Budget {
            work: 5_000,
            ..Budget::for_input(data.len())
        },
    )
    .expect_err("the layout finished");
    assert_eq!(error.problem, Problem::Unsupported);
    assert!(layout(&document, &fonts(), Budget::for_input(data.len())).is_ok());
}
