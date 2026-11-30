#![no_main]

use lazy_pdf_edit::editor::{PageEditor, TextBoxStyle};
use lazy_pdf_edit::redact::{RedactionMark, RedactionOptions, cover};
use lazy_pdf_fonts::StandardFilters;
use lazy_pdf_syntax::{Document, Rect};
use lazy_pdf_text::TextRange;
use libfuzzer_sys::fuzz_target;

fn page(content: &[u8]) -> Option<Document> {
    let mut file = b"%PDF-1.4\n1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n2 0 obj\n<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>\nendobj\n3 0 obj\n<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</Font <</F1 5 0 R>>>>>>\nendobj\n5 0 obj\n<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>\nendobj\n"
        .to_vec();
    file.extend_from_slice(format!("4 0 obj\n<</Length {}>>\nstream\n", content.len()).as_bytes());
    file.extend_from_slice(content);
    file.extend_from_slice(b"\nendstream\nendobj\ntrailer\n<</Size 6 /Root 1 0 R>>\n");
    Document::open(file, Box::new(StandardFilters)).ok()
}

// The first bytes pick the change and its range; the rest is the page's content, which is hostile input: a change to
// it must end and never panic, and the result must still save.
fuzz_target!(|data: &[u8]| {
    let Some((head, content)) = data.split_at_checked(4) else {
        return;
    };
    let Some(mut doc) = page(content) else {
        return;
    };
    let editor = PageEditor::new(None);
    let range = TextRange::new(usize::from(head[1] % 32), usize::from(head[2] % 64));
    let _ = match head[0] % 5 {
        0 => editor.replace_text(&mut doc, 0, range, "x y"),
        1 => editor.delete_text(&mut doc, 0, range),
        2 => editor.insert_text(&mut doc, 0, range.start, "new text"),
        3 => {
            let area = Rect::new(0.0, 0.0, f64::from(head[3]) * 4.0, 200.0);
            editor.add_text_box(&mut doc, 0, area, "one two three", &TextBoxStyle::default())
        }
        _ => {
            let mark = RedactionMark::from_rect(0, Rect::new(0.0, 0.0, 50.0, 50.0), None, None);
            let _ = cover(&mut doc, &[mark], &RedactionOptions::default(), None);
            return;
        }
    };
    let _ = doc.save_incremental();
});
