mod common;

use common::synthetic::{self, ID, Legacy, parse};
use lazy_pdf_crypt::Standard;
use lazy_pdf_syntax::{Dict, Object, Problem, ReadError, Security};

const PLAIN: &[u8] = b"stream bytes, long enough to span blocks";

fn aes128(encrypt_metadata: bool) -> (Standard, synthetic::Built) {
    let built = synthetic::legacy(&Legacy {
        v: 4,
        r: 4,
        user: "u",
        cfm: Some("AESV2"),
        encrypt_metadata,
        ..Legacy::default()
    });
    let security = Standard::open(&built.dict, &ID, Some("u"))
        .unwrap()
        .unwrap();
    (security, built)
}

fn fails(dict: &Dict) -> ReadError {
    Standard::open(dict, &ID, Some("")).err().unwrap()
}

fn problem_of(dict: &Dict) -> Problem {
    fails(dict).problem
}

#[test]
fn xref_streams_are_never_encrypted() {
    let (security, _) = aes128(true);
    let dict = parse("<</Type /XRef /Size 3>>");

    assert_eq!(security.encrypt_stream(5, 0, PLAIN, &dict), PLAIN);
    assert_eq!(security.decrypt_stream(5, 0, PLAIN, &dict), PLAIN);
}

#[test]
fn metadata_is_clear_only_when_encrypt_metadata_is_false() {
    let metadata = parse("<</Type /Metadata /Subtype /XML>>");
    let (clear, _) = aes128(false);
    let (encrypted, _) = aes128(true);

    assert_eq!(clear.decrypt_stream(5, 0, PLAIN, &metadata), PLAIN);
    assert_eq!(clear.encrypt_stream(5, 0, PLAIN, &metadata), PLAIN);
    assert_ne!(encrypted.encrypt_stream(5, 0, PLAIN, &metadata), PLAIN);
}

#[test]
fn a_crypt_filter_naming_identity_leaves_the_stream_alone() {
    let (security, _) = aes128(true);

    for text in [
        "<</Filter /Crypt /DecodeParms <</Name /Identity>>>>",
        "<</Filter /Crypt>>",
        "<</Filter [/Crypt /FlateDecode] /DecodeParms [<</Name /Identity>> null]>>",
    ] {
        assert_eq!(security.decrypt_stream(5, 0, PLAIN, &parse(text)), PLAIN);
    }
}

#[test]
fn a_crypt_filter_naming_another_filter_uses_it() {
    let (security, built) = aes128(true);
    let data = synthetic::store_rc4(&built.key, 7, 0, PLAIN);

    let plain = security.decrypt_stream(
        7,
        0,
        &data,
        &parse("<</Filter /Crypt /DecodeParms <</Name /Rc4CF>>>>"),
    );

    assert_eq!(plain, PLAIN);
}

#[test]
fn a_crypt_filter_name_nobody_defined_falls_back_to_the_stream_filter() {
    let (security, built) = aes128(true);
    let data = synthetic::store_aes128(&built.key, 7, 0, PLAIN);

    let dict = parse("<</Filter /Crypt /DecodeParms <</Name /Nope>>>>");

    assert_eq!(security.decrypt_stream(7, 0, &data, &dict), PLAIN);
}

#[test]
fn filters_without_crypt_decrypt_with_the_stream_filter() {
    let (security, built) = aes128(true);
    let data = synthetic::store_aes128(&built.key, 7, 0, PLAIN);

    for text in [
        "<</Filter /FlateDecode>>",
        "<</Filter [/ASCII85Decode /FlateDecode]>>",
    ] {
        assert_eq!(security.decrypt_stream(7, 0, &data, &parse(text)), PLAIN);
    }
}

#[test]
fn embedded_files_use_the_embedded_file_filter() {
    let mut built = synthetic::legacy(&Legacy {
        v: 4,
        r: 4,
        user: "u",
        cfm: Some("AESV2"),
        ..Legacy::default()
    });
    built.dict.insert("EFF", Object::name("Rc4CF"));
    let security = Standard::open(&built.dict, &ID, Some("u"))
        .unwrap()
        .unwrap();
    let data = synthetic::store_rc4(&built.key, 7, 0, PLAIN);

    let file = parse("<</Type /EmbeddedFile>>");

    assert_eq!(security.decrypt_stream(7, 0, &data, &file), PLAIN);
}

#[test]
fn aes_data_too_short_for_a_block_is_empty() {
    let (security, _) = aes128(true);

    for length in [0, 5, 16, 17, 31] {
        assert!(security.decrypt_string(1, 0, &vec![0; length]).is_empty());
    }
}

#[test]
fn an_aes_trailing_partial_block_is_dropped() {
    let (security, built) = aes128(true);
    let mut data = synthetic::store_aes128(&built.key, 1, 0, PLAIN);
    data.extend_from_slice(&[1, 2, 3]);

    assert_eq!(security.decrypt_string(1, 0, &data), PLAIN);
}

#[test]
fn an_aes_bad_padding_tail_keeps_the_decrypted_blocks() {
    let (security, built) = aes128(true);
    let mut data = synthetic::store_aes128(&built.key, 1, 0, PLAIN);
    // Another cipher text block in front of the last one makes the final plain block garbage.
    let at = data.len() - 17;
    data[at] ^= 0x55;

    let plain = security.decrypt_string(1, 0, &data);

    assert_eq!(plain.len(), data.len() - 16);
    assert_eq!(plain[..16], PLAIN[..16]);
}

#[test]
fn aes_garbage_does_not_panic() {
    let (security, _) = aes128(true);
    let garbage: Vec<u8> = (0..64u32).map(|i| (i * 97 + 13) as u8).collect();

    assert!(security.decrypt_stream(1, 0, &garbage, &Dict::new()).len() <= 48);
}

#[test]
fn rc4_of_empty_data_is_empty() {
    let built = synthetic::legacy(&Legacy {
        user: "u",
        ..Legacy::default()
    });
    let security = Standard::open(&built.dict, &ID, Some("u"))
        .unwrap()
        .unwrap();

    assert!(security.decrypt_string(1, 0, &[]).is_empty());
    assert!(security.encrypt_string(1, 0, &[]).is_empty());
}

fn legacy_dict() -> Dict {
    synthetic::legacy(&Legacy::default()).dict
}

fn v4(cfm: &str, str_f: &str, stm_f: &str) -> Dict {
    synthetic::legacy(&Legacy {
        v: 4,
        r: 4,
        cfm: Some(cfm),
        str_f,
        stm_f,
        ..Legacy::default()
    })
    .dict
}

#[test]
fn another_security_handler_is_unsupported() {
    let mut dict = legacy_dict();
    dict.insert("Filter", Object::name("Adobe.PubSec"));
    assert_eq!(problem_of(&dict), Problem::Unsupported);

    dict.remove("Filter");
    assert_eq!(problem_of(&dict), Problem::Unsupported);
}

#[test]
fn an_unknown_version_or_revision_is_unsupported() {
    for (v, r) in [(0, 2), (3, 3), (6, 7), (2, 6), (5, 4)] {
        let mut dict = legacy_dict();
        dict.insert("V", Object::int(v));
        dict.insert("R", Object::int(r));
        assert_eq!(problem_of(&dict), Problem::Unsupported, "{v} {r}");
    }
}

#[test]
fn crypt_filter_methods_that_do_not_belong_are_unsupported() {
    assert_eq!(
        problem_of(&v4("AESV9", "StdCF", "StdCF")),
        Problem::Unsupported
    );
    assert_eq!(
        problem_of(&v4("AESV3", "StdCF", "StdCF")),
        Problem::Unsupported
    );

    let mut modern = synthetic::modern(6, "", "o", -4).dict;
    let Some(Object::Dict(cf)) = modern.get("CF").cloned() else {
        panic!()
    };
    let mut cf = cf;
    let mut std = Dict::new();
    std.add(lazy_pdf_syntax::Name::new("CFM"), Object::name("V2"));
    cf.insert("StdCF", Object::Dict(std));
    modern.insert("CF", Object::Dict(cf));
    assert_eq!(problem_of(&modern), Problem::Unsupported);
}

#[test]
fn a_stream_filter_missing_from_cf_is_damage() {
    assert_eq!(problem_of(&v4("AESV2", "StdCF", "Nope")), Problem::Damaged);
}

#[test]
fn missing_or_short_password_values_are_damage() {
    for key in ["O", "U"] {
        let mut dict = legacy_dict();
        dict.remove(key);
        assert_eq!(problem_of(&dict), Problem::Damaged, "missing {key}");

        let mut dict = legacy_dict();
        dict.insert(
            key,
            Object::String(lazy_pdf_syntax::PdfString {
                bytes: vec![0; 20],
                hex: true,
            }),
        );
        assert_eq!(problem_of(&dict), Problem::Damaged, "short {key}");

        let mut dict = legacy_dict();
        dict.insert(key, Object::name("NotAString"));
        assert_eq!(problem_of(&dict), Problem::Damaged, "name {key}");
    }
    for key in ["O", "U", "OE", "UE"] {
        let mut dict = synthetic::modern(6, "", "o", -4).dict;
        dict.insert(
            key,
            Object::String(lazy_pdf_syntax::PdfString {
                bytes: vec![0; 10],
                hex: true,
            }),
        );
        assert_eq!(problem_of(&dict), Problem::Damaged, "modern {key}");
    }
}

#[test]
fn aes128_with_a_short_key_is_unsupported() {
    let mut dict = v4("AESV2", "StdCF", "StdCF");
    // R 4 forces 128 bits; an R 3 file with an AES filter named in it has no such key.
    dict.insert("R", Object::int(3));
    dict.insert("Length", Object::int(64));
    dict.insert("V", Object::int(4));
    assert_eq!(problem_of(&dict), Problem::Unsupported);
}

#[test]
fn hostile_dictionaries_never_panic() {
    // Every entry swapped for something of the wrong type, one at a time.
    let wrong: [Object; 5] = [
        Object::Null,
        Object::int(-1),
        Object::name("X"),
        Object::Array(vec![Object::int(1)]),
        Object::Dict(Dict::new()),
    ];
    let bases = [
        legacy_dict(),
        v4("AESV2", "StdCF", "StdCF"),
        synthetic::modern(5, "", "o", -4).dict,
        synthetic::modern(6, "", "o", -4).dict,
    ];
    for base in bases {
        let keys: Vec<Vec<u8>> = base.entries().iter().map(|(k, _)| k.0.clone()).collect();
        for key in keys {
            let key = String::from_utf8(key).unwrap();
            for value in &wrong {
                let mut dict = base.clone();
                dict.insert(&key, value.clone());
                let _ = Standard::open(&dict, &ID, Some(""));
                let _ = Standard::open(&dict, &[], None);
            }
        }
    }
}
