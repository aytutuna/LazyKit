// Stamps beyond the golden cases: finding, replacing and removing runs, pages whose content is unbalanced, and text no
// font can draw.

mod common;

use common::pdf::TestPdf;
use common::writers::{blank, dump, open, script_font};
use lazy_pdf_annots::pdf_date::PdfDate;
use lazy_pdf_edit::stamp::{
    BackgroundSpec, HeaderFooterBand, HeaderFooterSpec, StampColor, StampError, StampKind, Stamper,
    WatermarkSpec,
};

fn page_with(content: &str) -> lazy_pdf_syntax::Document {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R /Contents 4 0 R>>");
    pdf.stream(4, "", content.as_bytes());
    open(pdf.finish())
}

fn mark(text: &str) -> WatermarkSpec {
    WatermarkSpec {
        text: text.into(),
        ..WatermarkSpec::default()
    }
}

#[test]
fn a_run_is_listed_updated_and_removed() {
    let mut doc = page_with("0 0 10 10 re f");
    let stamper = Stamper::new(None);
    let run = stamper.add_watermark(&mut doc, &mark("DRAFT")).unwrap();
    assert_eq!((run.id, run.pages), (1, 1));
    let listed = stamper.list(&mut doc);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].kind, StampKind::Watermark);
    assert_eq!(listed[0].label.as_deref(), Some("DRAFT"));

    stamper
        .update_watermark(&mut doc, 1, &mark("FINAL"))
        .unwrap();
    let listed = stamper.list(&mut doc);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].label.as_deref(), Some("FINAL"));

    assert_eq!(stamper.remove(&mut doc, 1), Ok(1));
    assert!(stamper.list(&mut doc).is_empty());
    let page = doc.pages()[0].clone();
    let dict = page.dict(&mut doc);
    // The wrapper went with the last stamp in front.
    assert_eq!(page.contents(&mut doc), b"0 0 10 10 re f");
    let resources = dict.get("Resources").unwrap().to_string();
    assert!(!resources.contains("LPS1_"), "{resources}");
}

#[test]
fn a_stamp_in_front_of_unbalanced_content_gets_its_own_graphics_state() {
    let mut doc = page_with("Q Q q q BT /F1 12 Tf");
    Stamper::new(None)
        .add_watermark(&mut doc, &mark("X"))
        .unwrap();
    let page = doc.pages()[0].clone();
    let text = String::from_utf8_lossy(&page.contents(&mut doc)).into_owned();
    assert!(text.starts_with("q\nq\nq\n"), "{text}");
    assert!(text.contains("Q Q q q BT /F1 12 Tf"), "{text}");
    // The closing stream ends the text object and pops what the content left open, before the stamp starts.
    assert!(text.contains("Tf\nET\nQ\nQ\nQ\n"), "{text}");
}

#[test]
fn text_no_font_can_draw_is_refused_and_changes_nothing() {
    let mut doc = blank();
    let before = dump(&mut doc);
    let result = Stamper::new(None).add_watermark(&mut doc, &mark("אבג"));
    assert_eq!(result.err(), Some(StampError::NoFont));
    assert_eq!(dump(&mut doc), before);

    let spec = HeaderFooterSpec {
        footer: HeaderFooterBand::new("", "Ğ", ""),
        ..HeaderFooterSpec::default()
    };
    let result = Stamper::new(None).add_header_footer(&mut doc, &spec);
    assert_eq!(result.err(), Some(StampError::NoFont));
    assert_eq!(dump(&mut doc), before);
}

#[test]
fn a_failed_update_leaves_the_old_run() {
    let mut doc = blank();
    let stamper = Stamper::new(None);
    stamper.add_watermark(&mut doc, &mark("DRAFT")).unwrap();
    let before = dump(&mut doc);
    assert!(stamper.update_watermark(&mut doc, 1, &mark("אבג")).is_err());
    let listed = stamper.list(&mut doc);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].label.as_deref(), Some("DRAFT"));
    assert_eq!(before.len(), dump(&mut doc).len());
}

#[test]
fn a_run_with_a_layer_and_a_background_are_removed_cleanly() {
    let mut doc = blank();
    let stamper = Stamper::new(None);
    let mut spec = mark("DRAFT");
    spec.layer_name = Some("Draft".into());
    spec.behind = true;
    stamper.add_watermark(&mut doc, &spec).unwrap();
    let mut back = BackgroundSpec::new(StampColor::gray(0.9));
    back.opacity = 0.5;
    stamper.add_background(&mut doc, &back).unwrap();
    assert_eq!(stamper.list(&mut doc).len(), 2);
    assert_eq!(stamper.remove_all(&mut doc), Ok(2));
    assert!(stamper.list(&mut doc).is_empty());
    let catalog = doc.catalog().unwrap();
    assert!(!catalog.as_dict().unwrap().contains_key("OCProperties"));
}

#[test]
fn tokens_page_numbers_and_dates_are_filled_in() {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R>>");
    pdf.obj(4, "<</Type /Page /Parent 2 0 R>>");
    let mut doc = open(pdf.finish());
    let spec = HeaderFooterSpec {
        footer: HeaderFooterBand::new("{page}/{pages}", "{date:d MMM yyyy} {nope}", "{file}"),
        file_name: "a.pdf".into(),
        date: Some(PdfDate {
            year: 2026,
            month: 11,
            day: 29,
            hour: 9,
            minute: 5,
            second: 0,
            offset_minutes: 0,
        }),
        ..HeaderFooterSpec::default()
    };
    let run = Stamper::new(None)
        .add_header_footer(&mut doc, &spec)
        .unwrap();
    assert_eq!(run.pages, 2);
    let listed = Stamper::new(None).list(&mut doc);
    assert_eq!(listed[0].pages, vec![0, 1]);
    let page = doc.pages()[1].clone();
    let text = String::from_utf8_lossy(&page.contents(&mut doc)).into_owned();
    assert!(text.contains("<322F32> Tj"), "{text}");
    assert!(
        text.contains("<3239204E6F762032303236207B6E6F70657D> Tj"),
        "{text}"
    );
    assert!(text.contains("<612E706466> Tj"), "{text}");
}

#[test]
fn hostile_content_and_bounds_do_not_panic() {
    let mut deep = "q ".repeat(5000);
    deep.push_str("BT BMC ".repeat(5000).as_str());
    let mut doc = page_with(&deep);
    let mut spec = mark("DRAFT");
    spec.scale = f64::NAN;
    spec.opacity = f64::NAN;
    spec.pages = Some(vec![0, usize::MAX, 7]);
    let _ = Stamper::new(None).add_watermark(&mut doc, &spec);
    let _ = Stamper::new(Some(&script_font())).add_header_footer(
        &mut doc,
        &HeaderFooterSpec {
            footer: HeaderFooterBand::new("{", "{date:}", "{date:yyyy"),
            ..HeaderFooterSpec::default()
        },
    );
    assert!(doc.save_incremental().is_ok());
}

#[test]
fn a_page_that_ends_inside_a_string_is_refused_for_a_front_stamp_and_not_changed() {
    let mut doc = page_with("BT /F1 12 Tf (never closed");
    let before = dump(&mut doc);
    let stamper = Stamper::new(None);
    assert_eq!(
        stamper.add_watermark(&mut doc, &mark("X")).err(),
        Some(StampError::Unfinished(0))
    );
    let header = HeaderFooterSpec {
        footer: HeaderFooterBand::new("", "x", ""),
        ..HeaderFooterSpec::default()
    };
    assert_eq!(
        stamper.add_header_footer(&mut doc, &header).err(),
        Some(StampError::Unfinished(0))
    );
    assert_eq!(dump(&mut doc), before);
    // A stamp behind the page is a stream of its own in front of it.
    let mut behind = mark("X");
    behind.behind = true;
    assert!(stamper.add_watermark(&mut doc, &behind).is_ok());
    // Comments and white space after the last operation are not unfinished.
    let mut fine = page_with("0 0 1 1 re f\n% done\n  ");
    assert!(stamper.add_watermark(&mut fine, &mark("X")).is_ok());
}

#[test]
fn odd_dates_and_bates_numbers_at_the_limits_do_not_panic() {
    let stamper = Stamper::new(None);
    for (year, month, day) in [
        (2026, 0, 0),
        (i32::MAX, 13, u32::MAX),
        (i32::MIN, u32::MAX, 1),
    ] {
        let mut doc = blank();
        let spec = HeaderFooterSpec {
            footer: HeaderFooterBand::new("{date:dddd ddd MMM yyyy}", "", ""),
            date: Some(PdfDate {
                year,
                month,
                day,
                hour: 0,
                minute: 0,
                second: 0,
                offset_minutes: 0,
            }),
            ..HeaderFooterSpec::default()
        };
        assert!(stamper.add_header_footer(&mut doc, &spec).is_ok());
    }
    let mut doc = blank();
    let spec = HeaderFooterSpec {
        footer: HeaderFooterBand::new("{bates}", "", ""),
        bates: Some(lazy_pdf_edit::stamp::BatesSpec::new("", "", 3, i64::MAX)),
        ..HeaderFooterSpec::default()
    };
    let run = stamper.add_header_footer(&mut doc, &spec).unwrap();
    assert_eq!(run.next_bates, i64::MAX);
}
