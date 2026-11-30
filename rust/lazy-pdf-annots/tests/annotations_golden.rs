// The annotations golden of the reference engines (testdata/pdf/annotations): one line of input is "<op> <words>", the
// output the lines the reference wrote for it. Ops that need more of the engine are in `PENDING` and skipped.

mod common;

use common::{blocks, golden, show, unescape};
use lazy_pdf_annots::annotation::{AnnotationType, LineEnding};
use lazy_pdf_annots::default_appearance as da;
use lazy_pdf_annots::pdf_date::PdfDate;
use lazy_pdf_annots::rich::{self, TextFormat};
use lazy_pdf_annots::text_box::Fonts;
use lazy_pdf_annots::writer::{self, FreeTextStyle, Info, Style};
use lazy_pdf_annots::{flatten, layers};
use lazy_pdf_syntax::{Document, Number, Object};

const PENDING: [&str; 7] = [
    "edit", "comments", "fdf", "export", "xfdf", "attach", "facts",
];

// The appearances that need file specifications.
const PENDING_AP: [&str; 1] = ["attachments"];

fn n(value: Option<f64>) -> String {
    value.map_or("-".into(), |v| Number::from_f64(v).text().to_string())
}

fn numbers(values: Option<&[f64]>) -> String {
    values.map_or("-".into(), |v| {
        format!(
            "[{}]",
            v.iter()
                .map(|x| Number::from_f64(*x).text().to_string())
                .collect::<Vec<_>>()
                .join(",")
        )
    })
}

fn py(b: bool) -> &'static str {
    if b { "True" } else { "False" }
}

fn format_lines(f: &TextFormat) -> Vec<String> {
    vec![
        format!(
            "format {}|{}|{}|{}|{}|{}",
            show(&f.family),
            n(Some(f.size)),
            py(f.bold),
            py(f.italic),
            py(f.underline),
            numbers(Some(&f.color))
        ),
        format!("build {}", show(&da::build(f))),
        format!("style {}", show(&da::build_style(f, 1))),
    ]
}

fn utf8(rest: &str) -> String {
    String::from_utf8_lossy(&unescape(rest)).into_owned()
}

fn latin(rest: &str) -> String {
    unescape(rest).iter().map(|&b| b as char).collect()
}

fn blank() -> Document {
    let mut pdf = common::pdf::TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R >>");
    Document::open(pdf.finish(), Box::new(lazy_pdf_fonts::StandardFilters)).unwrap()
}

fn info() -> Info {
    Info {
        author: Some("Ay\u{15f}e".into()),
        contents: Some("check this".into()),
        subject: Some("Review".into()),
        date: Some(PdfDate {
            year: 2026,
            month: 3,
            day: 4,
            hour: 10,
            minute: 0,
            second: 0,
            offset_minutes: 0,
        }),
        flags: None,
    }
}

fn quad(l: f64, b: f64, r: f64, t: f64) -> [f64; 8] {
    [l, t, r, t, l, b, r, b]
}

fn dump(doc: &mut Document, from: u32) -> Vec<String> {
    dump_with(doc, from, true)
}

fn dump_raw(doc: &mut Document, from: u32) -> Vec<String> {
    dump_with(doc, from, false)
}

fn dump_with(doc: &mut Document, from: u32, hide_names: bool) -> Vec<String> {
    let mut out = Vec::new();
    for number in doc.object_numbers().into_iter().filter(|n| *n >= from) {
        let value = doc.get(number);
        let text = match value.as_deref() {
            Some(Object::Stream(s)) => {
                let data = doc.stream_data(s).unwrap();
                let latin: String = data.iter().map(|&b| b as char).collect();
                format!("stream {} | {}", Object::Stream(s.clone()), show(&latin))
            }
            None => "null".to_string(),
            Some(Object::Dict(d)) => {
                let mut copy = d.clone();
                if hide_names && copy.contains_key("NM") && copy.contains_key("Subtype") {
                    copy.insert(
                        "NM",
                        Object::String(lazy_pdf_annots::pdf_text::to_object("nm")),
                    );
                }
                Object::Dict(copy).to_string()
            }
            Some(other) => other.to_string(),
        };
        out.push(format!("{number}: {text}"));
    }
    out
}

// A page with the appearances of every kind, written by hand so that nothing in it is random.
fn appearances(rotate: &str) -> Document {
    let mut pdf = common::pdf::TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        &format!("<</Type /Page /Parent 2 0 R /Annots [40 0 R 41 0 R 42 0 R 43 0 R 44 0 R 45 0 R 46 0 R 47 0 R 48 0 R 49 0 R] /Contents 4 0 R {rotate}>>"),
    );
    pdf.stream(
        4,
        "",
        b"0.5 0 0 0.5 0 0 cm 1 0 0 rg q BT /F1 20 Tf 100 100 Td (Page) Tj ET",
    );
    pdf.stream(30, "/Subtype /Form /BBox [0 0 50 50]", b"0 0 50 50 re f");
    pdf.stream(
        31,
        "/Subtype /Form /BBox [0 0 10 20] /Matrix [0 1 -1 0 0 0]",
        b"0 0 10 20 re f",
    );
    pdf.stream(32, "/BBox [0 0 20 20]", b"0 0 20 20 re f");
    pdf.obj(
        40,
        "<</Subtype /Square /Rect [10 10 60 60] /NM (a) /AP <</N 30 0 R>>>>",
    );
    pdf.obj(
        41,
        "<</Subtype /Stamp /Rect [100 100 300 150] /NM (b) /AP <</N 31 0 R>> /F 4>>",
    );
    pdf.obj(
        42,
        "<</Subtype /Text /Rect [200 200 220 220] /NM (c) /AP <</N 32 0 R>> /F 20 /Popup 43 0 R>>",
    );
    pdf.obj(
        43,
        "<</Subtype /Popup /Rect [230 200 330 300] /Parent 42 0 R>>",
    );
    pdf.obj(
        44,
        "<</Subtype /Text /Rect [200 200 220 220] /IRT 42 0 R /NM (d) /AP <</N 32 0 R>>>>",
    );
    pdf.obj(
        45,
        "<</Subtype /Widget /Rect [300 300 320 320] /AS /On /AP <</N <</On 32 0 R /Off 30 0 R>>>>>>",
    );
    pdf.obj(46, "<</Subtype /Link /Rect [0 0 5 5] /AP <</N 30 0 R>>>>");
    pdf.obj(
        47,
        "<</Subtype /Square /Rect [0 0 50 50] /F 2 /AP <</N 30 0 R>>>>",
    );
    pdf.obj(48, "<</Subtype /Square /Rect [0 0 50 50]>>");
    pdf.obj(
        49,
        "<</Subtype /Square /Rect [70 70 90 90] /AP <</N 30 0 R>> /OC 50 0 R>>",
    );
    pdf.obj(50, "<</Type /OCG /Name (hidden)>>");
    Document::open(pdf.finish(), Box::new(lazy_pdf_fonts::StandardFilters)).unwrap()
}

fn flatten(rest: &str) -> Vec<String> {
    let mut doc = appearances(if rest == "rotated" { "/Rotate 90" } else { "" });
    let page = doc.pages()[0].clone();
    let only = |kinds: &[AnnotationType]| {
        let kinds: Vec<AnnotationType> = kinds.to_vec();
        move |a: &lazy_pdf_annots::annotation::Annotation| kinds.contains(&a.kind)
    };
    let count = match rest {
        "widgets" => flatten::flatten(&mut doc, &page, &only(&[AnnotationType::Widget])),
        "links" => flatten::flatten(
            &mut doc,
            &page,
            &only(&[AnnotationType::Link, AnnotationType::Square]),
        ),
        _ => flatten::flatten_all(&mut doc, None),
    };
    let mut lines = vec![format!("count {count}")];
    lines.extend(dump_raw(&mut doc, 3));
    lines
}

fn layer_order(nodes: &[layers::LayerNode]) -> Vec<String> {
    nodes
        .iter()
        .map(|n| {
            let mut text = String::new();
            if let Some(label) = &n.label {
                text.push_str(&format!("'{}'", show(label)));
            }
            if let Some(layer) = &n.layer {
                text.push_str(&show(&layer.name));
            }
            if !n.children.is_empty() {
                text.push_str(&format!("({})", layer_order(&n.children).join(",")));
            }
            text
        })
        .collect()
}

fn layers() -> Vec<String> {
    let mut pdf = common::pdf::TestPdf::new();
    pdf.obj(
        1,
        "<</Type /Catalog /Pages 2 0 R /OCProperties <</OCGs [30 0 R 31 0 R 32 0 R 33 0 R] /D <</BaseState /OFF /ON [30 0 R] /Locked [32 0 R] /RBGroups [[30 0 R 31 0 R 33 0 R]] /Order [30 0 R (Group) [31 0 R 32 0 R]]>>>>>>",
    );
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 200 300]>>",
    );
    for page in 3..=5 {
        pdf.obj(page, "<</Type /Page /Parent 2 0 R >>");
    }
    pdf.obj(30, "<</Type /OCG /Name (Background) /Intent /View>>");
    pdf.obj(
        31,
        "<</Type /OCG /Name <FEFF0416> /Intent [/Design /View]>>",
    );
    pdf.obj(32, "<</Type /OCG>>");
    pdf.obj(33, "<</Type /OCG /Name (Extra)>>");
    let mut doc = Document::open(pdf.finish(), Box::new(lazy_pdf_fonts::StandardFilters)).unwrap();
    let mut results = Vec::new();
    let report = |doc: &mut Document, title: &str, results: &mut Vec<String>| {
        let set = layers::read(doc);
        let rows: Vec<String> = set
            .layers
            .iter()
            .map(|l| {
                format!(
                    "{}:{}:{}:{}",
                    show(&l.name),
                    if l.is_on { "on" } else { "off" },
                    if l.locked { "locked" } else { "-" },
                    l.intent.as_deref().unwrap_or("-")
                )
            })
            .collect();
        results.push(format!("{title} {}", rows.join(",")));
        results.push(format!("order {}", layer_order(&set.order).join(",")));
    };
    let set = |doc: &mut Document, number: u32, on: bool, results: &mut Vec<String>| {
        let done = layers::set_visible(
            doc,
            lazy_pdf_syntax::Ref {
                number,
                generation: 0,
            },
            on,
        );
        results.push(format!("set {}", py(done)));
    };
    report(&mut doc, "read", &mut results);
    set(&mut doc, 31, true, &mut results);
    report(&mut doc, "31 on", &mut results);
    set(&mut doc, 30, true, &mut results);
    report(&mut doc, "30 on", &mut results);
    set(&mut doc, 33, false, &mut results);
    report(&mut doc, "33 off", &mut results);
    set(&mut doc, 99, false, &mut results);
    let catalog = doc.catalog().unwrap().as_dict().unwrap().clone();
    let properties = lazy_pdf_annots::util::dict(&mut doc, &catalog, "OCProperties").unwrap();
    results.push(Object::Dict(properties).to_string());
    results
}

fn styled(f: impl FnOnce(&mut Style)) -> Style {
    let mut s = Style::default();
    f(&mut s);
    s
}

fn ap(name: &str) -> Option<Vec<String>> {
    let mut doc = blank();
    let pages = doc.pages();
    let page = &pages[0];
    let quads = [
        quad(100.0, 500.0, 300.0, 514.0),
        quad(100.0, 480.0, 200.0, 494.0),
    ];
    let points = [
        (100.0, 600.0),
        (150.0, 650.0),
        (200.0, 600.0),
        (250.0, 650.0),
    ];
    let r = lazy_pdf_syntax::Rect::new;
    let none = LineEnding::None;
    let mut fonts = Fonts::new(None);
    let result = match name {
        "highlight" => writer::add_text_markup(
            &mut doc,
            page,
            AnnotationType::Highlight,
            &quads,
            Some(&info()),
            Some(&styled(|s| s.opacity = 0.5)),
        ),
        "underline" => writer::add_text_markup(
            &mut doc,
            page,
            AnnotationType::Underline,
            &quads,
            Some(&info()),
            Some(&styled(|s| s.color = Some(vec![0.0, 0.5, 1.0]))),
        ),
        "strikeout" => writer::add_text_markup(
            &mut doc,
            page,
            AnnotationType::StrikeOut,
            &quads,
            Some(&info()),
            None,
        ),
        "squiggly" => writer::add_text_markup(
            &mut doc,
            page,
            AnnotationType::Squiggly,
            &quads,
            Some(&info()),
            None,
        ),
        "square" => writer::add_square(
            &mut doc,
            page,
            r(100.0, 600.0, 200.0, 650.0),
            Some(&styled(|s| {
                s.color = Some(vec![0.0, 0.0, 1.0]);
                s.width = 4.0;
                s.fill = Some(vec![1.0, 1.0, 0.0]);
            })),
            Some(&info()),
        ),
        "square-dash" => writer::add_square(
            &mut doc,
            page,
            r(100.0, 600.0, 200.0, 650.0),
            Some(&styled(|s| {
                s.dash = Some(vec![4.0, 2.0]);
                s.opacity = 0.5;
            })),
            None,
        ),
        "square-cloud" => writer::add_square(
            &mut doc,
            page,
            r(100.0, 600.0, 260.0, 700.0),
            Some(&styled(|s| s.cloud = 2)),
            None,
        ),
        "circle" => writer::add_circle(
            &mut doc,
            page,
            r(100.0, 600.0, 160.0, 660.0),
            Some(&styled(|s| {
                s.color = Some(vec![1.0, 0.0, 0.0]);
                s.width = 2.0;
                s.fill = Some(vec![0.0, 1.0, 0.0]);
            })),
            None,
        ),
        "circle-cloud" => writer::add_circle(
            &mut doc,
            page,
            r(100.0, 600.0, 260.0, 700.0),
            Some(&styled(|s| s.cloud = 1)),
            None,
        ),
        "line" => writer::add_line(
            &mut doc,
            page,
            (100.0, 600.0),
            (300.0, 650.0),
            Some(&styled(|s| s.width = 2.0)),
            Some(&info()),
            none,
            none,
        ),
        "endings" => {
            let mut last = Ok(0);
            for ending in [
                LineEnding::Square,
                LineEnding::Circle,
                LineEnding::Diamond,
                LineEnding::OpenArrow,
                LineEnding::ClosedArrow,
                LineEnding::Butt,
                LineEnding::ROpenArrow,
                LineEnding::RClosedArrow,
                LineEnding::Slash,
            ] {
                last = writer::add_line(
                    &mut doc,
                    page,
                    (100.0, 600.0),
                    (300.0, 650.0),
                    Some(&styled(|s| {
                        s.color = Some(vec![1.0, 0.0, 0.0]);
                        s.width = 2.0;
                        s.fill = Some(vec![0.0, 1.0, 0.0]);
                    })),
                    None,
                    ending,
                    ending,
                );
            }
            last
        }
        "arrow" => writer::add_arrow(
            &mut doc,
            page,
            (100.0, 600.0),
            (300.0, 600.0),
            Some(&styled(|s| s.width = 2.0)),
            None,
        ),
        "polyline" => writer::add_poly_line(
            &mut doc,
            page,
            &points,
            Some(&styled(|s| s.color = Some(vec![0.0, 0.0, 1.0]))),
            Some(&info()),
            none,
            LineEnding::ClosedArrow,
        ),
        "polygon" => writer::add_polygon(
            &mut doc,
            page,
            &points,
            Some(&styled(|s| {
                s.color = Some(vec![0.0, 0.0, 1.0]);
                s.fill = Some(vec![1.0, 0.8, 0.8]);
            })),
            None,
        ),
        "cloud" => writer::add_cloud(
            &mut doc,
            page,
            &[
                (100.0, 600.0),
                (200.0, 600.0),
                (200.0, 700.0),
                (100.0, 700.0),
            ],
            None,
            None,
        ),
        "ink" => writer::add_ink(
            &mut doc,
            page,
            &[
                vec![
                    (100.0, 600.0),
                    (110.0, 620.0),
                    (130.0, 625.0),
                    (150.0, 610.0),
                    (170.0, 640.0),
                ],
                vec![(300.0, 600.0)],
            ],
            Some(&styled(|s| {
                s.color = Some(vec![0.0, 0.0, 0.0]);
                s.width = 3.0;
                s.opacity = 0.4;
            })),
            None,
        ),
        "freetext" => writer::add_free_text(
            &mut doc,
            page,
            r(100.0, 600.0, 300.0, 640.0),
            "Hello, World (caf\u{e9})",
            Some(&FreeTextStyle {
                family: "Times New Roman".into(),
                size: 14.0,
                bold: true,
                text_color: Some(vec![0.0, 0.0, 1.0]),
                alignment: 1,
                ..FreeTextStyle::default()
            }),
            Some(&styled(|s| {
                s.color = Some(vec![1.0, 0.0, 0.0]);
                s.width = 2.0;
                s.fill = Some(vec![1.0, 1.0, 0.8]);
            })),
            Some(&info()),
            None,
            &mut fonts,
        ),
        "freetext-wrap" => writer::add_free_text(
            &mut doc,
            page,
            r(100.0, 500.0, 220.0, 600.0),
            "The quick brown fox jumps over the lazy dog and keeps running\nSupercalifragilisticexpialidocious end",
            Some(&FreeTextStyle::default()),
            None,
            None,
            None,
            &mut fonts,
        ),
        "freetext-rich" => writer::add_free_text(
            &mut doc,
            page,
            r(100.0, 600.0, 400.0, 660.0),
            "",
            Some(&FreeTextStyle {
                rich_text: Some("<body xmlns=\"http://www.w3.org/1999/xhtml\" style=\"font-size:12pt;font-family:Helvetica\"><p>plain <span style=\"font-weight:bold;color:#FF0000\">loud</span> <i>slanted</i> <u>under</u></p><p>second<br/>third</p></body>".into()),
                ..FreeTextStyle::default()
            }),
            None,
            None,
            None,
            &mut fonts,
        ),
        "freetext-callout" => writer::add_free_text(
            &mut doc,
            page,
            r(300.0, 600.0, 400.0, 640.0),
            "see here",
            None,
            Some(&styled(|s| {
                s.color = Some(vec![0.0, 0.0, 0.0]);
                s.width = 1.0;
            })),
            None,
            Some(&[(100.0, 500.0), (200.0, 500.0), (300.0, 620.0)]),
            &mut fonts,
        ),
        "stamp" => writer::add_stamp(
            &mut doc,
            page,
            r(100.0, 600.0, 300.0, 660.0),
            "Approved",
            Some(&info()),
            None,
            &mut fonts,
        ),
        "stamp-custom" => writer::add_stamp(
            &mut doc,
            page,
            r(100.0, 600.0, 300.0, 660.0),
            "Review me",
            None,
            Some(&[0.0, 0.4, 0.0]),
            &mut fonts,
        ),
        "note" => writer::add_note(
            &mut doc,
            page,
            r(100.0, 700.0, 120.0, 720.0),
            &info(),
            "Note",
            None,
        ),
        "note-comment" => writer::add_note(
            &mut doc,
            page,
            r(100.0, 700.0, 120.0, 720.0),
            &info(),
            "Comment",
            Some(&[1.0, 0.5, 0.0]),
        ),
        "caret" => writer::add_caret(
            &mut doc,
            page,
            r(100.0, 600.0, 116.0, 616.0),
            Some(&info()),
            None,
        ),
        "redact" => writer::add_redact(
            &mut doc,
            page,
            &quads,
            Some(&info()),
            Some(&[0.0, 0.0, 0.0]),
            Some("REDACTED"),
        ),
        "link" => {
            let first = writer::add_link_uri(
                &mut doc,
                page,
                r(100.0, 600.0, 200.0, 620.0),
                "https://example.com",
                Some(&styled(|s| {
                    s.color = Some(vec![0.0, 0.0, 1.0]);
                    s.width = 2.0;
                })),
            );
            first.unwrap();
            writer::add_link_page(&mut doc, page, r(100.0, 500.0, 200.0, 520.0), page, None)
        }
        _ => return None,
    };
    result.unwrap();
    Some(dump(&mut doc, 4))
}

fn run(op: &str, rest: &str) -> Vec<String> {
    match op {
        "ap" => ap(rest).unwrap_or_default(),
        "flatten" => flatten(rest),
        "layers" => layers(),
        "rich" => vec![show(&rich::to_plain(&utf8(rest)))],
        "css" => format_lines(&TextFormat::default().with_css(Some(&utf8(rest)))),
        "da" => {
            let text = latin(rest);
            let parsed = da::parse(Some(&text));
            let mut f = TextFormat::default();
            if let Some(font) = &parsed.font {
                f = da::format_of(font, &f);
            }
            if let Some(size) = parsed.size.filter(|s| *s > 0.0) {
                f.size = size;
            }
            if let Some(color) = &parsed.color {
                f.color = color.clone();
            }
            let mut lines = vec![format!(
                "parsed {} {} {} standard={}",
                parsed.font.as_deref().map_or("-".to_string(), show),
                n(parsed.size),
                numbers(parsed.color.as_deref()),
                py(parsed.font.as_deref().is_some_and(da::is_standard))
            )];
            lines.extend(format_lines(&f));
            lines
        }
        other => vec![format!("unknown op {other}")],
    }
}

#[test]
fn the_text_ops_are_the_golden_file() {
    let mut checked = 0;
    for (command, expected) in blocks(&golden("annotations/annotations-output.txt")) {
        let (op, rest) = command.split_once(' ').unwrap_or((&command, ""));
        if PENDING.contains(&op) || (op == "ap" && PENDING_AP.contains(&rest)) {
            continue;
        }
        assert_eq!(run(op, rest), expected, "{command}");
        checked += 1;
    }
    assert_eq!(checked, 87);
}
