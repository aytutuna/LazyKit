// What one hostile file may cost in memory. Every test here shares the counting allocator, so this file holds a single
// test and nothing runs beside it.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use common::fonts;
use lazy_office_zip::Entry;
use lazy_pdf_office::{Budget, from_word, layout, read_docx};

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let now = LIVE.fetch_add(layout.size(), Relaxed) + layout.size();
        PEAK.fetch_max(now, Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let now = LIVE.fetch_add(new_size, Relaxed) + new_size - layout.size();
        LIVE.fetch_sub(layout.size(), Relaxed);
        PEAK.fetch_max(now, Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

// The counters are global, so measurements run one at a time.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn peak_of<T>(work: impl FnOnce() -> T) -> (T, usize) {
    let before = LIVE.load(Relaxed);
    PEAK.store(before, Relaxed);
    let out = work();
    (out, PEAK.load(Relaxed) - before)
}

fn document_with(body: &str) -> Vec<u8> {
    let ns = "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"";
    let xml =
        format!("<?xml version=\"1.0\"?><w:document {ns}><w:body>{body}</w:body></w:document>");
    lazy_office_zip::make(&[
        Entry::new("word/document.xml", xml.into_bytes()),
        Entry::new(
            "[Content_Types].xml",
            "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
             <Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/></Types>",
        ),
        Entry::new(
            "_rels/.rels",
            "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
             <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/></Relationships>",
        ),
    ])
    .unwrap()
}

// The ceiling a hostile file may reach: what the budget allows for a file of 16 MB (the size where the work cap is
// reached), priced at what a unit really cost in this run. The budget's memory share is what keeps the two together.
#[test]
fn memory_stays_inside_the_ceiling() {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let ceiling = Budget::for_input(16 << 20).bytes as f64 * 1.25;
    let fonts = fonts();

    // One paragraph as long as the layout allows: refused before it holds more than the budget.
    let words = "word ".repeat(300_000);
    let data = document_with(&format!(
        "<w:p><w:r><w:t xml:space=\"preserve\">{words}</w:t></w:r></w:p>"
    ));
    let (result, peak) = peak_of(|| from_word(&data, &fonts).map(|_| ()));
    eprintln!(
        "paragraph of {} chars: {peak} bytes, {:?}",
        words.len(),
        result.is_ok()
    );
    let budget = Budget::for_input(data.len());
    assert!((peak as f64) < budget.bytes as f64 * 1.25, "{peak}");
    // At the budget's own size the peak is the budget, not a multiple of it.
    let long = "word ".repeat(1_500_000);
    let data = document_with(&format!(
        "<w:p><w:r><w:t xml:space=\"preserve\">{long}</w:t></w:r></w:p>"
    ));
    let (result, peak) = peak_of(|| from_word(&data, &fonts).map(|_| ()));
    eprintln!(
        "paragraph of {} chars: {peak} bytes, {:?}",
        long.len(),
        result.is_ok()
    );
    assert!(result.is_err());
    assert!((peak as f64) < ceiling, "{peak}");
}

// Tens of thousands of tiny elements and attributes: the tree is charged for what it holds.
#[test]
fn a_tree_of_tiny_elements_is_charged_for_its_memory() {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let tiny = "<w:r w:a=\"1\" w:b=\"2\"/>".repeat(900_000);
    let data = document_with(&format!("<w:p>{tiny}</w:p>"));
    let (result, peak) = peak_of(|| read_docx(&data).map(|_| ()));
    eprintln!(
        "{} bytes of elements: {peak} bytes, {:?}",
        tiny.len(),
        result.is_ok()
    );
    let ceiling = (192u64 << 20) as f64 + 8.0 * data.len() as f64;
    assert!((peak as f64) < ceiling * 1.5, "{peak}");
}

// Boxes that stay on their pages are charged too: one letter a line makes a box for each letter.
#[test]
fn placed_boxes_are_charged() {
    let letters = "<w:p><w:r><w:t>a b</w:t></w:r></w:p>".repeat(60_000);
    let data = document_with(&letters);
    let document = read_docx(&data).unwrap();
    let small = Budget {
        bytes: 6 << 20,
        ..Budget::for_input(data.len())
    };
    assert!(layout(&document, &fonts(), small).is_err());
}

#[test]
fn the_tree_charge_is_not_below_what_the_tree_takes() {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let count = 300_000;
    let tiny = "<w:z w:a=\"1\" w:b=\"2\"/>".repeat(count);
    let data = document_with(&format!("<w:p>{tiny}</w:p>"));
    let (result, peak) = peak_of(|| read_docx(&data).map(|_| ()));
    result.unwrap();
    let per_element = (peak - data.len() * 3) as f64 / count as f64;
    eprintln!("per element {per_element:.0} bytes");
    // The parser charges 224 and the name for an element, and 96 with the name and value for each attribute.
    assert!(per_element < (224 + 3 + 2 * (96 + 3 + 1)) as f64);
}
