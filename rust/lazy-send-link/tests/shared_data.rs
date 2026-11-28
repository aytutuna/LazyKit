//! The shared test data of testdata/link that does not need a live host: message bodies, names,
//! request heads and the rules for the fields of an item.

mod data;

use lazy_send_link::http::{self, Parsed};
use lazy_send_link::{names, proto};
use serde_json::{Value, json};

fn strings(v: &Value) -> Vec<&str> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect()
}

// A body read as the named type, with the fields the data compares; null stands for absent.
fn fields(kind: &str, body: &[u8]) -> Option<Value> {
    fn read<T: serde::de::DeserializeOwned>(body: &[u8]) -> Option<T> {
        serde_json::from_slice(body).ok()
    }
    Some(match kind {
        "PairRequest" => serde_json::to_value(read::<proto::PairRequest>(body)?).ok()?,
        "PairResponse" => serde_json::to_value(read::<proto::PairResponse>(body)?).ok()?,
        "Hello" => serde_json::to_value(read::<proto::HelloResponse>(body)?).ok()?,
        "ItemRequest" => serde_json::to_value(read::<proto::ItemRequest>(body)?).ok()?,
        "ItemState" => serde_json::to_value(read::<proto::ItemState>(body)?).ok()?,
        "ApiError" => serde_json::to_value(read::<proto::ErrorBody>(body)?).ok()?,
        "OutboxReply" => {
            let reply = read::<proto::OutboxResponse>(body)?;
            let item = |i: usize| reply.items.get(i);
            json!({
                "ids": reply.items.iter().map(|i| &i.id).collect::<Vec<_>>(),
                "kinds": reply.items.iter().map(|i| &i.kind).collect::<Vec<_>>(),
                "more": reply.more == Some(true),
                "firstText": item(0).and_then(|i| i.text.as_ref()),
                "firstClip": item(0).and_then(|i| i.clip),
                "secondUrl": item(1).and_then(|i| i.url.as_ref()),
                "thirdName": item(2).and_then(|i| i.name.as_ref()),
                "thirdSize": item(2).and_then(|i| i.size),
            })
        }
        other => panic!("unknown type {other}"),
    })
}

#[test]
fn messages_are_read_as_the_data_says() {
    let data = data::load("messages.json");
    for case in data["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let body = serde_json::to_vec(&case["json"]).unwrap();
        let got = fields(case["type"].as_str().unwrap(), &body)
            .unwrap_or_else(|| panic!("{name}: not read"));
        for (key, want) in case["expect"].as_object().unwrap() {
            let have = got.get(key).unwrap_or(&Value::Null);
            assert_eq!(have, want, "{name}: {key}");
        }
    }
    for case in data["invalid"].as_array().unwrap() {
        let body = case["body"].as_str().unwrap();
        assert!(
            fields(case["type"].as_str().unwrap(), body.as_bytes()).is_none(),
            "{}: read although it is not valid",
            case["name"]
        );
    }
}

#[test]
fn error_codes_are_the_ones_in_the_data() {
    let data = data::load("messages.json");
    let mut want = strings(&data["errorCodes"]);
    let source = include_str!("../src/proto.rs");
    let block = &source[source.find("pub mod code {").unwrap()..];
    let block = &block[..block.find("\n}\n").unwrap()];
    let mut have: Vec<&str> = block.lines().filter_map(|l| l.split('"').nth(1)).collect();
    want.sort_unstable();
    have.sort_unstable();
    assert_eq!(want, have);
}

#[test]
fn names_and_ids_are_made_safe_as_the_data_says() {
    let data = data::load("names.json");
    let max = data["maxFileNameBytes"].as_u64().unwrap() as usize;
    for case in data["cleanFileName"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap_or("");
        let clean = names::clean_file_name(name, "file");
        let label = format!("{name:?} became {clean:?}");
        assert!(
            !clean.is_empty() && clean.len() <= max,
            "{label}: empty or too long"
        );
        assert!(
            !clean.chars().any(|c| "/\\:".contains(c)
                || (c as u32) < 0x20
                || (0x7F..=0x9F).contains(&(c as u32))),
            "{label}: a separator or control character is left"
        );
        assert!(
            !clean.ends_with(['.', ' ']),
            "{label}: ends with a dot or space"
        );
        if let Some(keep) = case.get("keep").and_then(Value::as_str) {
            assert!(clean.ends_with(keep), "{label}: lost {keep}");
        }
        if let Some(exact) = case.get("exact").and_then(Value::as_str) {
            assert_eq!(clean, exact);
        }
    }
    for id in strings(&data["validIds"]) {
        assert!(proto::is_valid_id(id), "id {id} refused");
    }
    for id in strings(&data["invalidIds"]) {
        assert!(!proto::is_valid_id(id), "id {id} accepted");
    }
}

#[test]
fn request_heads_are_read_as_the_data_says() {
    let data = data::load("http-heads.json");
    for case in data["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        // The text is Latin-1 on the wire: one byte for each character.
        let bytes: Vec<u8> = case["request"]
            .as_str()
            .unwrap()
            .chars()
            .map(|c| c as u8)
            .collect();
        let parsed = http::parse(&bytes);
        match (case["result"].as_str().unwrap(), parsed) {
            ("incomplete", Parsed::Incomplete) => {}
            ("invalid", Parsed::Invalid(status)) => {
                assert_eq!(
                    u64::from(status),
                    case["status"].as_u64().unwrap(),
                    "{name}"
                );
            }
            ("complete", Parsed::Complete(head, used)) => {
                assert_eq!(head.method, case["method"].as_str().unwrap(), "{name}");
                assert_eq!(head.path(), case["path"].as_str().unwrap(), "{name}");
                assert_eq!(head.query(), case["query"].as_str().unwrap(), "{name}");
                assert_eq!(
                    head.content_length,
                    case["contentLength"].as_u64(),
                    "{name}"
                );
                assert_eq!(
                    head.expects_continue,
                    case["expectsContinue"].as_bool().unwrap(),
                    "{name}"
                );
                assert_eq!(head.bearer_token(), case["bearer"].as_str(), "{name}");
                let rest: String = bytes[used..].iter().map(|&b| b as char).collect();
                assert_eq!(
                    rest,
                    case.get("rest").and_then(Value::as_str).unwrap_or(""),
                    "{name}"
                );
            }
            (want, got) => panic!("{name}: expected {want}, got {got:?}"),
        }
    }
}

#[test]
fn the_fields_of_an_item_follow_the_rules_in_the_data() {
    let data = data::load("item-rules.json");
    for id in strings(&data["sendIds"]["valid"]) {
        assert!(proto::is_valid_send_id(id), "send id {id:?} refused");
    }
    for id in strings(&data["sendIds"]["invalid"]) {
        assert!(!proto::is_valid_send_id(id), "send id {id:?} accepted");
    }
    for id in strings(&data["sourceIds"]["valid"]) {
        assert!(proto::is_valid_source_id(id), "source id {id:?} refused");
    }
    for id in strings(&data["sourceIds"]["invalid"]) {
        assert!(!proto::is_valid_source_id(id), "source id {id:?} accepted");
    }
    for url in strings(&data["urls"]["valid"]) {
        assert!(proto::is_acceptable_url(url), "{url:?} refused");
    }
    for url in strings(&data["urls"]["invalid"]) {
        assert!(!proto::is_acceptable_url(url), "{url:?} accepted");
    }
    for case in data["dates"].as_array().unwrap() {
        assert_eq!(
            names::parse_iso(case["text"].as_str().unwrap()),
            case["ms"].as_i64(),
            "{}",
            case["text"]
        );
    }
}
