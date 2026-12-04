// The cases of testdata/pdf/office/docx, written by the reference reader: what it makes of each package.
// Input format (also read by the reference tests):
//   > name                  starts a case
//   @document               the lines that follow are the inside of w:body
//   @styles, @numbering, @header, @footer, @theme   the inside of w:styles, w:numbering, w:hdr, w:ftr, a:theme
//   @part path              a whole part, written out
//   @bytes path             a binary part, written as hex digits on one line
//   @relationships          extra relationships of the main document
//   @settings               the inside of w:settings

mod common;

use std::collections::BTreeMap;

use common::*;
use lazy_office_zip::Entry;
use lazy_pdf_office::model::*;
use lazy_pdf_office::read_docx;

const NAMESPACES: &str = concat!(
    "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" ",
    "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" ",
    "xmlns:mc=\"http://schemas.openxmlformats.org/markup-compatibility/2006\" ",
    "xmlns:m=\"http://schemas.openxmlformats.org/officeDocument/2006/math\" ",
    "xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" ",
    "xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\" ",
    "xmlns:wps=\"http://schemas.microsoft.com/office/word/2010/wordprocessingShape\" ",
    "xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\" ",
    "xmlns:c=\"http://schemas.openxmlformats.org/drawingml/2006/chart\" ",
    "xmlns:v=\"urn:schemas-microsoft-com:vml\""
);
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/";
const MAIN: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.";

fn read_cases(input: &str) -> Vec<(String, Vec<u8>)> {
    let mut cases = Vec::new();
    let mut name: Option<String> = None;
    let mut parts: BTreeMap<String, String> = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in input.split('\n') {
        if let Some(rest) = line.strip_prefix("> ") {
            if let Some(n) = name.take() {
                cases.push((n, package(&parts)));
            }
            parts.clear();
            current = None;
            name = Some(rest.to_string());
        } else if let Some(rest) = line.strip_prefix('@') {
            current = Some(rest.to_string());
            parts.insert(rest.to_string(), String::new());
        } else if let Some(c) = &current
            && !line.starts_with("# ")
        {
            let text = parts.get_mut(c).unwrap();
            text.push_str(line);
            text.push('\n');
        }
    }
    if let Some(n) = name {
        cases.push((n, package(&parts)));
    }
    cases
}

pub fn package(parts: &BTreeMap<String, String>) -> Vec<u8> {
    let get = |key: &str| parts.get(key).cloned().unwrap_or_default();
    let mut entries: Vec<Entry> = Vec::new();
    let mut relationships = String::new();
    let mut types = String::new();
    let add = |entries: &mut Vec<Entry>, path: &str, xml: &str| entries.push(Entry::new(path, xml.as_bytes()));

    let mut wrapped = |entries: &mut Vec<Entry>, key: &str, path: &str, relation: &str, id: &str, root: &str, content: &str| {
        if !parts.contains_key(key) {
            return;
        }
        let xml = format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><{root} {NAMESPACES}>{}</{root}>", get(key));
        entries.push(Entry::new(path, xml.as_bytes()));
        relationships.push_str(&format!("<Relationship Id=\"{id}\" Type=\"{REL}{relation}\" Target=\"{}\"/>", &path[5..]));
        types.push_str(&format!("<Override PartName=\"/{path}\" ContentType=\"{content}\"/>"));
    };
    add(
        &mut entries,
        "word/document.xml",
        &format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><w:document {NAMESPACES}><w:body>{}</w:body></w:document>", get("document")),
    );
    wrapped(&mut entries, "styles", "word/styles.xml", "styles", "rIdS", "w:styles", &format!("{MAIN}styles+xml"));
    wrapped(&mut entries, "numbering", "word/numbering.xml", "numbering", "rIdN", "w:numbering", &format!("{MAIN}numbering+xml"));
    wrapped(&mut entries, "theme", "word/theme/theme1.xml", "theme", "rIdT", "a:theme", "application/vnd.openxmlformats-officedocument.theme+xml");
    wrapped(&mut entries, "header", "word/header1.xml", "header", "rIdH", "w:hdr", &format!("{MAIN}header+xml"));
    wrapped(&mut entries, "footer", "word/footer1.xml", "footer", "rIdF", "w:ftr", &format!("{MAIN}footer+xml"));
    wrapped(&mut entries, "settings", "word/settings.xml", "settings", "rIdG", "w:settings", &format!("{MAIN}settings+xml"));
    relationships.push_str(&get("relationships"));
    for (key, text) in parts {
        if let Some(path) = key.strip_prefix("part ") {
            entries.push(Entry::new(path, text.as_bytes()));
        } else if let Some(path) = key.strip_prefix("bytes ") {
            entries.push(Entry::new(path, from_hex(text.trim())));
        }
    }
    add(
        &mut entries,
        "[Content_Types].xml",
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
             <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
             <Default Extension=\"jpg\" ContentType=\"image/jpeg\"/><Default Extension=\"png\" ContentType=\"image/png\"/>\
             <Override PartName=\"/word/document.xml\" ContentType=\"{MAIN}document.main+xml\"/>{types}</Types>"
        ),
    );
    add(
        &mut entries,
        "_rels/.rels",
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
             <Relationship Id=\"rId1\" Type=\"{REL}officeDocument\" Target=\"word/document.xml\"/></Relationships>"
        ),
    );
    add(
        &mut entries,
        "word/_rels/document.xml.rels",
        &format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{relationships}</Relationships>"),
    );
    lazy_office_zip::make(&entries).unwrap()
}

fn align(a: Align) -> &'static str {
    match a {
        Align::Left => "left",
        Align::Center => "center",
        Align::Right => "right",
        Align::Justify => "justify",
    }
}

fn edge(b: Option<Border>) -> String {
    match b {
        None => "-".to_string(),
        Some(b) => format!("{}:{:06x}", num(b.width), b.color),
    }
}

fn dump(document: &Document) -> String {
    let mut o = String::new();
    for section in &document.sections {
        let g = &section.page;
        o.push_str(&format!(
            "section {} {} {} {} {} {} {} {}\n",
            num(g.width), num(g.height), num(g.top), num(g.right), num(g.bottom), num(g.left), num(g.header_distance), num(g.footer_distance)
        ));
        if section.title_page {
            o.push_str("titlepage\n");
        }
        if section.even_and_odd {
            o.push_str("evenandodd\n");
        }
        for (label, band) in [
            ("header", &section.header),
            ("footer", &section.footer),
            ("header-first", &section.first_header),
            ("footer-first", &section.first_footer),
            ("header-even", &section.even_header),
            ("footer-even", &section.even_footer),
        ] {
            for p in band.iter() {
                paragraph(&mut o, label, p);
            }
        }
        for block in &section.blocks {
            match block {
                Block::Paragraph(p) => paragraph(&mut o, "p", p),
                Block::Table(t) => table(&mut o, t),
                Block::PageBreak => o.push_str("pagebreak\n"),
            }
        }
    }
    for s in &document.skipped {
        o.push_str(&format!("skipped {} {}\n", s.kind, s.count));
    }
    o
}

fn table(o: &mut String, t: &Table) {
    let columns: Vec<String> = t.columns.iter().map(|&c| num(c)).collect();
    o.push_str(&format!(
        "table {} indent={} {}{}\n",
        columns.join(","),
        num(t.indent),
        align(t.align),
        if t.right_to_left { " rtl" } else { "" }
    ));
    for row in &t.rows {
        o.push_str("row");
        if row.header {
            o.push_str(" header");
        }
        if row.cant_split {
            o.push_str(" cantsplit");
        }
        if row.height > 0.0 {
            o.push_str(&format!(" height={}{}", num(row.height), if row.height_exact { " exact" } else { "" }));
        }
        o.push('\n');
        for c in &row.cells {
            let valign = match c.valign {
                VAlign::Top => "top",
                VAlign::Center => "center",
                VAlign::Bottom => "bottom",
            };
            o.push_str(&format!(
                "cell {} {} {} fill={} margin={},{},{},{} valign={}",
                c.column,
                c.span,
                c.row_span,
                c.fill.map_or("-".to_string(), |f| format!("{f:06x}")),
                num(c.margin_top),
                num(c.margin_right),
                num(c.margin_bottom),
                num(c.margin_left),
                valign
            ));
            o.push_str(&format!(" edges={},{},{},{}\n", edge(c.top), edge(c.right), edge(c.bottom), edge(c.left)));
            for p in &c.paragraphs {
                paragraph(o, "cp", p);
            }
        }
    }
}

fn paragraph(o: &mut String, band: &str, p: &Paragraph) {
    let rule = match p.rule {
        LineRule::Multiple => "multiple",
        LineRule::Exact => "exact",
        LineRule::AtLeast => "atleast",
    };
    o.push_str(&format!(
        "{band} {} {} {} {} {} {} {} {}",
        align(p.align), num(p.left), num(p.right), num(p.first_line), num(p.before), num(p.after), num(p.line_spacing), rule
    ));
    if p.keep_with_next {
        o.push_str(" keep");
    }
    if p.page_break_before {
        o.push_str(" break");
    }
    if let Some(tab) = p.label_tab {
        o.push_str(&format!(" labeltab={}", num(tab)));
    }
    if !p.widow_control {
        o.push_str(" nowidow");
    }
    if p.right_to_left {
        o.push_str(" rtl");
    }
    o.push('\n');
    for r in &p.runs {
        o.push_str(&format!("  run {} {} {:06x}", r.family.replace(' ', "_"), num(r.size), r.color));
        if r.bold {
            o.push_str(" b");
        }
        if r.italic {
            o.push_str(" i");
        }
        if r.underline {
            o.push_str(" u");
        }
        if r.strike {
            o.push_str(" s");
        }
        if r.rtl {
            o.push_str(" rtl");
        }
        if let Some(hl) = r.highlight {
            o.push_str(&format!(" hl={hl:06x}"));
        }
        if r.shift != 0.0 {
            o.push_str(&format!(" shift={}", num(r.shift)));
        }
        match r.field {
            Field::None => {}
            Field::PageNumber => o.push_str(" field=pagenumber"),
            Field::PageCount => o.push_str(" field=pagecount"),
        }
        if let Some(pic) = &r.picture {
            o.push_str(&format!(
                " picture={}x{} bytes={} crop={},{},{},{}",
                num(pic.width), num(pic.height), pic.data.len(), num(pic.crop_left), num(pic.crop_top), num(pic.crop_right), num(pic.crop_bottom)
            ));
        }
        o.push_str(&format!(" \"{}\"\n", escape(&r.text)));
    }
}

fn run_cases(input: &str, output: &str) {
    let mut out = String::new();
    for (name, package) in read_cases(&golden(input)) {
        out.push_str(&format!("> {name}\n"));
        let document = read_docx(&package).unwrap_or_else(|e| panic!("{name}: {e}"));
        out.push_str(&dump(&document));
    }
    assert_lines(&golden(output), &out);
}

#[test]
fn docx_cases() {
    run_cases("docx/docx-input.txt", "docx/docx-output.txt");
}

#[test]
fn table_cases() {
    run_cases("docx/tables-input.txt", "docx/tables-output.txt");
}

#[test]
fn picture_cases() {
    run_cases("docx/images-input.txt", "docx/images-output.txt");
}

// The pages the converter makes of each case, with the content streams, as the reference writes them.
fn run_converted(name: &str) {
    let fonts = fonts();
    let mut out = String::new();
    for (case, package) in read_cases(&golden(&format!("docx/{name}-input.txt"))) {
        out.push_str(&format!("> {case}\n"));
        let document = read_docx(&package).unwrap_or_else(|e| panic!("{case}: {e}"));
        let laid = lazy_pdf_office::layout(&document, &fonts, lazy_pdf_office::work_budget(package.len()))
            .unwrap_or_else(|e| panic!("{case}: {e}"));
        let mut contents = Vec::new();
        lazy_pdf_office::pdf::create(&laid, &fonts, Some(&mut contents)).unwrap_or_else(|e| panic!("{case}: {e}"));
        out.push_str(&dump_layout(&laid, &contents));
    }
    assert_lines(&golden(&format!("docx/convert-{name}-output.txt")), &out);
}

#[test]
fn converted_docx_cases() {
    run_converted("docx");
}

#[test]
fn converted_table_cases() {
    run_converted("tables");
}

#[test]
fn converted_picture_cases() {
    run_converted("images");
}
