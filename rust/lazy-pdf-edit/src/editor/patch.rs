//! Cuts and insertions in one text-showing operator, counted in bytes of the strings it shows. The result is one or more
//! operators written over the original's byte range, so that a line that is still in one piece keeps the form it had.

use lazy_pdf_fonts::{ContentOperation, ContentWriter};
use lazy_pdf_syntax::{Object, PdfString};

/// Bytes `start` up to `end` of a content stream, replaced.
#[derive(Debug, Clone, PartialEq)]
pub struct Splice {
    pub start: usize,
    pub end: usize,
    pub bytes: Vec<u8>,
}

/// One piece of what replaces a text-showing operator.
#[derive(Debug, Clone, PartialEq)]
pub enum ShowItem {
    /// Bytes to show with the font in force.
    Text(Vec<u8>),
    /// A number of a `TJ` array: thousandths of the font size to move back.
    Shift(f64),
    /// Operators written between the pieces of text, such as a font change.
    Ops(Vec<u8>),
}

pub struct ShowPatch {
    operation: ContentOperation,
    cuts: Vec<(usize, usize, usize)>,
    inserts: Vec<(usize, usize, Vec<ShowItem>)>,
}

impl ShowPatch {
    pub fn new(operation: ContentOperation) -> ShowPatch {
        ShowPatch {
            operation,
            cuts: Vec::new(),
            inserts: Vec::new(),
        }
    }

    pub fn cut(&mut self, element: usize, start: usize, end: usize) {
        self.cuts.push((element, start, end));
    }

    pub fn insert(&mut self, element: usize, offset: usize, items: Vec<ShowItem>) {
        self.inserts.push((element, offset, items));
    }

    pub fn compile(&self) -> Splice {
        let op = &self.operation;
        let mut items = Vec::new();
        let mut elements: Vec<&Object> = Vec::new();
        match op.operator.as_str() {
            "Tj" => elements.extend(op.operands.last()),
            "'" | "\"" => {
                let mut preamble = ContentWriter::new();
                if op.operator == "\"" && op.operands.len() >= 3 {
                    let n = op.operands.len();
                    preamble.op("Tw", std::slice::from_ref(&op.operands[n - 3]));
                    preamble.op("Tc", std::slice::from_ref(&op.operands[n - 2]));
                }
                preamble.op("T*", &[]);
                items.push(ShowItem::Ops(preamble.into_bytes()));
                elements.extend(op.operands.last());
            }
            _ => {
                if let Some(Object::Array(array)) = op.operands.last() {
                    elements.extend(array.iter());
                }
            }
        }
        // The element index of a quote operator's string is 0 or 1 in the interpreter; here the string is alone.
        let offset_of_element = usize::from(op.operator == "\"");
        let single = elements.len() == 1;
        for (e, element) in elements.iter().enumerate() {
            let index = e + if single { offset_of_element } else { 0 };
            match element {
                Object::String(s) => self.add_string(&mut items, index, &s.bytes),
                Object::Number(n) => items.push(ShowItem::Shift(n.value())),
                _ => {}
            }
        }
        let hex = match op.operands.last() {
            Some(Object::String(s)) => s.hex,
            Some(Object::Array(a)) => matches!(a.first(), Some(Object::String(s)) if s.hex),
            _ => false,
        };
        Splice {
            start: op.start,
            end: op.end,
            bytes: write(&items, hex),
        }
    }

    fn add_string(&self, items: &mut Vec<ShowItem>, element: usize, bytes: &[u8]) {
        let mut run: Vec<u8> = Vec::new();
        let flush = |items: &mut Vec<ShowItem>, run: &mut Vec<u8>| {
            if !run.is_empty() {
                items.push(ShowItem::Text(std::mem::take(run)));
            }
        };
        for p in 0..=bytes.len() {
            for (e, at, extra) in &self.inserts {
                if *e == element && *at == p {
                    flush(items, &mut run);
                    items.extend(extra.iter().cloned());
                }
            }
            if p == bytes.len() {
                break;
            }
            let cut = self
                .cuts
                .iter()
                .any(|(e, start, end)| *e == element && p >= *start && p < *end);
            if !cut {
                run.push(bytes[p]);
            }
        }
        flush(items, &mut run);
    }
}

/// Writes items as operators: consecutive text and shifts become one `Tj` or `TJ`.
pub fn write(items: &[ShowItem], hex: bool) -> Vec<u8> {
    let mut w = ContentWriter::new();
    let mut group: Vec<&ShowItem> = Vec::new();
    fn flush(w: &mut ContentWriter, group: &mut Vec<&ShowItem>, hex: bool) {
        if group.is_empty() {
            return;
        }
        if let [ShowItem::Text(only)] = group.as_slice() {
            w.op("Tj", &[string(only, hex)]);
        } else {
            let array: Vec<Object> = group
                .iter()
                .map(|i| match i {
                    ShowItem::Text(t) => string(t, hex),
                    ShowItem::Shift(n) => Object::real(*n),
                    ShowItem::Ops(_) => Object::Null,
                })
                .collect();
            w.op("TJ", &[Object::Array(array)]);
        }
        group.clear();
    }
    for item in items {
        if let ShowItem::Ops(raw) = item {
            flush(&mut w, &mut group, hex);
            w.raw(raw);
        } else {
            group.push(item);
        }
    }
    flush(&mut w, &mut group, hex);
    let mut bytes = w.into_bytes();
    // The original is followed by its own white space.
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    bytes
}

fn string(bytes: &[u8], hex: bool) -> Object {
    let plain = !hex && bytes.iter().all(|b| (0x20..0x7F).contains(b));
    Object::String(PdfString {
        bytes: bytes.to_vec(),
        hex: !plain,
    })
}

/// The data with sorted, non-overlapping splices applied.
pub fn apply(data: &[u8], splices: &[Splice]) -> Vec<u8> {
    if splices.is_empty() {
        return data.to_vec();
    }
    fn regular(b: u8) -> bool {
        b > 32 && b < 127 && !b"()<>[]{}/%".contains(&b)
    }
    let mut out = Vec::with_capacity(data.len() + 64);
    let mut at = 0;
    for s in splices {
        if s.start < at || s.start > s.end || s.end > data.len() {
            continue;
        }
        out.extend_from_slice(&data[at..s.start]);
        if !s.bytes.is_empty() {
            // Inserted operators must not run into the token on either side of them (7.2.3).
            if out.last().is_some_and(|&b| regular(b)) && regular(s.bytes[0]) {
                out.push(b' ');
            }
            out.extend_from_slice(&s.bytes);
            if s.end < data.len() && regular(s.bytes[s.bytes.len() - 1]) && regular(data[s.end]) {
                out.push(b' ');
            }
        }
        at = s.end;
    }
    out.extend_from_slice(&data[at..]);
    out
}
