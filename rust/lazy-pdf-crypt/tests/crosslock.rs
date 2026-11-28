mod common;

use std::sync::Arc;

use common::files::{File, hex};
use common::synthetic::ID;
use common::{TestFilters, data, text, unescape};
use lazy_pdf_crypt::{PasswordOpener, Permissions, Standard, Strength};
use lazy_pdf_syntax::{Document, Object, SaveOptions, Security};

// A file locked by one engine has to open in every other. The files in testdata/pdf/crypt/crosslock were locked by the
// C# engine; "crosslock.txt" lists them as "<file> <user password> <owner password> <revision>" ("-" is no password,
// the rest escaped UTF-8). The other way round, a run with LAZY_CROSSLOCK_OUT set to a folder writes what this engine
// locks, in the same layout, for the C# side to open.
const CONTENT: &str = "BT /F1 12 Tf 20 100 Td (Page text) Tj ET";
const TITLE: &str = "Original title";

fn password(word: &str) -> String {
    if word == "-" {
        String::new()
    } else {
        String::from_utf8(unescape(word)).unwrap()
    }
}

fn open(file: &[u8], password: &str) -> Document {
    Document::open_with(
        file.to_vec(),
        Box::new(TestFilters),
        Some(Box::new(PasswordOpener(Some(password.to_string())))),
    )
    .unwrap_or_else(|e| panic!("{e}"))
}

fn check(file: &[u8], password: &str, revision: i32) {
    let mut document = open(file, password);
    let security = document.security().unwrap().clone();
    assert_eq!(security.revision(), revision);
    let info = document.info().unwrap();
    match info.as_dict().unwrap().get("Title") {
        Some(Object::String(s)) => assert_eq!(s.bytes, TITLE.as_bytes()),
        other => panic!("{other:?}"),
    }
    let page = document.pages()[0].clone();
    assert_eq!(page.contents(&mut document), CONTENT.as_bytes());
}

#[test]
fn files_locked_by_the_csharp_engine_open_here() {
    let manifest = text("crypt/crosslock/crosslock.txt");
    let mut opened = 0;
    for line in manifest
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let words: Vec<&str> = line.split(' ').collect();
        let file = data(&format!("crypt/crosslock/{}", words[0]));
        let revision: i32 = words[3].parse().unwrap();
        check(&file, &password(words[1]), revision);
        check(&file, &password(words[2]), revision);
        opened += 1;
    }
    assert_eq!(opened, 8);
}

fn plain_file() -> Vec<u8> {
    let id = hex(&ID);
    let mut file = File::new("1.4");
    file.obj(1, "<</Type /Catalog /Pages 2 0 R>>")
        .obj(
            2,
            "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300]>>",
        )
        .obj(3, "<</Type /Page /Parent 2 0 R /Contents 4 0 R>>")
        .stream(4, "", CONTENT.as_bytes())
        .obj(5, &format!("<</Title ({TITLE})>>"));
    file.finish(&format!("/Root 1 0 R /Info 5 0 R /ID [{id} {id}]"))
}

fn escaped(password: &str) -> String {
    if password.is_empty() {
        return "-".into();
    }
    password
        .bytes()
        .map(|b| {
            if b > 0x20 && b < 0x7F && b != b'\\' {
                (b as char).to_string()
            } else {
                format!("\\x{b:02x}")
            }
        })
        .collect()
}

#[test]
fn files_locked_here_open_here_and_are_written_for_the_other_engines() {
    let cases = [
        ("aes256.pdf", "secret", "boss", Strength::Aes256, false),
        (
            "aes256-packed.pdf",
            "secret",
            "boss",
            Strength::Aes256,
            true,
        ),
        (
            "aes256-unicode.pdf",
            "p\u{e4}ssw\u{f6}rd \u{4e2d}",
            "b\u{f6}ss",
            Strength::Aes256,
            false,
        ),
        ("aes256-open.pdf", "", "boss", Strength::Aes256, false),
        ("aes128.pdf", "secret", "boss", Strength::Aes128, false),
        (
            "aes128-packed.pdf",
            "secret",
            "boss",
            Strength::Aes128,
            true,
        ),
        (
            "aes128-latin1.pdf",
            "caf\u{e9}",
            "boss",
            Strength::Aes128,
            false,
        ),
        ("aes128-open.pdf", "", "boss", Strength::Aes128, false),
    ];
    let out = std::env::var_os("LAZY_CROSSLOCK_OUT").map(std::path::PathBuf::from);
    let mut manifest = String::from("# file user owner revision, written by the Rust engine\n");
    for (name, user, owner, strength, packed) in cases {
        let security = Standard::create(
            user,
            owner,
            Permissions::PRINT | Permissions::COPY,
            strength,
            &ID,
        );
        let revision = security.revision();
        let mut document = Document::open(plain_file(), Box::new(TestFilters)).unwrap();
        let file = document
            .save_rewrite(&SaveOptions {
                use_object_streams: packed,
                document_id: Some(ID.to_vec()),
                security: Some(Arc::new(security)),
            })
            .unwrap()
            .bytes;

        check(&file, user, revision);
        check(&file, owner, revision);
        manifest.push_str(&format!(
            "{name} {} {} {revision}\n",
            escaped(user),
            escaped(owner)
        ));
        if let Some(out) = &out {
            std::fs::create_dir_all(out).unwrap();
            std::fs::write(out.join(name), &file).unwrap();
        }
    }
    if let Some(out) = &out {
        std::fs::write(out.join("crosslock.txt"), manifest).unwrap();
    }
}
