// The forms golden of the reference engines (testdata/pdf/forms): one line of input is "<op> <words>", the output the
// lines the reference wrote for it. Ops that need the form model are listed in `PENDING` and skipped.

mod common;

use common::{escape_text, golden, latin_text};
use lazy_pdf_annots::numfmt::shortest;
use lazy_pdf_forms::csv;
use lazy_pdf_forms::functions::{self, number_text, parse_number};
use lazy_pdf_forms::script::{self, Arg, FormCall};

const PENDING: [&str; 7] = [
    "fill", "reset", "author", "style", "flatten", "export", "detect",
];

fn arg(value: &Arg) -> String {
    match value {
        Arg::Null => "null".into(),
        Arg::Number(n) => format!("n{}", number_text(*n)),
        Arg::Text(s) => format!("s{}", escape_text(s)),
        Arg::Flag(b) => b.to_string(),
        Arg::List(list) => format!("[{}]", list.iter().map(arg).collect::<Vec<_>>().join(", ")),
    }
}

fn call_of(source: &str) -> Option<FormCall> {
    script::parse(source).map(|calls| calls[0].clone())
}

fn numbers(values: &[f64]) -> String {
    format!(
        "[{}]",
        values
            .iter()
            .map(|v| lazy_pdf_syntax::Number::from_f64(*v).text().to_string())
            .collect::<Vec<_>>()
            .join(",")
    )
}

fn run(op: &str, rest: &str) -> Vec<String> {
    match op {
        "parse" => match script::parse(&latin_text(rest)) {
            None => vec!["null".into()],
            Some(calls) => calls
                .iter()
                .map(|c| {
                    format!(
                        "{}({})",
                        c.name,
                        c.args.iter().map(arg).collect::<Vec<_>>().join(", ")
                    )
                })
                .collect(),
        },
        "format" => {
            let text = latin_text(rest);
            let bar = text.find('|').unwrap();
            let Some(call) = call_of(&text[..bar]) else {
                return vec!["no call".into()];
            };
            vec![match functions::format(&call, &text[bar + 1..]) {
                Some(f) => format!(
                    "{} {}",
                    escape_text(&f.text),
                    f.color.map_or("-".to_string(), |c| numbers(&c))
                ),
                None => "null".into(),
            }]
        }
        "check" => {
            let text = latin_text(rest);
            let bar = text.find('|').unwrap();
            let Some(call) = call_of(&text[..bar]) else {
                return vec!["no call".into()];
            };
            vec![escape_text(
                &functions::check(&call, &text[bar + 1..]).unwrap_or_else(|| "ok".into()),
            )]
        }
        "number" => vec![parse_number(&latin_text(rest)).map_or("null".to_string(), number_text)],
        "calc" => {
            let text = latin_text(rest);
            let bar = text.find('|').unwrap();
            let list = &text[bar + 1..];
            let values: Vec<String> = if list.is_empty() {
                Vec::new()
            } else {
                list.split(',').map(String::from).collect()
            };
            let names: Vec<String> = (0..values.len())
                .map(|i| ((b'a' + i as u8) as char).to_string())
                .collect();
            let quoted: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
            let call = call_of(&format!(
                "AFSimple_Calculate(\"{}\", new Array({}))",
                &text[..bar],
                quoted.join(", ")
            ))
            .unwrap();
            vec![escape_text(
                &functions::calculate(&call, |name| {
                    let i = names.iter().position(|n| n == name).unwrap();
                    vec![Some(values[i].clone())]
                })
                .unwrap_or_else(|| "null".into()),
            )]
        }
        "csv" => {
            let rows = csv::read(&latin_text(rest));
            let mut lines: Vec<String> = rows
                .iter()
                .map(|r| {
                    format!(
                        "[{}]",
                        r.iter()
                            .map(|c| escape_text(c))
                            .collect::<Vec<_>>()
                            .join(" | ")
                    )
                })
                .collect();
            lines.push(format!("again {}", escape_text(&csv::write(&rows))));
            lines
        }
        other => vec![format!("unknown op {other}")],
    }
}

#[test]
fn the_script_and_function_ops_are_the_golden_file() {
    let _ = shortest;
    let mut expected_blocks: Vec<(String, Vec<String>)> = Vec::new();
    for line in golden("forms/forms-output.txt").lines() {
        if let Some(command) = line.strip_prefix("> ") {
            expected_blocks.push((command.to_string(), Vec::new()));
        } else if let Some(result) = line.strip_prefix("< ") {
            expected_blocks
                .last_mut()
                .unwrap()
                .1
                .push(result.to_string());
        } else {
            panic!("{line}");
        }
    }
    let mut checked = 0;
    for (command, expected) in &expected_blocks {
        let (op, rest) = command.split_once(' ').unwrap_or((command, ""));
        if PENDING.contains(&op) {
            continue;
        }
        assert_eq!(&run(op, rest), expected, "{command}");
        checked += 1;
    }
    assert!(checked > 100, "{checked}");
}
