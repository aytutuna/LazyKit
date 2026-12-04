// The cases of testdata/pdf/office/pptx, written by the reference converter: the pages it makes of each package, with
// the content streams. The input format is the one of the reference tests (PptxSpec):
//   > name                  starts a case
//   @presentation           the inside of the presentation element; without it a 720 x 540 pt slide and the usual
//                           default text style are used
//   @slide1, @slide2 ... [layout=N] [attribute=value ...]   the inside of a sld element
//   @layout1 ... [master=N] [attributes]   the inside of a sldLayout element
//   @master1 ... [attributes]   the inside of a sldMaster element
//   @theme                  the inside of the a:theme element
//   @rels part              extra relationships of a part (slide1, layout1, master1, presentation)
//   @part path              a whole part, written out
//   @bytes path             a binary part, as hex digits

mod common;

use common::*;
use lazy_office_zip::Entry;
use lazy_pdf_office::model::*;
use lazy_pdf_office::{Budget, layout_presentation, read_pptx};

const P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const ML: &str = "application/vnd.openxmlformats-officedocument.presentationml.";

const STANDARD_PRESENTATION: &str = concat!(
    "<p:sldSz cx=\"9144000\" cy=\"6858000\"/><p:defaultTextStyle><a:lvl1pPr marL=\"0\"><a:defRPr sz=\"1800\"><a:solidFill><a:schemeClr val=\"tx1\"/></a:solidFill><a:latin typeface=\"+mn-lt\"/></a:defRPr></a:lvl1pPr>",
    "<a:lvl2pPr marL=\"457200\"><a:defRPr sz=\"1800\"><a:solidFill><a:schemeClr val=\"tx1\"/></a:solidFill><a:latin typeface=\"+mn-lt\"/></a:defRPr></a:lvl2pPr></p:defaultTextStyle>"
);

const STANDARD_THEME: &str = concat!(
    "<a:themeElements><a:clrScheme name=\"Office\"><a:dk1><a:sysClr val=\"windowText\" lastClr=\"000000\"/></a:dk1><a:lt1><a:sysClr val=\"window\" lastClr=\"FFFFFF\"/></a:lt1>",
    "<a:dk2><a:srgbClr val=\"1F497D\"/></a:dk2><a:lt2><a:srgbClr val=\"EEECE1\"/></a:lt2><a:accent1><a:srgbClr val=\"4F81BD\"/></a:accent1><a:accent2><a:srgbClr val=\"C0504D\"/></a:accent2>",
    "<a:accent3><a:srgbClr val=\"9BBB59\"/></a:accent3><a:accent4><a:srgbClr val=\"8064A2\"/></a:accent4><a:accent5><a:srgbClr val=\"4BACC6\"/></a:accent5><a:accent6><a:srgbClr val=\"F79646\"/></a:accent6>",
    "<a:hlink><a:srgbClr val=\"0000FF\"/></a:hlink><a:folHlink><a:srgbClr val=\"800080\"/></a:folHlink></a:clrScheme>",
    "<a:fontScheme name=\"Office\"><a:majorFont><a:latin typeface=\"Cambria\"/></a:majorFont><a:minorFont><a:latin typeface=\"Calibri\"/></a:minorFont></a:fontScheme>",
    "<a:fmtScheme name=\"Office\"><a:bgFillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"><a:tint val=\"50000\"/></a:schemeClr></a:solidFill>",
    "<a:gradFill><a:gsLst><a:gs pos=\"0\"><a:schemeClr val=\"phClr\"><a:shade val=\"50000\"/></a:schemeClr></a:gs><a:gs pos=\"100000\"><a:schemeClr val=\"phClr\"/></a:gs></a:gsLst></a:gradFill></a:bgFillStyleLst></a:fmtScheme></a:themeElements>"
);

struct Part {
    kind: String,
    arguments: Vec<(String, String)>,
    text: String,
}

impl Part {
    fn new(words: &[&str]) -> Part {
        Part {
            kind: words[0].to_string(),
            arguments: words[1..]
                .iter()
                .map(|w| match w.split_once('=') {
                    Some((k, v)) => (k.to_string(), v.to_string()),
                    None => (w.to_string(), String::new()),
                })
                .collect(),
            text: String::new(),
        }
    }

    fn argument(&self, name: &str) -> Option<&str> {
        self.arguments
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    fn first_key(&self) -> &str {
        &self.arguments[0].0
    }
}

fn read_cases(input: &str) -> Vec<(String, Vec<u8>)> {
    let mut cases = Vec::new();
    let mut name: Option<String> = None;
    let mut parts: Vec<Part> = Vec::new();
    for line in input.split('\n') {
        if let Some(rest) = line.strip_prefix("> ") {
            if let Some(n) = name.take() {
                cases.push((n, package(&parts)));
            }
            parts.clear();
            name = Some(rest.to_string());
        } else if let Some(rest) = line.strip_prefix('@') {
            let words: Vec<&str> = rest.split(' ').filter(|w| !w.is_empty()).collect();
            parts.push(Part::new(&words));
        } else if let Some(last) = parts.last_mut()
            && !line.starts_with("# ")
        {
            last.text.push_str(line);
            last.text.push('\n');
        }
    }
    if let Some(n) = name {
        cases.push((n, package(&parts)));
    }
    cases
}

fn wrapped(root: &str, attributes: &str, inside: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><{root} xmlns:p=\"{P}\" xmlns:a=\"{A}\" xmlns:r=\"{R}\"{attributes}>{inside}</{root}>"
    )
}

fn attributes(part: &Part) -> String {
    part.arguments
        .iter()
        .filter(|(k, _)| !matches!(k.as_str(), "layout" | "master" | "theme"))
        .map(|(k, v)| format!(" {k}=\"{v}\""))
        .collect()
}

fn package(parts: &[Part]) -> Vec<u8> {
    let mut entries: Vec<Entry> = Vec::new();
    let mut types = String::new();
    let extra = |key: &str| {
        parts
            .iter()
            .find(|p| p.kind == "rels" && p.first_key() == key)
            .map(|p| p.text.clone())
            .unwrap_or_default()
    };
    let rel = format!("{R}/");
    let add = |entries: &mut Vec<Entry>, path: &str, xml: &str| {
        entries.push(Entry::new(path, xml.as_bytes()))
    };
    let rels = |entries: &mut Vec<Entry>, path: &str, key: &str, list: &str| {
        let slash = path.rfind('/').unwrap();
        let (folder, file) = (&path[..slash], &path[slash + 1..]);
        entries.push(Entry::new(
            format!("{folder}/_rels/{file}.rels"),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{list}{}</Relationships>",
                extra(key)
            ),
        ));
    };

    let mut slides: Vec<&Part> = parts
        .iter()
        .filter(|p| p.kind.starts_with("slide"))
        .collect();
    slides.sort_by_key(|p| p.kind[5..].parse::<i32>().unwrap());
    let mut layouts: Vec<&Part> = parts
        .iter()
        .filter(|p| p.kind.starts_with("layout"))
        .collect();
    let mut masters: Vec<&Part> = parts
        .iter()
        .filter(|p| p.kind.starts_with("master"))
        .collect();
    let default_layout = Part::new(&["layout1"]);
    let default_master = Part::new(&["master1"]);
    if layouts.iter().all(|l| l.kind != "layout1") {
        layouts.push(&default_layout);
    }
    if masters.iter().all(|m| m.kind != "master1") {
        masters.push(&default_master);
    }
    let theme = parts.iter().find(|p| p.kind == "theme");
    let presentation = parts.iter().find(|p| p.kind == "presentation");

    let mut ids = String::new();
    let mut presentation_rels = String::new();
    for (i, slide) in slides.iter().enumerate() {
        let n = &slide.kind[5..];
        ids.push_str(&format!("<p:sldId id=\"{}\" r:id=\"rIdS{n}\"/>", 256 + i));
        presentation_rels.push_str(&format!(
            "<Relationship Id=\"rIdS{n}\" Type=\"{rel}slide\" Target=\"slides/slide{n}.xml\"/>"
        ));
        let path = format!("ppt/slides/slide{n}.xml");
        add(
            &mut entries,
            &path,
            &wrapped("p:sld", &attributes(slide), &slide.text),
        );
        rels(
            &mut entries,
            &path,
            &slide.kind,
            &format!(
                "<Relationship Id=\"rIdL\" Type=\"{rel}slideLayout\" Target=\"../slideLayouts/slideLayout{}.xml\"/>",
                slide.argument("layout").unwrap_or("1")
            ),
        );
        types.push_str(&format!(
            "<Override PartName=\"/ppt/slides/slide{n}.xml\" ContentType=\"{ML}slide+xml\"/>"
        ));
    }
    for layout in &layouts {
        let n = &layout.kind[6..];
        let path = format!("ppt/slideLayouts/slideLayout{n}.xml");
        let inside = if layout.text.is_empty() {
            "<p:cSld><p:spTree/></p:cSld>"
        } else {
            &layout.text
        };
        add(
            &mut entries,
            &path,
            &wrapped("p:sldLayout", &attributes(layout), inside),
        );
        rels(
            &mut entries,
            &path,
            &layout.kind,
            &format!(
                "<Relationship Id=\"rIdM\" Type=\"{rel}slideMaster\" Target=\"../slideMasters/slideMaster{}.xml\"/>",
                layout.argument("master").unwrap_or("1")
            ),
        );
        types.push_str(&format!(
            "<Override PartName=\"/{path}\" ContentType=\"{ML}slideLayout+xml\"/>"
        ));
    }
    for master in &masters {
        let n = &master.kind[6..];
        let path = format!("ppt/slideMasters/slideMaster{n}.xml");
        let inside = if master.text.is_empty() {
            "<p:cSld><p:spTree/></p:cSld>"
        } else {
            &master.text
        };
        add(
            &mut entries,
            &path,
            &wrapped("p:sldMaster", &attributes(master), inside),
        );
        rels(
            &mut entries,
            &path,
            &master.kind,
            &format!(
                "<Relationship Id=\"rIdT\" Type=\"{rel}theme\" Target=\"../theme/theme1.xml\"/>"
            ),
        );
        types.push_str(&format!(
            "<Override PartName=\"/{path}\" ContentType=\"{ML}slideMaster+xml\"/>"
        ));
    }
    let theme_inside = match theme {
        Some(t) if !t.text.trim().is_empty() => t.text.as_str(),
        _ => STANDARD_THEME,
    };
    add(
        &mut entries,
        "ppt/theme/theme1.xml",
        &wrapped("a:theme", "", theme_inside),
    );
    types.push_str("<Override PartName=\"/ppt/theme/theme1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.theme+xml\"/>");
    for part in parts.iter().filter(|p| p.kind == "part") {
        add(
            &mut entries,
            part.first_key(),
            part.text.trim_end_matches('\n'),
        );
    }
    for part in parts.iter().filter(|p| p.kind == "bytes") {
        entries.push(Entry::new(part.first_key(), from_hex(&part.text)));
    }

    let presentation_inside = match presentation {
        Some(p) if !p.text.trim().is_empty() => p.text.as_str(),
        _ => STANDARD_PRESENTATION,
    };
    add(
        &mut entries,
        "ppt/presentation.xml",
        &wrapped(
            "p:presentation",
            &presentation.map(attributes).unwrap_or_default(),
            &format!("<p:sldIdLst>{ids}</p:sldIdLst>{presentation_inside}"),
        ),
    );
    rels(
        &mut entries,
        "ppt/presentation.xml",
        "presentation",
        &presentation_rels,
    );
    add(
        &mut entries,
        "[Content_Types].xml",
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/ppt/presentation.xml\" ContentType=\"{ML}presentation.main+xml\"/>{types}</Types>"
        ),
    );
    add(
        &mut entries,
        "_rels/.rels",
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"{rel}officeDocument\" Target=\"ppt/presentation.xml\"/></Relationships>"
        ),
    );
    lazy_office_zip::make(&entries).unwrap()
}

fn dump(layout: &Layout, contents: &[Vec<u8>]) -> String {
    let mut out = String::new();
    for (i, page) in layout.pages.iter().enumerate() {
        out.push_str(&format!(
            "page {} {} {}\n",
            i + 1,
            num(page.width),
            num(page.height)
        ));
        for b in &page.boxes {
            match b {
                PlacedBox::Text(t) => {
                    let style = match (t.bold, t.italic) {
                        (true, true) => "Bold, Italic",
                        (true, false) => "Bold",
                        (false, true) => "Italic",
                        _ => "Regular",
                    };
                    out.push_str(&format!(
                        "text {} {} {}/{} {} {:06x} +{}{} \"{}\"\n",
                        num(t.x),
                        num(t.baseline),
                        t.family,
                        style,
                        num(t.size),
                        t.color,
                        num(t.space_extra),
                        if t.rtl { " rtl" } else { "" },
                        escape(&t.text)
                    ));
                }
                PlacedBox::Rect(r) => out.push_str(&format!(
                    "rect {} {} {} {} {:06x}\n",
                    num(r.x),
                    num(r.y),
                    num(r.width),
                    num(r.height),
                    r.color
                )),
                PlacedBox::Image(m) => out.push_str(&format!(
                    "image {} {} {} {} {} crop {} {} {} {}{}{}\n",
                    num(m.x),
                    num(m.y),
                    num(m.width),
                    num(m.height),
                    m.source.data.len(),
                    num(m.source.crop_left),
                    num(m.source.crop_top),
                    num(m.source.crop_right),
                    num(m.source.crop_bottom),
                    if m.rotation != 0.0 {
                        format!(" rot {}", num(m.rotation))
                    } else {
                        String::new()
                    },
                    if m.flip_h { " flip" } else { "" }
                )),
                PlacedBox::Path(p) => {
                    let fill = p.fill.map_or("-".to_string(), |f| format!("{f:06x}"));
                    let stroke = p.stroke.as_ref().map_or("-".to_string(), |s| {
                        let dash = if s.dash.is_empty() {
                            "-".to_string()
                        } else {
                            s.dash.iter().map(|d| num(*d)).collect::<Vec<_>>().join(",")
                        };
                        format!("{} {:06x} {}", num(s.width), s.color, dash)
                    });
                    out.push_str(&format!("path {fill} {stroke}"));
                    for c in &p.commands {
                        match *c {
                            PathCommand::Move(x, y) => {
                                out.push_str(&format!(" M {} {}", num(x), num(y)))
                            }
                            PathCommand::Line(x, y) => {
                                out.push_str(&format!(" L {} {}", num(x), num(y)))
                            }
                            PathCommand::Curve {
                                x1,
                                y1,
                                x2,
                                y2,
                                x,
                                y,
                            } => out.push_str(&format!(
                                " C {} {} {} {} {} {}",
                                num(x1),
                                num(y1),
                                num(x2),
                                num(y2),
                                num(x),
                                num(y)
                            )),
                            PathCommand::Close => out.push_str(" Z"),
                        }
                    }
                    out.push('\n');
                }
            }
        }
        let stream: String = contents[i].iter().map(|&b| b as char).collect();
        for line in stream.trim_end_matches('\n').split('\n') {
            out.push_str(&format!("| {line}\n"));
        }
    }
    for s in &layout.skipped {
        out.push_str(&format!("skipped {} {}\n", s.kind, s.count));
    }
    if !layout.missing.is_empty() {
        let list: Vec<String> = layout.missing.iter().map(|c| format!("{c:x}")).collect();
        out.push_str(&format!("missing {}\n", list.join(" ")));
    }
    out
}

fn run_converted(name: &str) {
    let fonts = if name == "rtl" {
        script_fonts()
    } else {
        fonts()
    };
    let mut out = String::new();
    for (case, package) in read_cases(&golden(&format!("pptx/{name}-input.txt"))) {
        out.push_str(&format!("> {case}\n"));
        let presentation = read_pptx(&package).unwrap_or_else(|e| panic!("{case}: {e}"));
        let laid = layout_presentation(&presentation, &fonts, Budget::for_input(package.len()))
            .unwrap_or_else(|e| panic!("{case}: {e}"));
        let mut contents = Vec::new();
        lazy_pdf_office::pdf::create(&laid, &fonts, Some(&mut contents))
            .unwrap_or_else(|e| panic!("{case}: {e}"));
        out.push_str(&dump(&laid, &contents));
    }
    assert_lines(&golden(&format!("pptx/convert-{name}-output.txt")), &out);
}

#[test]
fn converted_slide_cases() {
    run_converted("pptx");
}

#[test]
fn converted_shape_cases() {
    run_converted("shapes");
}

#[test]
fn converted_right_to_left_cases() {
    run_converted("rtl");
}
