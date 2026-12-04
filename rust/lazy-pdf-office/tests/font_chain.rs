// The font lookup order of testdata/pdf/office/fonts/chain-input.txt: an installed font, else the bundled font with the
// same metrics, else the bundled default.

mod common;

use common::{assert_lines, golden};
use lazy_pdf_embed::{FontFile, FontSource, FontStyles};
use lazy_pdf_office::OfficeFontSource;

// The sources answer "family/style" for a family they have, so the result shows which source and style was asked.
struct Fake(Vec<String>);

impl FontSource for Fake {
    fn find(&self, family: &str, style: FontStyles) -> Option<FontFile> {
        let known = self.0.iter().any(|f| f.eq_ignore_ascii_case(family));
        let number = u8::from(style.bold()) | u8::from(style.italic()) << 1;
        known.then(|| FontFile::new(format!("{family}/{number}").into_bytes()))
    }
}

fn source(list: &str) -> Option<Box<dyn FontSource>> {
    (list != "-").then(|| {
        Box::new(Fake(list.split(',').map(str::to_string).collect())) as Box<dyn FontSource>
    })
}

// Escapes as the reference reads them: one byte each, \xHH, \n \r \t, and a backslash before anything else is dropped.
fn unescape(text: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut bytes = Vec::new();
    let mut i = 0;
    while i < units.len() {
        if units[i] != 0x5C {
            bytes.push(units[i] as u8);
            i += 1;
            continue;
        }
        i += 1;
        let c = units[i];
        match c {
            0x6E => bytes.push(10),
            0x72 => bytes.push(13),
            0x74 => bytes.push(9),
            0x78 => {
                let hex: String = units[i + 1..i + 3]
                    .iter()
                    .map(|&u| u as u8 as char)
                    .collect();
                bytes.push(u8::from_str_radix(&hex, 16).unwrap());
                i += 2;
            }
            c => bytes.push(c as u8),
        }
        i += 1;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[test]
fn chain_cases() {
    let mut out = String::new();
    for line in golden("fonts/chain-input.txt").split('\n') {
        if line.is_empty() || line.starts_with("# ") {
            continue;
        }
        let w: Vec<&str> = line.split('|').collect();
        let style = match w[3] {
            "b" => FontStyles::BOLD,
            "i" => FontStyles::ITALIC,
            "bi" => FontStyles::new(true, true),
            _ => FontStyles::REGULAR,
        };
        let found = OfficeFontSource::new(source(w[0]), source(w[1])).find(&unescape(w[2]), style);
        out.push_str(&format!("> {line}\n"));
        match found {
            Some(f) => out.push_str(&format!("< {}\n", String::from_utf8_lossy(&f.data))),
            None => out.push_str("< none\n"),
        }
    }
    assert_lines(&golden("fonts/chain-output.txt"), &out);
}

#[test]
fn the_installed_font_comes_before_the_bundled_one() {
    let fonts = OfficeFontSource::new(source("Calibri"), source("Carlito"));
    let found = fonts.find("Calibri", FontStyles::REGULAR).unwrap();
    assert_eq!(found.data, b"Calibri/0");
}
