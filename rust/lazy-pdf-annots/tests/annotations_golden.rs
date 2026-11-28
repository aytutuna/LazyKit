// The annotations golden of the reference engines (testdata/pdf/annotations): one line of input is "<op> <words>", the
// output the lines the reference wrote for it. Ops that need more of the engine are in `PENDING` and skipped.

mod common;

use common::{blocks, golden, show, unescape};
use lazy_pdf_annots::default_appearance as da;
use lazy_pdf_annots::rich::{self, TextFormat};
use lazy_pdf_syntax::Number;

const PENDING: [&str; 10] = [
    "ap", "edit", "comments", "flatten", "fdf", "export", "xfdf", "attach", "layers", "facts",
];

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

fn run(op: &str, rest: &str) -> Vec<String> {
    match op {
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
        if PENDING.contains(&op) {
            continue;
        }
        assert_eq!(run(op, rest), expected, "{command}");
        checked += 1;
    }
    assert!(checked > 50, "{checked}");
}
