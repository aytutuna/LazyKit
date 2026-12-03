// The linearized files of the reference engine (testdata/pdf/optimize/optimize-output.txt, the "linearize" lines): the
// file is written byte for byte, with the second string of /ID set to zeros since it holds nothing compressed.

mod common;

use std::sync::Arc;

use common::linear::verify;
use common::{escape, golden, linearizer_kit, open};
use lazy_pdf_crypt::{PasswordOpener, Permissions, Standard, Strength};
use lazy_pdf_fonts::StandardFilters;
use lazy_pdf_syntax::{Document, Object, PdfString, Problem, SaveOptions};

fn expected(pages: &str) -> String {
    let text = golden("optimize/optimize-output.txt");
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if line == format!("> linearize {pages}") {
            return lines
                .next()
                .unwrap()
                .strip_prefix("< ")
                .unwrap()
                .to_string();
        }
    }
    panic!("no golden for {pages}");
}

fn zero_second_id(bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    // "/ID [<32 hex> <32 hex>]" appears in both trailers.
    let needle = b"/ID [<";
    let mut at = 0;
    while let Some(found) = out[at..].windows(needle.len()).position(|w| w == needle) {
        let second = at + found + needle.len() + 32 + 3;
        out[second..second + 32].fill(b'0');
        at = second + 32;
    }
    out
}

#[test]
fn the_linearized_files_are_the_references() {
    for pages in ["1", "2", "3", "6"] {
        let mut doc = open(linearizer_kit(pages.parse().unwrap()));
        let bytes = doc.save_linearized(&SaveOptions::default()).unwrap();
        assert_eq!(escape(&zero_second_id(&bytes)), expected(pages), "{pages}");
    }
}

fn text_of(doc: &mut Document) -> Vec<Vec<u8>> {
    let pages = doc.pages();
    pages.iter().map(|p| p.contents(doc)).collect()
}

/// With LAZYKIT_LINEARIZE_OUT naming a folder the file is left there for other readers.
fn keep(name: &str, file: &[u8]) {
    if let Some(folder) = std::env::var_os("LAZYKIT_LINEARIZE_OUT") {
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            std::path::Path::new(&folder).join(format!("{name}.pdf")),
            file,
        )
        .unwrap();
    }
}

fn linearize(doc: &mut Document) -> Vec<u8> {
    doc.save_linearized(&SaveOptions::default()).unwrap()
}

#[test]
fn every_kit_passes_the_viewers_checks() {
    for pages in [1, 2, 3, 4, 5, 6, 12, 41] {
        let mut doc = open(linearizer_kit(pages));
        let before = text_of(&mut doc);
        let file = linearize(&mut doc);
        keep(&format!("kit-{pages}"), &file);
        let parameters = verify(&file, None);
        assert_eq!(parameters["N"], i64::from(pages));
        let mut again = open(file);
        assert!(again.is_linearized());
        assert_eq!(text_of(&mut again), before);
        assert_eq!(again.id()[0], doc.id()[0]);
    }
}

#[test]
fn a_change_after_linearizing_is_an_update_that_still_opens() {
    let mut doc = open(linearizer_kit(5));
    let mut again = open(linearize(&mut doc));
    let info = again.trailer().get("Info").cloned().unwrap();
    let Object::Ref(info) = info else { panic!() };
    let mut changed = (*again.get(info.number).unwrap()).clone();
    if let Object::Dict(d) = &mut changed {
        d.insert(
            "Title",
            Object::String(PdfString {
                bytes: b"Edited".to_vec(),
                hex: false,
            }),
        );
    }
    again.set(info.number, changed);
    let updated = again.save_incremental().unwrap();

    let mut reopened = open(updated);
    assert!(!reopened.is_linearized());
    assert!(reopened.was_linearized());
    assert_eq!(reopened.pages().len(), 5);
    let info = reopened.get(info.number).unwrap();
    assert_eq!(
        info.as_dict().unwrap().get("Title"),
        Some(&Object::String(PdfString {
            bytes: b"Edited".to_vec(),
            hex: false
        }))
    );
    // And a linearized file can be linearized again.
    let again = reopened.save_linearized(&SaveOptions::default()).unwrap();
    verify(&again, None);
}

fn file_id() -> Vec<u8> {
    (1..=16).collect()
}

fn locked(pages: u32, user: &str, permissions: Permissions, strength: Strength) -> Vec<u8> {
    let security = Standard::create(user, "owner", permissions, strength, &file_id());
    open(linearizer_kit(pages))
        .save_rewrite(&SaveOptions {
            use_object_streams: false,
            document_id: Some(file_id()),
            security: Some(Arc::new(security)),
        })
        .unwrap()
        .bytes
}

fn open_as(bytes: Vec<u8>, password: Option<&str>) -> Result<Document, lazy_pdf_syntax::ReadError> {
    Document::open_with(
        bytes,
        Box::new(StandardFilters),
        Some(Box::new(PasswordOpener(password.map(str::to_string)))),
    )
}

#[test]
fn an_encrypted_file_stays_encrypted_under_its_own_handler() {
    for strength in [Strength::Aes256, Strength::Aes128] {
        let mut source = open_as(locked(5, "", Permissions::ALL, strength), None).unwrap();
        let before = text_of(&mut source);
        let handler = source.security().cloned();
        let file = source
            .save_linearized(&SaveOptions {
                security: handler,
                ..SaveOptions::default()
            })
            .unwrap();
        keep(&format!("encrypted-{}", strength as u8), &file);
        verify(&file, None);
        let mut again = open_as(file, None).unwrap();
        assert!(again.is_encrypted());
        assert_eq!(text_of(&mut again), before);
        assert_eq!(again.id()[0], source.id()[0]);
    }
}

#[test]
fn without_a_handler_the_output_is_open() {
    let mut source = open_as(locked(5, "", Permissions::ALL, Strength::Aes256), None).unwrap();
    let file = linearize(&mut source);
    verify(&file, None);
    let mut again = open_as(file, None).unwrap();
    assert!(!again.is_encrypted());
    assert_eq!(text_of(&mut again), text_of(&mut source));
}

#[test]
fn a_new_handler_locks_an_open_file_with_its_password() {
    let security = Standard::create(
        "user",
        "owner",
        Permissions::ALL,
        Strength::Aes256,
        &file_id(),
    );
    let file = open(linearizer_kit(4))
        .save_linearized(&SaveOptions {
            security: Some(Arc::new(security)),
            ..SaveOptions::default()
        })
        .unwrap();
    assert_eq!(
        open_as(file.clone(), None).err().map(|e| e.problem),
        Some(Problem::PasswordRequired)
    );
    verify(&file, Some("user"));
    assert_eq!(open_as(file, Some("user")).unwrap().pages().len(), 4);
}

#[test]
fn the_encryption_dictionary_stays_in_the_first_section() {
    let mut source = open_as(locked(5, "", Permissions::ALL, Strength::Aes256), None).unwrap();
    let handler = source.security().cloned();
    let file = source
        .save_linearized(&SaveOptions {
            security: handler,
            ..SaveOptions::default()
        })
        .unwrap();
    let parameters = verify(&file, None);
    let text: String = file
        .iter()
        .map(|&b| if b < 0x80 { b as char } else { '?' })
        .collect();
    let at = text.find("/Encrypt ").unwrap();
    assert!(at > 1 && at as i64 <= parameters["H0"]);
    assert!(text.replace(' ', "").contains("/Filter/Standard"));
}

#[test]
fn a_restricted_file_needs_the_owner_to_lose_its_encryption() {
    let bytes = locked(2, "", Permissions::PRINT, Strength::Aes256);
    let mut as_user = open_as(bytes.clone(), None).unwrap();
    assert_eq!(
        as_user
            .save_linearized(&SaveOptions::default())
            .err()
            .map(|e| e.problem),
        Some(Problem::PermissionDenied)
    );
    let handler = as_user.security().cloned();
    let kept = as_user
        .save_linearized(&SaveOptions {
            security: handler,
            ..SaveOptions::default()
        })
        .unwrap();
    verify(&kept, None);
    let mut as_owner = open_as(bytes, Some("owner")).unwrap();
    verify(&linearize(&mut as_owner), None);
}

fn corpus() -> Vec<std::path::PathBuf> {
    fn walk(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, found);
            } else if path.extension().is_some_and(|e| e == "pdf") {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    walk(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/pdf"),
        &mut found,
    );
    found.sort();
    found
}

#[test]
fn every_file_of_the_test_data_survives() {
    let (mut done, mut refused) = (0, 0);
    for path in corpus() {
        let name = path.display().to_string();
        let Ok(mut doc) = open_as(std::fs::read(&path).unwrap(), None) else {
            continue;
        };
        if doc.pages().is_empty() {
            continue;
        }
        let before = text_of(&mut doc);
        let options = SaveOptions {
            security: doc.security().cloned(),
            ..SaveOptions::default()
        };
        let file = match doc.save_linearized(&options) {
            Ok(file) => file,
            Err(_) => {
                refused += 1;
                continue;
            }
        };
        keep(&path.file_stem().unwrap().to_string_lossy(), &file);
        let mut again = open_as(file.clone(), None).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(again.is_linearized(), "{name}");
        assert_eq!(again.pages().len(), doc.pages().len(), "{name}");
        assert_eq!(text_of(&mut again), before, "{name}");
        if !doc.is_encrypted() {
            verify(&file, None);
        }
        done += 1;
    }
    assert!(done > 100, "{done} files, {refused} refused");
}

fn latin(text: &str) -> Vec<u8> {
    text.chars().map(|c| c as u8).collect()
}

/// Objects written one after another with no cross-reference table, for a reader that has to rebuild it.
fn loose(objects: &[String], trailer: &str) -> Vec<u8> {
    let mut file = latin("%PDF-1.4\n");
    for (i, body) in objects.iter().enumerate() {
        file.extend(latin(&format!("{} 0 obj\n{body}\nendobj\n", i + 1)));
    }
    file.extend(latin(&format!("trailer\n<<{trailer}>>\n")));
    file
}

fn plain_page(count: usize) -> Vec<String> {
    let kids: Vec<String> = (0..count).map(|i| format!("{} 0 R", 3 + i)).collect();
    let mut objects = vec![
        "<</Type /Catalog /Pages 2 0 R>>".to_string(),
        format!(
            "<</Type /Pages /Kids [{}] /Count {count} /MediaBox [0 0 100 100]>>",
            kids.join(" ")
        ),
    ];
    for _ in 0..count {
        objects.push("<</Type /Page /Parent 2 0 R>>".to_string());
    }
    objects
}

#[test]
fn a_tree_with_a_wrong_count_is_flattened_and_still_checks() {
    let mut objects = plain_page(3);
    objects[1] = objects[1].replace("/Count 3", "/Count 9");
    let mut doc = open(loose(&objects, "/Root 1 0 R"));
    let file = linearize(&mut doc);
    let parameters = verify(&file, None);
    assert_eq!(parameters["N"], 3);
}

#[test]
fn a_file_without_pages_is_an_error() {
    let mut no_pages = open(loose(&plain_page(0), "/Root 1 0 R"));
    assert!(no_pages.save_linearized(&SaveOptions::default()).is_err());
}

#[test]
fn a_page_takes_what_a_deep_chain_of_nodes_holds() {
    // 300 nodes in a row, the resources and media box at the top; the walk up stops at the reader's depth.
    let depth = 300;
    let mut objects = vec!["<</Type /Catalog /Pages 2 0 R>>".to_string()];
    for i in 0..depth {
        let mut body = format!("<</Type /Pages /Kids [{} 0 R] /Count 1", 3 + i);
        if i > 0 {
            body.push_str(&format!(" /Parent {} 0 R", 1 + i));
        } else {
            body.push_str(" /MediaBox [0 0 50 50] /Resources <</Font <</F1 900 0 R>>>>");
        }
        body.push_str(">>");
        objects.push(body);
    }
    objects.push(format!("<</Type /Page /Parent {} 0 R>>", 1 + depth));
    let mut doc = open(loose(&objects, "/Root 1 0 R"));
    let file = linearize(&mut doc);
    assert!(open(file).is_linearized());
}

#[test]
fn streams_that_share_their_bytes_cannot_make_the_file_grow_with_the_square() {
    let count = 1500;
    let refs: Vec<String> = (0..count).map(|k| format!("{} 0 R", 10 + k)).collect();
    let mut file = latin(&format!(
        "%PDF-1.4
1 0 obj
<</Type /Catalog /Pages 2 0 R /A [{}]>>
endobj
2 0 obj
<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 9 9]>>
endobj
3 0 obj
<</Type /Page /Parent 2 0 R>>
endobj
",
        refs.join(" ")
    ));
    let mut seed = 12345u32;
    for k in 0..count {
        file.extend(latin(&format!(
            "{} 0 obj\n<</Filter /DCTDecode>>\nstream\n",
            10 + k
        )));
        for _ in 0..100 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            file.push(b'a' + (seed >> 24) as u8 % 26);
        }
        file.push(b'\n');
    }
    file.extend(latin("endstream\nendobj\ntrailer\n<</Root 1 0 R>>\n"));
    let mut doc = open(file.clone());
    match doc.save_linearized(&SaveOptions::default()) {
        Ok(out) => assert!(
            out.len() < 2 * file.len(),
            "{} bytes from {}",
            out.len(),
            file.len()
        ),
        Err(e) => assert!(e.detail.contains("more than the file holds"), "{e}"),
    }
}

/// Pages that all reach the same many objects, so the walks have to visit every one of them for every page.
fn crowd(pages: usize, shared: usize) -> Vec<u8> {
    let mut objects = plain_page(pages);
    let first_shared = objects.len() + 2;
    for body in objects.iter_mut().skip(2) {
        *body = format!("<</Type /Page /Parent 2 0 R /X {} 0 R>>", first_shared - 1);
    }
    let list: Vec<String> = (0..shared)
        .map(|i| format!("{} 0 R", first_shared + i))
        .collect();
    objects.push(format!("[{}]", list.join(" ")));
    for i in 0..shared {
        objects.push(format!("<</N {i}>>"));
    }
    loose(&objects, "/Root 1 0 R")
}

#[test]
fn many_pages_over_many_shared_objects_pass_the_checks() {
    let mut doc = open(crowd(300, 300));
    let file = linearize(&mut doc);
    let parameters = verify(&file, None);
    assert_eq!(parameters["N"], 300);
}

// Every page lists each shared object it uses, which was 16 bytes a time: 750 KB of file reached 1 GB.
#[test]
fn lists_of_shared_objects_are_limited_by_the_file() {
    let started = std::time::Instant::now();
    let mut doc = open(crowd(5000, 5000));
    let result = doc.save_linearized(&SaveOptions::default());
    eprintln!("crowd of 5000 x 5000: {:?}", started.elapsed());
    let error = result.expect_err("refused");
    assert!(error.detail.contains("too large"), "{error}");
    assert!(started.elapsed().as_secs() < 30);
}

#[test]
fn a_crowd_past_the_visit_limit_is_refused_in_good_time() {
    // About 2 * pages * shared visits: more than the 100 million the walks may make.
    let started = std::time::Instant::now();
    let mut doc = open(crowd(8000, 8000));
    let result = doc.save_linearized(&SaveOptions::default());
    let took = started.elapsed();
    eprintln!(
        "crowd of 8000 x 8000: {:?} in {took:?}",
        result.as_ref().map(Vec::len).map_err(|e| e.to_string())
    );
    assert!(result.is_err());
    assert!(took.as_secs() < 120, "{took:?}");
}
