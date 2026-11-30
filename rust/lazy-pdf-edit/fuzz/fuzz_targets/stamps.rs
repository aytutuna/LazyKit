#![no_main]

use lazy_pdf_annots::pdf_date::PdfDate;
use lazy_pdf_edit::stamp::{HeaderFooterBand, HeaderFooterSpec, Stamper, WatermarkSpec};
use lazy_pdf_fonts::StandardFilters;
use lazy_pdf_syntax::Document;
use libfuzzer_sys::fuzz_target;

const BLANK: &[u8] = b"%PDF-1.4\n1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n2 0 obj\n<</Type /Pages /Kids [3 0 R 3 0 R] /Count 2 /MediaBox [0 0 600 800]>>\nendobj\n3 0 obj\n<</Type /Page /Parent 2 0 R>>\nendobj\ntrailer\n<</Size 4 /Root 1 0 R>>\n";

// The text is the three slots of a header and the format of {date:...}, which are parsed here; a watermark of the same
// text goes with them. The tokens and the date formats must end, and never panic.
fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data).into_owned();
    let Ok(mut doc) = Document::open(BLANK.to_vec(), Box::new(StandardFilters)) else {
        return;
    };
    let third = text.len() / 3;
    let cut = |at: usize| {
        let mut at = at.min(text.len());
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    let (a, b) = (cut(third), cut(2 * third));
    let spec = HeaderFooterSpec {
        header: HeaderFooterBand::new(&text[..a], &text[a..b], &text[b..]),
        footer: HeaderFooterBand::new(&text[b..], &text[..a], &text[a..b]),
        date_format: text.clone(),
        date: Some(PdfDate {
            year: 2026,
            month: 11,
            day: 30,
            hour: 13,
            minute: 5,
            second: 9,
            offset_minutes: 0,
        }),
        ..HeaderFooterSpec::default()
    };
    let stamper = Stamper::new(None);
    let _ = stamper.add_header_footer(&mut doc, &spec);
    let _ = stamper.add_watermark(
        &mut doc,
        &WatermarkSpec {
            text,
            ..WatermarkSpec::default()
        },
    );
    let _ = stamper.list(&mut doc);
    let _ = stamper.remove_all(&mut doc);
    let _ = doc.save_incremental();
});
