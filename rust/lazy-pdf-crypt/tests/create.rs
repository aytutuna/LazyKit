mod common;

use common::synthetic::{ID, parse};
use lazy_pdf_crypt::{Permissions, Standard, Strength};
use lazy_pdf_syntax::{Dict, Object, Security};

const STRENGTHS: [(Strength, i32); 2] = [(Strength::Aes256, 6), (Strength::Aes128, 4)];

// The dictionary as a file holds it: written out and read back.
fn reparsed(security: &Standard) -> Dict {
    parse(&security.dictionary().to_string())
}

fn open(dict: &Dict, id: &[u8], password: &str) -> Option<Standard> {
    Standard::open(dict, id, Some(password)).unwrap()
}

#[test]
fn a_created_file_opens_with_each_password() {
    for (strength, revision) in STRENGTHS {
        let permissions = Permissions::PRINT | Permissions::COPY;
        let created = Standard::create("user", "owner", permissions, strength, &ID);
        let dict = reparsed(&created);

        let user = open(&dict, &ID, "user").unwrap();
        let owner = open(&dict, &ID, "owner").unwrap();

        assert_eq!(created.revision(), revision);
        assert!(!user.opened_as_owner());
        assert_eq!(user.permissions(), permissions);
        assert!(owner.opened_as_owner());
        assert!(open(&dict, &ID, "other").is_none());
        assert!(open(&dict, &ID, "").is_none());
    }
}

#[test]
fn the_reader_decrypts_what_the_creator_encrypted() {
    let plain = b"BT /F1 12 Tf (text) Tj ET";
    let none = Dict::new();
    for (strength, _) in STRENGTHS {
        let created = Standard::create("user", "owner", Permissions::ALL, strength, &ID);
        let reader = open(&reparsed(&created), &ID, "user").unwrap();

        let stream = created.encrypt_stream(9, 0, plain, &none);
        assert_eq!(reader.decrypt_stream(9, 0, &stream, &none), plain);
        let text = created.encrypt_string(10, 0, plain);
        assert_eq!(reader.decrypt_string(10, 0, &text), plain);
        assert_eq!(
            created.decrypt_string(10, 0, &reader.encrypt_string(10, 0, plain)),
            plain
        );
    }
}

fn number(dict: &Dict, key: &str) -> i64 {
    dict.get(key)
        .and_then(|o| o.as_number())
        .and_then(|n| n.integer())
        .unwrap()
}

fn length(dict: &Dict, key: &str) -> usize {
    match dict.get(key) {
        Some(Object::String(s)) => s.bytes.len(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_aes256_dictionary_has_the_r6_shape() {
    let created = Standard::create("u", "o", Permissions::ALL, Strength::Aes256, &ID);
    let dict = created.dictionary();

    assert_eq!(number(dict, "V"), 5);
    assert_eq!(number(dict, "R"), 6);
    assert_eq!(length(dict, "O"), 48);
    assert_eq!(length(dict, "U"), 48);
    assert_eq!(length(dict, "OE"), 32);
    assert_eq!(length(dict, "UE"), 32);
    assert_eq!(length(dict, "Perms"), 16);
    assert!(matches!(dict.get("StmF"), Some(Object::Name(n)) if n.is("StdCF")));
}

#[test]
fn the_reserved_bits_of_p_are_set() {
    let created = Standard::create("u", "o", Permissions::NONE, Strength::Aes128, &ID);

    assert_eq!(
        number(created.dictionary(), "P"),
        0xFFFF_F0C0u32 as i32 as i64
    );
}

#[test]
fn every_permission_survives_the_trip() {
    let flags = [
        Permissions::PRINT,
        Permissions::MODIFY,
        Permissions::COPY,
        Permissions::ANNOTATE,
        Permissions::FILL_FORMS,
        Permissions::EXTRACT_FOR_ACCESSIBILITY,
        Permissions::ASSEMBLE,
        Permissions::PRINT_HIGH_QUALITY,
    ];
    for (strength, _) in STRENGTHS {
        for flag in flags {
            let created = Standard::create("u", "o", flag, strength, &ID);

            assert_eq!(
                open(&reparsed(&created), &ID, "u").unwrap().permissions(),
                flag
            );
        }
    }
}

#[test]
fn an_empty_owner_password_is_replaced_by_unknown_bytes() {
    for (strength, _) in STRENGTHS {
        let created = Standard::create("user", "", Permissions::NONE, strength, &ID);
        let dict = reparsed(&created);

        assert!(open(&dict, &ID, "").is_none());
        assert!(!open(&dict, &ID, "user").unwrap().opened_as_owner());
    }
}

#[test]
fn an_empty_user_password_opens_for_anyone() {
    for (strength, _) in STRENGTHS {
        let created = Standard::create("", "owner", Permissions::PRINT, strength, &ID);
        let dict = reparsed(&created);

        let reader = Standard::open(&dict, &ID, None).unwrap().unwrap();
        assert!(!reader.opened_as_owner());
        assert_eq!(reader.permissions(), Permissions::PRINT);
        assert!(open(&dict, &ID, "owner").unwrap().opened_as_owner());
    }
}

#[test]
fn creates_differ_and_ivs_are_fresh() {
    let a = Standard::create("u", "o", Permissions::ALL, Strength::Aes256, &ID);
    let b = Standard::create("u", "o", Permissions::ALL, Strength::Aes256, &ID);
    let plain = b"abc";

    assert_ne!(a.dictionary().to_string(), b.dictionary().to_string());
    assert_ne!(a.encrypt_string(1, 0, plain), a.encrypt_string(1, 0, plain));
}

#[test]
fn the_default_strength_is_aes256() {
    assert_eq!(Strength::default(), Strength::Aes256);
}

#[test]
fn the_aes128_key_depends_on_the_id() {
    let created = Standard::create("u", "o", Permissions::ALL, Strength::Aes128, &ID);

    assert!(open(&reparsed(&created), &[9, 9, 9], "u").is_none());
}

#[test]
fn composed_and_decomposed_passwords_both_open_aes256() {
    let created = Standard::create(
        "\u{e9}t\u{e9}",
        "o",
        Permissions::ALL,
        Strength::Aes256,
        &ID,
    );
    let dict = reparsed(&created);

    assert!(open(&dict, &ID, "\u{e9}t\u{e9}").is_some());
    assert!(open(&dict, &ID, "e\u{301}te\u{301}").is_some());
}
