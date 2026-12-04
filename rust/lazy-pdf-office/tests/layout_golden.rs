// The cases of testdata/pdf/office/layout, written by the reference engine: where the layout puts the text of each page.

mod common;

use common::*;
use lazy_pdf_office::{Budget, layout, linebreak};

fn run_cases(input: &str, output: &str) {
    run_with(&fonts(), input, output);
}

fn run_with(fonts: &lazy_pdf_office::OfficeFontSource, input: &str, output: &str) {
    let mut out = String::new();
    for (name, document) in read_layout_cases(&golden(input)) {
        out.push_str(&format!("> {name}\n"));
        let laid = layout(&document, fonts, Budget::for_input(0))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let mut contents = Vec::new();
        lazy_pdf_office::pdf::create(&laid, fonts, Some(&mut contents))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        out.push_str(&dump_layout(&laid, &contents));
    }
    assert_lines(&golden(output), &out);
}

#[test]
fn layout_cases() {
    run_cases("layout/layout-input.txt", "layout/layout-output.txt");
}

#[test]
fn table_cases() {
    run_cases("layout/tables-input.txt", "layout/tables-output.txt");
}

#[test]
fn right_to_left_cases() {
    run_with(
        &script_fonts(),
        "layout/rtl-input.txt",
        "layout/rtl-output.txt",
    );
}

#[test]
fn line_break_cases() {
    let mut out = String::new();
    for line in golden("layout/linebreak-input.txt").split('\n') {
        if line.is_empty() || line.starts_with("# ") {
            continue;
        }
        let text = unescape(line);
        let codes: Vec<i32> = text.chars().map(|c| c as i32).collect();
        let breaks = linebreak::opportunities(&codes);
        out.push_str(&format!("> {line}\n< "));
        let mut chunk = String::new();
        for (i, &c) in codes.iter().enumerate() {
            if breaks[i] {
                out.push_str(&escape(&chunk));
                out.push('|');
                chunk.clear();
            }
            chunk.push(char::from_u32(c as u32).unwrap());
        }
        out.push_str(&escape(&chunk));
        out.push('\n');
    }
    assert_lines(&golden("layout/linebreak-output.txt"), &out);
}
