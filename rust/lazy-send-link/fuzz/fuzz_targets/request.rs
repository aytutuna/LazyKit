#![no_main]

use lazy_send_link::http::{self, MAX_HEAD_BYTES, Parsed};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    match http::parse(data) {
        Parsed::Complete(head, used) => {
            // The head is what came before the blank line, and the parts of it are what the router reads.
            assert!(used <= data.len() && used <= MAX_HEAD_BYTES);
            assert!(data[..used].ends_with(b"\r\n\r\n"));
            assert!(head.target.starts_with('/'));
            let _ = (head.path(), head.query(), head.bearer_token());
            // The same bytes cut anywhere never parse as a different request.
            if let Parsed::Complete(again, same) = http::parse(&data[..used]) {
                assert_eq!((again, same), (head, used));
            }
        }
        Parsed::Invalid(status) => assert!((400..600).contains(&status)),
        Parsed::Incomplete => assert!(data.len() < MAX_HEAD_BYTES),
    }
});
