mod common;

use std::sync::Arc;

use common::TestFilters;
use common::files::{File, contains, hex};
use common::synthetic::{self, ID, Legacy};
use lazy_pdf_crypt::{PasswordOpener, Permissions, Standard, Strength};
use lazy_pdf_syntax::{Document, Object, Problem, ReadError, SaveOptions, Security};

fn open_with(file: Vec<u8>, password: Option<&str>) -> Result<Document, ReadError> {
    Document::open_with(
        file,
        Box::new(TestFilters),
        Some(Box::new(PasswordOpener(password.map(String::from)))),
    )
}

fn open(file: Vec<u8>, password: &str) -> Document {
    open_with(file, Some(password)).unwrap()
}

const CONTENT: &str = "BT /F1 12 Tf 20 100 Td (Page text) Tj ET";
const TITLE: &str = "Original title";

/// A small file with a page, an info dictionary, a metadata stream and an /ID.
fn plain_file() -> Vec<u8> {
    let id = hex(&ID);
    let mut file = File::new("1.4");
    file.obj(1, "<</Type /Catalog /Pages 2 0 R /Metadata 6 0 R>>")
        .obj(
            2,
            "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300]>>",
        )
        .obj(3, "<</Type /Page /Parent 2 0 R /Contents 4 0 R>>")
        .stream(4, "", CONTENT.as_bytes())
        .obj(5, &format!("<</Title ({TITLE}) /Author <{}>>>", "4120"))
        .stream(6, "/Type /Metadata /Subtype /XML", b"<x:xmpmeta/>");
    file.finish(&format!("/Root 1 0 R /Info 5 0 R /ID [{id} {id}]"))
}

fn title(document: &mut Document) -> Vec<u8> {
    let info = document.info().unwrap();
    match info.as_dict().unwrap().get("Title") {
        Some(Object::String(s)) => s.bytes.clone(),
        other => panic!("{other:?}"),
    }
}

fn contents(document: &mut Document) -> Vec<u8> {
    let page = document.pages()[0].clone();
    page.contents(document)
}

fn secure(strength: Strength) -> Arc<dyn Security> {
    Arc::new(Standard::create(
        "user",
        "owner",
        Permissions::ALL,
        strength,
        &ID,
    ))
}

fn locked(strength: Strength, packed: bool) -> Vec<u8> {
    let mut document = Document::open(plain_file(), Box::new(TestFilters)).unwrap();
    document
        .save_rewrite(&SaveOptions {
            use_object_streams: packed,
            document_id: Some(ID.to_vec()),
            security: Some(secure(strength)),
        })
        .unwrap()
        .bytes
}

#[test]
fn a_locked_file_opens_with_its_password_and_hides_its_text() {
    for strength in [Strength::Aes256, Strength::Aes128] {
        for packed in [false, true] {
            let file = locked(strength, packed);
            assert!(!contains(&file, TITLE.as_bytes()));
            assert!(!contains(&file, b"Page text"));
            assert!(contains(&file, b"/Encrypt"));

            for password in ["user", "owner"] {
                let mut document = open(file.clone(), password);
                assert!(document.is_encrypted());
                assert_eq!(title(&mut document), TITLE.as_bytes());
                assert_eq!(contents(&mut document), CONTENT.as_bytes());
                assert!(document.repairs().is_empty());
            }
        }
    }
}

#[test]
fn the_wrong_password_is_told_from_no_way_to_open() {
    let file = locked(Strength::Aes256, false);

    for password in [None, Some("nope")] {
        let refused = open_with(file.clone(), password).err().unwrap();
        assert_eq!(refused.problem, Problem::PasswordRequired);
    }
    let refused = Document::open(file, Box::new(TestFilters)).err().unwrap();
    assert_eq!(refused.problem, Problem::Encrypted);
}

#[test]
fn the_header_version_is_raised_for_the_cipher() {
    assert!(locked(Strength::Aes128, false).starts_with(b"%PDF-1.6"));
    assert!(locked(Strength::Aes256, false).starts_with(b"%PDF-1.7"));
}

#[test]
fn the_encrypt_dictionary_is_in_the_clear_and_listed_in_the_trailer() {
    let file = locked(Strength::Aes256, false);
    let mut document = open(file, "user");

    let number = document.encrypt_number();
    assert!(number > 0);
    let object = document.get(number).unwrap();
    assert_eq!(
        object.as_dict().unwrap().to_string(),
        document.security().unwrap().dictionary().to_string()
    );
}

#[test]
fn a_kept_handler_writes_a_file_the_same_password_opens() {
    let mut document = open(locked(Strength::Aes128, false), "user");
    let before = document.id();

    let saved = document
        .save_rewrite(&SaveOptions {
            use_object_streams: true,
            security: document.security().cloned(),
            ..SaveOptions::default()
        })
        .unwrap()
        .bytes;

    let mut again = open(saved, "user");
    assert_eq!(again.id()[0], before[0]);
    assert_eq!(title(&mut again), TITLE.as_bytes());
    assert_eq!(contents(&mut again), CONTENT.as_bytes());
}

#[test]
fn saving_without_a_handler_removes_the_encryption() {
    let mut document = open(locked(Strength::Aes256, true), "owner");

    let saved = document
        .save_rewrite(&SaveOptions::default())
        .unwrap()
        .bytes;

    assert!(!contains(&saved, b"/Encrypt"));
    let mut plain = Document::open(saved, Box::new(TestFilters)).unwrap();
    assert!(!plain.is_encrypted());
    assert_eq!(title(&mut plain), TITLE.as_bytes());
    assert_eq!(contents(&mut plain), CONTENT.as_bytes());
}

#[test]
fn saving_with_another_handler_changes_the_encryption() {
    let mut document = open(locked(Strength::Aes128, false), "user");

    let saved = document
        .save_rewrite(&SaveOptions {
            security: Some(Arc::new(Standard::create(
                "new",
                "boss",
                Permissions::ALL,
                Strength::Aes256,
                &ID,
            ))),
            ..SaveOptions::default()
        })
        .unwrap()
        .bytes;

    assert_eq!(
        open_with(saved.clone(), Some("user"))
            .err()
            .unwrap()
            .problem,
        Problem::PasswordRequired
    );
    let mut again = open(saved, "new");
    assert_eq!(again.security().unwrap().revision(), 6);
    assert_eq!(title(&mut again), TITLE.as_bytes());
    assert_eq!(contents(&mut again), CONTENT.as_bytes());
}

#[test]
fn an_update_of_a_locked_file_is_locked_and_leaves_the_old_bytes() {
    for strength in [Strength::Aes256, Strength::Aes128] {
        let original = locked(strength, false);
        let mut document = open(original.clone(), "user");
        let Some(Object::Ref(info)) = document.trailer().get("Info").cloned() else {
            panic!()
        };
        match document.get_mut(info.number) {
            Some(Object::Dict(dict)) => dict.insert(
                "Title",
                Object::String(lazy_pdf_syntax::PdfString {
                    bytes: b"New secret title".to_vec(),
                    hex: false,
                }),
            ),
            other => panic!("{other:?}"),
        }
        let added = document
            .add(Object::String(lazy_pdf_syntax::PdfString {
                bytes: b"added text".to_vec(),
                hex: false,
            }))
            .unwrap();

        let saved = document.save_incremental().unwrap();

        assert_eq!(&saved[..original.len()], &original[..]);
        assert!(!contains(&saved[original.len()..], b"New secret title"));
        assert!(!contains(&saved[original.len()..], b"added text"));
        let mut again = open(saved, "user");
        assert_eq!(title(&mut again), b"New secret title");
        match again.get(added.number).as_deref() {
            Some(Object::String(s)) => assert_eq!(s.bytes, b"added text"),
            other => panic!("{other:?}"),
        }
        assert_eq!(contents(&mut again), CONTENT.as_bytes());
    }
}

#[test]
fn a_changed_stream_is_written_encrypted_by_an_update() {
    let original = locked(Strength::Aes256, false);
    let mut document = open(original.clone(), "user");
    let page = document.pages()[0].clone();
    let Some(Object::Dict(dict)) = document.get(page.reference.number).as_deref().cloned() else {
        panic!()
    };
    let Some(Object::Ref(content)) = dict.get("Contents").cloned() else {
        panic!()
    };
    let Some(Object::Stream(mut stream)) = document.get(content.number).as_deref().cloned() else {
        panic!()
    };
    stream.data = Some(b"BT (Changed page) Tj ET".to_vec());
    document.set(content.number, Object::Stream(stream));

    let saved = document.save_incremental().unwrap();

    assert!(!contains(&saved[original.len()..], b"Changed page"));
    let mut again = open(saved, "user");
    assert_eq!(contents(&mut again), b"BT (Changed page) Tj ET");
}

// A V 4 file with AES-128 strings and streams, the metadata in the clear, the /Encrypt dictionary an object of its
// own, and one stream under each crypt filter rule.
fn laid_out_file(table: bool) -> (Vec<u8>, synthetic::Built) {
    let built = synthetic::legacy(&Legacy {
        v: 4,
        r: 4,
        user: "u",
        cfm: Some("AESV2"),
        encrypt_metadata: false,
        ..Legacy::default()
    });
    let key = &built.key;
    let id = hex(&ID);
    let mut file = File::new("1.6");
    file.obj(1, "<</Type /Catalog /Pages 2 0 R /Metadata 7 0 R>>")
        .obj(
            2,
            "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300]>>",
        )
        .obj(3, "<</Type /Page /Parent 2 0 R /Contents 4 0 R>>")
        .stream(
            4,
            "",
            &synthetic::store_aes128(key, 4, 0, CONTENT.as_bytes()),
        )
        .obj(
            5,
            &format!(
                "<</Title {}>>",
                hex(&synthetic::store_aes128(key, 5, 0, b"Secret title"))
            ),
        )
        .obj(6, &built.dict.to_string())
        .stream(7, "/Type /Metadata /Subtype /XML", b"<x:xmpmeta/>")
        .stream(
            8,
            "/Filter /Crypt /DecodeParms <</Name /Rc4CF>>",
            &synthetic::store_rc4(key, 8, 0, b"rc4 data"),
        )
        .stream(
            9,
            "/Filter [/Crypt] /DecodeParms [<</Name /Identity>>]",
            b"as it is",
        )
        .obj(
            10,
            &format!(
                "<</Type /Sig /Contents <ABCD> /ByteRange [0 1 2 3] /Name {}>>",
                hex(&synthetic::store_aes128(key, 10, 0, b"Signer"))
            ),
        );
    let trailer = format!("/Root 1 0 R /Info 5 0 R /Encrypt 6 0 R /ID [{id} {id}]");
    let bytes = if table {
        file.finish(&trailer)
    } else {
        file.finish_without_table(&trailer)
    };
    (bytes, built)
}

fn check_laid_out(document: &mut Document, built: &synthetic::Built) {
    assert_eq!(title(document), b"Secret title");
    assert_eq!(contents(document), CONTENT.as_bytes());

    let encrypt = document.get(6).unwrap();
    assert_eq!(
        encrypt.as_dict().unwrap().to_string(),
        built.dict.to_string()
    );
    for (number, expected) in [
        (8u32, &b"rc4 data"[..]),
        (9, b"as it is"),
        (7, b"<x:xmpmeta/>"),
    ] {
        let Some(Object::Stream(stream)) = document.get(number).as_deref().cloned() else {
            panic!("{number}")
        };
        assert_eq!(document.stream_data(&stream).unwrap(), expected, "{number}");
    }
    let signature = document.get(10).unwrap();
    let dict = signature.as_dict().unwrap();
    assert!(matches!(dict.get("Contents"), Some(Object::String(s)) if s.bytes == [0xAB, 0xCD]));
    assert!(matches!(dict.get("Name"), Some(Object::String(s)) if s.bytes == b"Signer"));
}

#[test]
fn every_crypt_filter_rule_reads_through_a_document() {
    let (file, built) = laid_out_file(true);

    let mut document = open(file, "u");

    assert!(document.repairs().is_empty());
    check_laid_out(&mut document, &built);
}

#[test]
fn an_encrypted_file_without_a_table_is_rebuilt_and_opens() {
    let (file, built) = laid_out_file(false);

    let mut document = open(file.clone(), "u");

    assert!(document.xref_rebuilt());
    check_laid_out(&mut document, &built);
    assert_eq!(
        open_with(file, Some("wrong")).err().unwrap().problem,
        Problem::PasswordRequired
    );
}

#[test]
fn strings_inside_an_object_stream_are_not_decrypted_again() {
    let built = synthetic::modern(6, "u", "o", -4);
    let members = "6 0 <</Title (Plain inside)>>";
    let stored = synthetic::store_aes256(&built.key, members.as_bytes());
    let id = hex(&ID);
    let mut file = File::new("1.7");
    file.obj(1, "<</Type /Catalog /Pages 2 0 R>>")
        .obj(
            2,
            "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 10 10]>>",
        )
        .obj(3, "<</Type /Page /Parent 2 0 R>>")
        .obj(4, &built.dict.to_string())
        .stream(5, "/Type /ObjStm /N 1 /First 4", &stored);
    let bytes = file.finish_without_table(&format!(
        "/Root 1 0 R /Info 6 0 R /Encrypt 4 0 R /ID [{id} {id}]"
    ));

    let mut document = open(bytes, "u");

    assert_eq!(title(&mut document), b"Plain inside");
}

#[test]
fn a_file_with_old_rc4_opens_through_a_document() {
    let built = synthetic::legacy(&Legacy {
        user: "pw",
        ..Legacy::default()
    });
    let id = hex(&ID);
    let mut file = File::new("1.4");
    file.obj(1, "<</Type /Catalog /Pages 2 0 R>>")
        .obj(
            2,
            "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 10 10]>>",
        )
        .obj(3, "<</Type /Page /Parent 2 0 R /Contents 4 0 R>>")
        .stream(
            4,
            "",
            &synthetic::store_rc4(&built.key, 4, 0, CONTENT.as_bytes()),
        )
        .obj(
            5,
            &format!(
                "<</Title {}>>",
                hex(&synthetic::store_rc4(&built.key, 5, 0, b"RC4 title"))
            ),
        );
    let encrypt = built.dict.to_string();
    let bytes = file.finish(&format!(
        "/Root 1 0 R /Info 5 0 R /Encrypt {encrypt} /ID [{id} {id}]"
    ));

    let mut document = open(bytes, "pw");

    assert_eq!(title(&mut document), b"RC4 title");
    assert_eq!(contents(&mut document), CONTENT.as_bytes());
}

#[test]
fn an_encrypt_entry_that_names_nothing_usable_is_damage() {
    let id = hex(&ID);
    let mut file = File::new("1.4");
    file.obj(1, "<</Type /Catalog /Pages 2 0 R>>")
        .obj(2, "<</Type /Pages /Kids [] /Count 0>>");
    let bytes = file.finish(&format!("/Root 1 0 R /Encrypt 9 0 R /ID [{id} {id}]"));

    let refused = open_with(bytes, Some("")).err().unwrap();

    assert_eq!(refused.problem, Problem::Damaged);
}

fn no_id_file() -> Vec<u8> {
    let mut file = File::new("1.4");
    file.obj(1, "<</Type /Catalog /Pages 2 0 R>>")
        .obj(
            2,
            "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300]>>",
        )
        .obj(3, "<</Type /Page /Parent 2 0 R /Contents 4 0 R>>")
        .stream(4, "", CONTENT.as_bytes())
        .obj(5, &format!("<</Title ({TITLE})>>"));
    file.finish("/Root 1 0 R /Info 5 0 R")
}

#[test]
fn a_handler_made_for_a_file_without_an_id_still_opens_it() {
    for id in [&[][..], &ID[..]] {
        let mut document = Document::open(no_id_file(), Box::new(TestFilters)).unwrap();
        let handler = Standard::create("user", "owner", Permissions::ALL, Strength::Aes128, id);

        let saved = document
            .save_rewrite(&SaveOptions {
                security: Some(Arc::new(handler)),
                ..SaveOptions::default()
            })
            .unwrap()
            .bytes;

        for password in ["user", "owner"] {
            let mut again = open(saved.clone(), password);
            assert_eq!(title(&mut again), TITLE.as_bytes());
        }
    }
}

#[test]
fn the_id_the_handler_was_made_with_beats_the_one_given_to_the_save() {
    let mut document = Document::open(plain_file(), Box::new(TestFilters)).unwrap();
    let handler = Standard::create("user", "owner", Permissions::ALL, Strength::Aes128, &ID);

    let saved = document
        .save_rewrite(&SaveOptions {
            document_id: Some(vec![9; 16]),
            security: Some(Arc::new(handler)),
            ..SaveOptions::default()
        })
        .unwrap()
        .bytes;

    let mut again = open(saved, "user");
    assert_eq!(again.id()[0], ID);
    assert_eq!(title(&mut again), TITLE.as_bytes());
}

fn locked_with(permissions: Permissions) -> Vec<u8> {
    let mut document = Document::open(plain_file(), Box::new(TestFilters)).unwrap();
    let handler = Standard::create("user", "owner", permissions, Strength::Aes256, &ID);
    document
        .save_rewrite(&SaveOptions {
            security: Some(Arc::new(handler)),
            ..SaveOptions::default()
        })
        .unwrap()
        .bytes
}

#[test]
fn a_user_cannot_change_the_encryption_of_a_file_that_restricts_anything() {
    let file = locked_with(Permissions::PRINT);
    let mut document = open(file, "user");
    let fresh = Standard::create("a", "b", Permissions::ALL, Strength::Aes256, &ID);

    for security in [None, Some(Arc::new(fresh) as Arc<dyn Security>)] {
        let refused = document
            .save_rewrite(&SaveOptions {
                security,
                ..SaveOptions::default()
            })
            .err()
            .unwrap();
        assert_eq!(refused.problem, Problem::PermissionDenied);
    }
    // Keeping the file's own handler is allowed, and so is an update that leaves the /Encrypt entries alone.
    let kept = document
        .save_rewrite(&SaveOptions {
            security: document.security().cloned(),
            ..SaveOptions::default()
        })
        .unwrap();
    assert!(open_with(kept.bytes, Some("user")).is_ok());
    assert!(document.save_incremental().is_ok());
}

#[test]
fn the_owner_and_a_file_that_restricts_nothing_may_change_the_encryption() {
    let mut owner = open(locked_with(Permissions::PRINT), "owner");
    let plain = owner.save_rewrite(&SaveOptions::default()).unwrap();
    assert!(Document::open(plain.bytes, Box::new(TestFilters)).is_ok());

    let mut open_file = open(locked_with(Permissions::ALL), "user");
    assert!(open_file.save_rewrite(&SaveOptions::default()).is_ok());
}

#[test]
fn an_aes256_handler_leaves_the_first_id_to_the_save() {
    for given in [Some(vec![7; 16]), None] {
        let mut document = Document::open(plain_file(), Box::new(TestFilters)).unwrap();
        let handler = Standard::create("user", "owner", Permissions::ALL, Strength::Aes256, &[]);
        assert!(handler.document_id().is_none());

        let saved = document
            .save_rewrite(&SaveOptions {
                document_id: given.clone(),
                security: Some(Arc::new(handler)),
                ..SaveOptions::default()
            })
            .unwrap()
            .bytes;

        let mut again = open(saved, "user");
        assert_eq!(again.id()[0], given.unwrap_or(ID.to_vec()));
        assert_eq!(title(&mut again), TITLE.as_bytes());
    }
}

#[test]
fn an_update_cannot_lift_the_restrictions_through_the_encrypt_entries() {
    let file = locked_with(Permissions::PRINT);

    // The /Encrypt object edited.
    let mut document = open(file.clone(), "user");
    let number = document.encrypt_number();
    match document.get_mut(number) {
        Some(Object::Dict(dict)) => dict.insert("P", Object::int(-4)),
        other => panic!("{other:?}"),
    }
    let refused = document.save_incremental().err().unwrap();
    assert_eq!(refused.problem, Problem::PermissionDenied);

    // The trailer's entry pointed somewhere else.
    let mut document = open(file.clone(), "user");
    let mut copy = document.security().unwrap().dictionary().clone();
    copy.insert("P", Object::int(-4));
    let other = document.add(Object::Dict(copy)).unwrap();
    document.trailer_mut().insert("Encrypt", Object::Ref(other));
    let refused = document.save_incremental().err().unwrap();
    assert_eq!(refused.problem, Problem::PermissionDenied);

    // The owner may.
    let mut document = open(file, "owner");
    let number = document.encrypt_number();
    if let Some(Object::Dict(dict)) = document.get_mut(number) {
        dict.insert("P", Object::int(-4));
    }
    assert!(document.save_incremental().is_ok());
}

#[test]
fn a_perms_value_that_disagrees_with_p_counts_as_a_restriction() {
    let built = synthetic::modern(6, "u", "o", -4);
    let id = hex(&ID);
    let mut file = File::new("1.7");
    file.obj(1, "<</Type /Catalog /Pages 2 0 R>>")
        .obj(
            2,
            "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 10 10]>>",
        )
        .obj(3, "<</Type /Page /Parent 2 0 R>>")
        .obj(4, &built.dict.to_string());
    let bytes = file.finish(&format!("/Root 1 0 R /Encrypt 4 0 R /ID [{id} {id}]"));

    let mut user = open(bytes.clone(), "u");
    let refused = user.save_rewrite(&SaveOptions::default()).err().unwrap();
    assert_eq!(refused.problem, Problem::PermissionDenied);

    let mut owner = open(bytes, "o");
    assert!(owner.save_rewrite(&SaveOptions::default()).is_ok());
}
