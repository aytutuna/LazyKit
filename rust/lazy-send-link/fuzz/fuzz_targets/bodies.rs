#![no_main]

use lazy_send_link::proto::{
    self, ErrorBody, GalleryCheckRequest, ItemRequest, ItemState, OutboxResponse, PairRequest,
};
use lazy_send_link::{http, names};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = serde_json::from_slice::<PairRequest>(data);
    let _ = serde_json::from_slice::<GalleryCheckRequest>(data);
    let _ = serde_json::from_slice::<ItemState>(data);
    let _ = serde_json::from_slice::<OutboxResponse>(data);
    let _ = serde_json::from_slice::<ErrorBody>(data);
    if let Ok(item) = serde_json::from_slice::<ItemRequest>(data) {
        let texts = [
            &item.name,
            &item.modified,
            &item.url,
            &item.source_id,
            &item.send_id,
        ];
        for text in texts.into_iter().flatten() {
            let _ = (
                proto::is_valid_send_id(text),
                proto::is_valid_source_id(text),
                proto::is_acceptable_url(text),
            );
            if let Some(ms) = names::parse_iso(text)
                && (1..=9998).contains(&names::year_of(ms))
            {
                // A moment that was read can be written and read again.
                assert_eq!(names::parse_iso(&names::format_iso(ms)), Some(ms));
            }
        }
        if let Some(name) = &item.name {
            let clean = names::clean_file_name(name, "file");
            assert!(!clean.is_empty() && clean.len() <= names::MAX_NAME_BYTES);
            assert!(!clean.contains(['/', '\\', ':']));
            assert!(!clean.ends_with(['.', ' ']));
        }
    }
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = http::query_parameter(text, "wait");
    }
});
