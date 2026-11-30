// The forms golden of the reference engines (testdata/pdf/forms): one line of input is "<op> <words>", the output the
// lines the reference wrote for it. Ops that need the form model are listed in `PENDING` and skipped.

mod common;

use common::{escape_text, golden, latin_text};
use lazy_pdf_annots::border::BorderStyle;
use lazy_pdf_annots::numfmt::shortest;
use lazy_pdf_forms::csv;
use lazy_pdf_forms::functions::{self, number_text, parse_number};
use lazy_pdf_forms::model::flag;
use lazy_pdf_forms::script::{self, Arg, FormCall};
use lazy_pdf_forms::{FieldKind, FieldOption, FieldSpec, Form, FormError};
use lazy_pdf_syntax::{Dict, Document, Object, Rect};

const PENDING: [&str; 0] = [];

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

fn live(doc: &mut Document, number: u32) -> Dict {
    doc.get(number).unwrap().as_dict().unwrap().clone()
}

fn number_list(doc: &mut Document, array: Option<Vec<Object>>) -> String {
    match array {
        None => "-".into(),
        Some(items) => {
            let values: Vec<f64> = items
                .iter()
                .map(|i| doc.resolve(i).unwrap().as_number().unwrap().value())
                .collect();
            numbers(&values)
        }
    }
}

fn stream_line(doc: &mut Document, stream: &lazy_pdf_syntax::Stream) -> String {
    let bbox = lazy_pdf_annots::util::array(doc, &stream.dict, "BBox");
    let matrix = lazy_pdf_annots::util::array(doc, &stream.dict, "Matrix");
    let data = doc.stream_data(stream).unwrap();
    let text: String = data.iter().map(|&b| b as char).collect();
    format!(
        "bbox={} matrix={} | {}",
        number_list(doc, bbox),
        number_list(doc, matrix),
        escape_text(&text)
    )
}

fn dump(form: &Form, doc: &mut Document, only: Option<&str>) -> Vec<String> {
    let mut lines = Vec::new();
    for field in form
        .fields
        .iter()
        .filter(|f| only.is_none_or(|n| f.name == n))
    {
        let dict = live(doc, field.number.unwrap());
        let ti = lazy_pdf_annots::util::integer(doc, &dict, "TI")
            .map_or("-".to_string(), |v| v.to_string());
        let i = lazy_pdf_annots::util::array(doc, &dict, "I");
        let show = |t: &Option<String>| t.as_deref().map_or("-".to_string(), escape_text);
        lines.push(format!(
            "field {} {} ff={} value={} selected=[{}] da={} max={} q={} ti={} i={}",
            escape_text(&field.name),
            field.kind.name(),
            field.flags,
            show(&field.value),
            field
                .selected
                .iter()
                .map(|s| escape_text(s))
                .collect::<Vec<_>>()
                .join(","),
            show(&field.default_appearance),
            field.max_length,
            field.alignment,
            ti,
            number_list(doc, i)
        ));
        for widget in &field.widgets {
            let d = live(doc, widget.number.unwrap());
            let r = &widget.rect;
            lines.push(format!(
                "  widget rect={} page={} as={} on={} export={}",
                numbers(&[r.left, r.bottom, r.right, r.top]),
                widget.page_index,
                lazy_pdf_annots::util::name(doc, &d, "AS").unwrap_or("-".into()),
                widget.on_state.as_deref().unwrap_or("-"),
                widget.export.as_deref().unwrap_or("-"),
            ));
            let ap = lazy_pdf_annots::util::dict(doc, &d, "AP");
            let normal = ap
                .and_then(|a| a.get("N").cloned())
                .and_then(|n| doc.resolve(&n).map(|v| v.into_shared()));
            match normal.as_deref() {
                Some(Object::Stream(s)) => {
                    let line = stream_line(doc, s);
                    lines.push(format!("    ap {line}"));
                }
                Some(Object::Dict(states)) => {
                    for (key, value) in states.live_entries() {
                        let resolved = doc.resolve(value).map(|v| v.into_shared());
                        if let Some(Object::Stream(s)) = resolved.as_deref() {
                            let line = stream_line(doc, s);
                            lines.push(format!("    ap {} {line}", key.text()));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    lines
}

fn filled() -> (Document, Form) {
    let mut doc = common::fixtures::open_standard();
    let mut form = Form::read(&mut doc);
    let values: Vec<(String, Option<String>)> = [
        ("name", "Ada Lovelace"),
        ("agree", "Yes"),
        ("choice", "b"),
        ("city", "Izmir"),
        ("langs", "English; German"),
        ("code", "123"),
    ]
    .iter()
    .map(|(n, v)| (n.to_string(), Some(v.to_string())))
    .collect();
    form.set_values(&mut doc, &values).unwrap();
    (doc, form)
}

fn fill(rest: &str) -> Vec<String> {
    let text = latin_text(rest);
    let parts: Vec<&str> = text.split('\t').collect();
    let mut doc = common::fixtures::open_standard();
    let mut form = Form::read(&mut doc);
    let value = parts
        .get(1)
        .filter(|v| !v.is_empty())
        .map(|v| v.to_string());
    let result = match form.set_value(&mut doc, parts[0], value.as_deref()) {
        Ok(r) => r,
        Err(FormError::NoFont) => return vec!["refused No font".into()],
        Err(e) => return vec![format!("refused {e}")],
    };
    let mut lines = vec![format!(
        "result filled={} unknown=[{}] rejected=[{}] calculated={}",
        result.filled,
        result.unknown.join(","),
        result.rejected.join(","),
        result.calculated
    )];
    lines.extend(dump(&form, &mut doc, Some(parts[0])));
    lines
}

fn reset() -> Vec<String> {
    let (mut doc, mut form) = filled();
    let count = form.reset(&mut doc, None).unwrap();
    let mut lines = vec![format!("reset {count}")];
    lines.extend(dump(&form, &mut doc, None));
    lines
}

fn flatten() -> Vec<String> {
    let (mut doc, mut form) = filled();
    let burned = form.flatten(&mut doc, None).unwrap();
    let pages = doc.pages();
    let page = &pages[0];
    let page_dict = page.dict(&mut doc);
    let annots = lazy_pdf_annots::util::array(&mut doc, &page_dict, "Annots")
        .map_or("-".to_string(), |a| a.len().to_string());
    let catalog = doc.catalog().unwrap().as_dict().unwrap().clone();
    let kept = if lazy_pdf_annots::util::dict(&mut doc, &catalog, "AcroForm").is_none() {
        "none"
    } else {
        "kept"
    };
    let contents: String = page.contents(&mut doc).iter().map(|&b| b as char).collect();
    vec![
        format!(
            "burned {burned} fields {} form {kept} annots {annots}",
            form.fields.len()
        ),
        format!("page {}", escape_text(&contents)),
    ]
}

fn export() -> Vec<String> {
    let (_doc, form) = filled();
    let fdf = lazy_pdf_annots::fdf::write(&form.export_fdf(Some("form.pdf")));
    let fdf: String = fdf.iter().map(|&b| b as char).collect();
    vec![
        format!("fdf {}", escape_text(&fdf)),
        format!("csv {}", escape_text(&form.export_csv())),
    ]
}

fn style() -> Vec<String> {
    let mut doc = common::fixtures::open_standard();
    let mut form = Form::read(&mut doc);
    form.set_values(
        &mut doc,
        &[
            ("name".to_string(), Some("Ada".to_string())),
            ("agree".to_string(), Some("Yes".to_string())),
        ],
    )
    .unwrap();
    let name = form.find_all("name")[0];
    form.set_font(&mut doc, name, "TiRo").unwrap();
    let name = form.find_all("name")[0];
    form.set_font_size(&mut doc, name, 18.0).unwrap();
    let name = form.find_all("name")[0];
    form.set_text_color(&mut doc, name, &[1.0, 0.0, 0.0])
        .unwrap();
    let agree = form.find_all("agree")[0];
    form.set_text_color(&mut doc, agree, &[0.2, 0.4, 0.6])
        .unwrap();
    let agree = form.find_all("agree")[0];
    form.set_export_value(&mut doc, agree, 0, "Accepted")
        .unwrap();
    let mut lines = dump(&form, &mut doc, Some("name"));
    lines.extend(dump(&form, &mut doc, Some("agree")));
    lines
}

fn detect(rest: &str) -> Vec<String> {
    let content = latin_text(rest);
    let mut pdf = common::pdf::TestPdf::new();
    pdf.obj(
        1,
        "<</Type /Catalog /Pages 2 0 R /AcroForm <</Fields [] /DA (/Helv 0 Tf 0 g)>>>>",
    );
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800] /Resources <</Font <</F1 5 0 R>>>>>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Annots []>>",
    );
    pdf.stream(4, "", content.as_bytes());
    pdf.obj(
        5,
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>",
    );
    let mut doc = common::fixtures::open(pdf.finish());
    let found = lazy_pdf_forms::detect::detect_one(&mut doc, 0);
    if found.is_empty() {
        return vec!["none".into()];
    }
    found
        .iter()
        .map(|p| {
            format!(
                "{} {} name={} label={} cells={} multiline={}",
                p.kind.name(),
                numbers(&[p.rect.left, p.rect.bottom, p.rect.right, p.rect.top]),
                escape_text(&p.name),
                p.label.as_deref().map_or("-".to_string(), escape_text),
                p.cells,
                p.multiline
            )
        })
        .collect()
}

fn author() -> Vec<String> {
    let mut pdf = common::pdf::TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R>>");
    let mut doc = common::fixtures::open(pdf.finish());
    let mut form = Form::read(&mut doc);
    let mut y = 700.0;
    let mut next = || {
        y -= 40.0;
        Rect::new(50.0, y, 250.0, y + 30.0)
    };
    let option = |export: &str, display: &str| FieldOption {
        export: export.into(),
        display: display.into(),
    };
    let add = |form: &mut Form, doc: &mut Document, spec: FieldSpec| {
        form.add_field(doc, &spec).unwrap();
    };

    let mut spec = FieldSpec::new(FieldKind::Text, "t", 0, next());
    spec.flags = flag::MULTILINE;
    spec.value = Some("one two three four five six seven eight nine ten".into());
    spec.alignment = 1;
    spec.border_style = BorderStyle::Dashed;
    add(&mut form, &mut doc, spec);
    let mut spec = FieldSpec::new(FieldKind::Text, "comb", 0, next());
    spec.max_length = 8;
    spec.flags = flag::COMB;
    spec.value = Some("123".into());
    spec.alignment = 2;
    add(&mut form, &mut doc, spec);
    let mut spec = FieldSpec::new(FieldKind::Text, "pw", 0, next());
    spec.flags = flag::PASSWORD;
    spec.value = Some("secret".into());
    spec.background = Some(vec![1.0, 1.0, 0.8]);
    spec.border_style = BorderStyle::Beveled;
    spec.border_width = 2.0;
    add(&mut form, &mut doc, spec);
    let mut spec = FieldSpec::new(
        FieldKind::Text,
        "turned",
        0,
        Rect::new(50.0, 100.0, 80.0, 250.0),
    );
    spec.rotation = 90;
    spec.value = Some("sideways".into());
    spec.font_size = 10.0;
    spec.text_color = vec![1.0, 0.0, 0.0];
    spec.border_style = BorderStyle::Underline;
    add(&mut form, &mut doc, spec);
    let mut spec = FieldSpec::new(FieldKind::CheckBox, "c", 0, next());
    spec.export_value = Some("On".into());
    spec.value = Some("On".into());
    spec.caption = Some("8".into());
    add(&mut form, &mut doc, spec);
    let mut spec = FieldSpec::new(FieldKind::CheckBox, "diamond", 0, next());
    spec.value = Some("Yes".into());
    spec.caption = Some("u".into());
    spec.border_style = BorderStyle::Inset;
    add(&mut form, &mut doc, spec);
    let mut spec = FieldSpec::new(FieldKind::CheckBox, "star", 0, next());
    spec.value = Some("Yes".into());
    spec.caption = Some("H".into());
    spec.background = Some(vec![0.9]);
    add(&mut form, &mut doc, spec);
    let mut spec = FieldSpec::new(FieldKind::CheckBox, "dingbat", 0, next());
    spec.value = Some("Yes".into());
    spec.caption = Some("3".into());
    add(&mut form, &mut doc, spec);
    let mut spec = FieldSpec::new(FieldKind::Radio, "r", 0, next());
    spec.export_value = Some("one".into());
    spec.value = Some("one".into());
    add(&mut form, &mut doc, spec);
    let radio = form.find_all("r")[0];
    form.add_widget(
        &mut doc,
        radio,
        0,
        Rect::new(300.0, 100.0, 314.0, 114.0),
        Some("two"),
    )
    .unwrap();
    let mut spec = FieldSpec::new(FieldKind::PushButton, "go", 0, next());
    spec.caption = Some("Send".into());
    spec.background = Some(vec![0.8]);
    spec.border_style = BorderStyle::Beveled;
    add(&mut form, &mut doc, spec);
    let mut spec = FieldSpec::new(FieldKind::ComboBox, "combo", 0, next());
    spec.options = vec![option("a", "a"), option("b", "Bee")];
    spec.value = Some("Bee".into());
    spec.default_value = Some("a".into());
    add(&mut form, &mut doc, spec);
    let mut spec = FieldSpec::new(FieldKind::ListBox, "list", 0, next());
    spec.options = vec![option("x", "x"), option("y", "y"), option("z", "z")];
    spec.flags = flag::MULTI_SELECT;
    spec.value = Some("x; z".into());
    add(&mut form, &mut doc, spec);
    add(
        &mut form,
        &mut doc,
        FieldSpec::new(FieldKind::Signature, "sig", 0, next()),
    );
    let mut spec = FieldSpec::new(FieldKind::Text, "group.child", 0, next());
    spec.value = Some("nested".into());
    spec.tooltip = Some("tip".into());
    add(&mut form, &mut doc, spec);
    dump(&form, &mut doc, None)
}

fn run(op: &str, rest: &str) -> Vec<String> {
    match op {
        "detect" => detect(rest),
        "author" => author(),
        "style" => style(),
        "flatten" => flatten(),
        "export" => export(),
        "fill" => fill(rest),
        "reset" => reset(),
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
    assert_eq!(checked, 130);
}

// The fuzzer starts from the standard form; the file is made here so that it follows the fixture.
#[test]
fn the_fuzz_seed_is_the_standard_form() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/seeds/form/standard.pdf");
    let bytes = common::fixtures::standard("");
    if std::env::var_os("LAZY_WRITE_SEED").is_some() {
        std::fs::write(&path, &bytes).unwrap();
    }
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}
