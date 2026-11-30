mod common;

use common::synthetic::{self, Built, ID, Legacy};
use lazy_pdf_crypt::{Permissions, Standard, Strength};
use lazy_pdf_syntax::{Dict, Object, PdfString, Problem, Security};

// V, R, key bits, crypt filter method (none before V 4 and for the cipher of V 5).
const CASES: [(i64, i64, i64, Option<&str>); 7] = [
    (1, 2, 40, None),
    (2, 3, 128, None),
    (2, 3, 64, None),
    (4, 4, 128, Some("V2")),
    (4, 4, 128, Some("AESV2")),
    (5, 5, 256, Some("AESV3")),
    (5, 6, 256, Some("AESV3")),
];

fn build(case: (i64, i64, i64, Option<&str>), user: &str, owner: &str) -> Built {
    let (v, r, bits, cfm) = case;
    if v == 5 {
        synthetic::modern(r, user, owner, -4)
    } else {
        synthetic::legacy(&Legacy {
            v,
            r,
            bits,
            user,
            owner,
            cfm,
            ..Legacy::default()
        })
    }
}

fn stored(built: &Built, cfm: Option<&str>, number: u32, generation: u16, plain: &[u8]) -> Vec<u8> {
    match cfm {
        Some("AESV3") => synthetic::store_aes256(&built.key, plain),
        Some("AESV2") => synthetic::store_aes128(&built.key, number, generation, plain),
        _ => synthetic::store_rc4(&built.key, number, generation, plain),
    }
}

fn open(dict: &Dict, password: Option<&str>) -> Option<Standard> {
    Standard::open(dict, &ID, password).unwrap()
}

#[test]
fn user_and_owner_passwords_open() {
    for case in CASES {
        let built = build(case, "user pw", "owner pw");
        let user = open(&built.dict, Some("user pw")).unwrap_or_else(|| panic!("{case:?}"));
        assert!(!user.opened_as_owner(), "{case:?}");
        assert_eq!(user.revision(), case.1 as i32);
        assert!(
            open(&built.dict, Some("owner pw"))
                .unwrap()
                .opened_as_owner()
        );
    }
}

#[test]
fn wrong_passwords_give_none() {
    for case in CASES {
        let built = build(case, "user pw", "owner pw");
        for wrong in [Some("user"), Some("user pw "), Some(""), None] {
            assert!(open(&built.dict, wrong).is_none(), "{case:?} {wrong:?}");
        }
    }
}

#[test]
fn the_empty_user_password_opens_with_none_or_empty() {
    for case in CASES {
        let built = build(case, "", "owner pw");
        assert!(!open(&built.dict, None).unwrap().opened_as_owner());
        assert!(!open(&built.dict, Some("")).unwrap().opened_as_owner());
        assert!(
            open(&built.dict, Some("owner pw"))
                .unwrap()
                .opened_as_owner()
        );
    }
}

#[test]
fn decrypts_what_a_writer_stored() {
    let plain = b"(Hello) 0 0 Td";
    for case in CASES {
        let built = build(case, "u", "o");
        let security = open(&built.dict, Some("u")).unwrap();
        let none = Dict::new();
        for (number, generation) in [(12, 0), (300, 2), (70000, 0)] {
            let data = stored(&built, case.3, number, generation, plain);
            assert_eq!(security.decrypt_string(number, generation, &data), plain);
            assert_eq!(
                security.decrypt_stream(number, generation, &data, &none),
                plain
            );
        }
    }
}

#[test]
fn encrypt_then_decrypt_round_trips() {
    let big: Vec<u8> = (0..100_000u32).map(|i| (i * 31 + i / 7) as u8).collect();
    for case in CASES {
        let built = build(case, "u", "o");
        let security = open(&built.dict, Some("u")).unwrap();
        let none = Dict::new();
        for plain in [&big[..0], &big[..1], &big[..16], &big[..17], &big[..]] {
            let stream = security.encrypt_stream(8, 0, plain, &none);
            assert_eq!(security.decrypt_stream(8, 0, &stream, &none), plain);
            let text = security.encrypt_string(9, 1, plain);
            assert_eq!(security.decrypt_string(9, 1, &text), plain);
        }
    }
}

#[test]
fn the_encrypted_form_is_what_the_spec_produces() {
    let plain = b"same bytes";
    for case in CASES {
        let built = build(case, "u", "o");
        let security = open(&built.dict, Some("u")).unwrap();

        let data = security.encrypt_string(21, 0, plain);

        if matches!(case.3, None | Some("V2")) {
            assert_eq!(data, stored(&built, case.3, 21, 0, plain), "{case:?}");
        } else {
            // AES takes a random IV, so only the size is fixed: the IV and one padded block.
            assert_eq!(data.len(), 32);
            assert_ne!(&data[16..26], plain);
        }
    }
}

#[test]
fn objects_are_keyed_by_number_and_generation() {
    let plain = b"0123456789abcdef0123";
    for case in [
        (1, 2, 40, None),
        (4, 4, 128, Some("V2")),
        (4, 4, 128, Some("AESV2")),
    ] {
        let built = build(case, "u", "o");
        let security = open(&built.dict, Some("u")).unwrap();
        let data = stored(&built, case.3, 4, 0, plain);

        assert_eq!(security.decrypt_string(4, 0, &data), plain);
        assert_ne!(security.decrypt_string(5, 0, &data), plain);
        assert_ne!(security.decrypt_string(4, 1, &data), plain);
    }
}

#[test]
fn permissions_are_read_from_p() {
    let p = 0xFFFF_F0C0u32 as i32 | 4 | 256;
    let built = synthetic::legacy(&Legacy {
        user: "u",
        p,
        ..Legacy::default()
    });

    let security = open(&built.dict, Some("u")).unwrap();

    assert_eq!(
        security.permissions(),
        Permissions::PRINT | Permissions::FILL_FORMS
    );
}

#[test]
fn permissions_of_an_owner_are_still_the_files_flags() {
    let built = synthetic::modern(6, "u", "o", 0xFFFF_F0C0u32 as i32 | 16);

    let owner = open(&built.dict, Some("o")).unwrap();

    assert!(owner.opened_as_owner());
    assert_eq!(owner.permissions(), Permissions::COPY);
}

#[test]
fn p_as_an_unsigned_number_is_the_same_as_negative() {
    let mut built = synthetic::legacy(&Legacy {
        user: "u",
        ..Legacy::default()
    });
    built.dict.insert("P", Object::int(4294967292));

    let security = open(&built.dict, Some("u")).unwrap();

    assert_eq!(security.permissions(), Permissions::ALL);
}

#[test]
fn encrypt_metadata_false_changes_the_key_and_is_reported() {
    let built = synthetic::legacy(&Legacy {
        v: 4,
        r: 4,
        user: "u",
        cfm: Some("AESV2"),
        encrypt_metadata: false,
        ..Legacy::default()
    });

    let security = open(&built.dict, Some("u")).unwrap();

    assert!(!security.encrypt_metadata());
    let plain = b"text";
    let data = synthetic::store_aes128(&built.key, 3, 0, plain);
    assert_eq!(security.decrypt_string(3, 0, &data), plain);
}

#[test]
fn encrypt_metadata_is_ignored_before_r4() {
    let mut built = synthetic::legacy(&Legacy {
        user: "u",
        ..Legacy::default()
    });
    built.dict.insert("EncryptMetadata", Object::Bool(false));

    assert!(open(&built.dict, Some("u")).unwrap().encrypt_metadata());
}

#[test]
fn strings_and_streams_can_use_different_filters() {
    let built = synthetic::legacy(&Legacy {
        v: 4,
        r: 4,
        user: "u",
        cfm: Some("AESV2"),
        stm_f: "Rc4CF",
        ..Legacy::default()
    });
    let security = open(&built.dict, Some("u")).unwrap();
    let plain = b"mixed";

    let text = synthetic::store_aes128(&built.key, 6, 0, plain);
    let stream = synthetic::store_rc4(&built.key, 6, 0, plain);
    assert_eq!(security.decrypt_string(6, 0, &text), plain);
    assert_eq!(security.decrypt_stream(6, 0, &stream, &Dict::new()), plain);
}

#[test]
fn identity_filters_leave_data_alone() {
    let built = synthetic::legacy(&Legacy {
        v: 4,
        r: 4,
        user: "u",
        cfm: Some("AESV2"),
        str_f: "Identity",
        stm_f: "Identity",
        ..Legacy::default()
    });
    let security = open(&built.dict, Some("u")).unwrap();
    let plain = b"clear";

    assert_eq!(security.decrypt_string(1, 0, plain), plain);
    assert_eq!(security.decrypt_stream(1, 0, plain, &Dict::new()), plain);
    assert_eq!(security.encrypt_string(1, 0, plain), plain);
}

#[test]
fn a_password_outside_latin1_fails_cleanly_on_legacy() {
    let built = synthetic::legacy(&Legacy {
        user: "u",
        ..Legacy::default()
    });

    assert!(open(&built.dict, Some("中文")).is_none());
}

#[test]
fn a_latin1_password_opens_legacy_files() {
    let built = synthetic::legacy(&Legacy {
        user: "café",
        ..Legacy::default()
    });

    assert!(open(&built.dict, Some("café")).is_some());
}

#[test]
fn modern_passwords_are_sasl_prepared() {
    for r in [5, 6] {
        // The file holds the prepared form "a b"; the typed one has a soft hyphen and a no-break space.
        let built = synthetic::modern(r, "a b", "o", -4);

        assert!(open(&built.dict, Some("a\u{ad}\u{a0}b")).is_some(), "R {r}");
    }
}

#[test]
fn a_modern_password_longer_than_127_bytes_is_cut() {
    let stored = "x".repeat(127);
    let built = synthetic::modern(6, &stored, "o", -4);

    assert!(open(&built.dict, Some(&format!("{stored}yyyy"))).is_some());
}

#[test]
fn an_empty_id_just_fails_the_password_check() {
    let built = synthetic::legacy(&Legacy::default());

    assert!(
        Standard::open(&built.dict, &[], Some(""))
            .unwrap()
            .is_none()
    );
}

#[test]
fn an_oversized_key_length_is_clamped() {
    let mut built = synthetic::legacy(&Legacy::default());
    built.dict.insert("Length", Object::int(100_000));

    // The clamp makes a different key, so the password fails, but the dictionary is accepted.
    assert!(Standard::open(&built.dict, &ID, Some("")).is_ok());
}

#[test]
fn a_perms_value_that_does_not_match_is_reported_and_the_file_still_opens() {
    let mut built = synthetic::modern(6, "u", "o", -4);
    built.dict.insert(
        "Perms",
        Object::String(PdfString {
            bytes: vec![0; 16],
            hex: true,
        }),
    );

    let security = open(&built.dict, Some("u")).unwrap();

    assert!(security.perms_mismatch());
}

#[test]
fn problems_are_told_apart() {
    let built = synthetic::legacy(&Legacy::default());
    let mut other = built.dict.clone();
    other.insert("Filter", Object::name("Adobe.PubSec"));
    assert_eq!(
        Standard::open(&other, &ID, None).err().unwrap().problem,
        Problem::Unsupported
    );
}

#[test]
fn permissions_raised_without_the_key_are_not_believed() {
    use lazy_pdf_syntax::Security;
    let made = Standard::create("u", "o", Permissions::PRINT, Strength::Aes256, &ID);
    let mut dict = made.dictionary().clone();
    let honest = Standard::open(&dict, &ID, Some("u")).unwrap().unwrap();
    assert!(!honest.perms_mismatch());
    assert_eq!(honest.permission_flags(), Some(Permissions::PRINT.0));

    dict.insert("P", Object::int(-4));
    let tampered = Standard::open(&dict, &ID, Some("u")).unwrap().unwrap();
    assert!(tampered.perms_mismatch());
    // What /Perms vouches for counts, not the raised /P.
    assert_eq!(tampered.permission_flags(), Some(Permissions::PRINT.0));

    // A /Perms nobody can read leaves no permissions at all.
    dict.insert(
        "Perms",
        Object::String(PdfString {
            bytes: vec![0; 16],
            hex: true,
        }),
    );
    let broken = Standard::open(&dict, &ID, Some("u")).unwrap().unwrap();
    assert_eq!(broken.permission_flags(), Some(0));
}
