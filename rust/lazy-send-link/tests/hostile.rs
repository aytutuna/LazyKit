//! A host answering input it did not ask for: oversized and malformed requests, wrong secrets,
//! too many connections, a client that stops talking.

mod common;

use common::{Events, Rig, Temp, config, guest};
use lazy_send_link::http::{self, Parsed};
use lazy_send_link::{Host, names, proto};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::client::TlsStream;

async fn connect(port: u16, pin: [u8; 32]) -> std::io::Result<TlsStream<tokio::net::TcpStream>> {
    let (config, _) = lazy_link::tls::pinned_config(pin).unwrap();
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
    let name = rustls::pki_types::ServerName::try_from("127.0.0.1").unwrap();
    tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
}

// Sends the bytes and reads what comes back until the host closes: the status and the text of the answer.
async fn raw(rig: &Rig, bytes: &[u8]) -> (u16, String) {
    let mut tls = connect(rig.port, rig.host.fingerprint()).await.unwrap();
    tls.write_all(bytes).await.unwrap();
    let mut answer = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), tls.read_to_end(&mut answer)).await;
    let text = String::from_utf8_lossy(&answer).into_owned();
    let status = text
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (status, text)
}

#[tokio::test]
async fn malformed_and_oversized_requests_get_their_status() {
    let rig = Rig::start().await;
    let (status, _) = raw(&rig, b"GET /v1/health HTTP/1.1\nHost: x\r\n\r\n").await;
    assert_eq!(status, 400);
    let (status, _) = raw(
        &rig,
        b"POST /v1/items HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n",
    )
    .await;
    assert_eq!(status, 501);
    let (status, _) = raw(&rig, b"GET /v1/health HTTP/1.0\r\nHost: x\r\n\r\n").await;
    assert_eq!(status, 505);
    let big = format!("GET /{} HTTP/1.1\r\nHost: x\r\n\r\n", "a".repeat(3000));
    assert_eq!(raw(&rig, big.as_bytes()).await.0, 414);
    let heads = format!(
        "GET / HTTP/1.1\r\nHost: x\r\nX: {}\r\n\r\n",
        "a".repeat(20_000)
    );
    assert_eq!(raw(&rig, heads.as_bytes()).await.0, 431);
    let (status, text) = raw(&rig, b"GET /nowhere HTTP/1.1\r\nHost: x\r\n\r\n").await;
    assert_eq!(status, 404);
    assert!(text.contains("Connection: close"));
    let (status, text) = raw(
        &rig,
        b"POST /v1/health HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n",
    )
    .await;
    assert_eq!(status, 405);
    assert!(text.contains("Allow: GET"));
}

#[tokio::test]
async fn an_unpaired_guest_gets_401_on_everything_but_health_and_pair() {
    let rig = Rig::start().await;
    for (method, path) in [
        ("GET", "/v1/hello"),
        ("GET", "/v1/outbox"),
        ("GET", "/v1/items/abcdefgh"),
        ("DELETE", "/v1/devices/self"),
        ("DELETE", "/v1/outbox/abcdefgh"),
        ("GET", "/v1/outbox/abcdefgh/data"),
    ] {
        let request = format!("{method} {path} HTTP/1.1\r\nHost: x\r\n\r\n");
        assert_eq!(
            raw(&rig, request.as_bytes()).await.0,
            401,
            "{method} {path}"
        );
    }
    let (status, text) = raw(&rig, b"GET /v1/health HTTP/1.1\r\nHost: x\r\n\r\n").await;
    assert_eq!(status, 200);
    assert!(text.contains("\"service\":\"lazysend\"") && text.contains("\"paired\":false"));
    // No pairing is open: refused before the body is waited for.
    let (status, text) = raw(
        &rig,
        b"POST /v1/pair HTTP/1.1\r\nHost: x\r\nContent-Length: 50\r\n\r\n",
    )
    .await;
    assert_eq!(status, 403);
    assert!(text.contains("pairingClosed"));
    let (status, _) = raw(
        &rig,
        b"POST /v1/pair HTTP/1.1\r\nHost: x\r\nContent-Length: 9000\r\n\r\n",
    )
    .await;
    assert_eq!(status, 413);
    let (status, _) = raw(&rig, b"POST /v1/pair HTTP/1.1\r\nHost: x\r\n\r\n").await;
    assert_eq!(status, 411);
}

#[tokio::test]
async fn limits_on_bodies_chunks_and_offsets_are_answered_before_anything_is_read() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let offer = rig.host.open_pairing(vec!["127.0.0.1".into()]).unwrap();
    let record = phone.pair_with_link(&offer.uri).await.unwrap();
    let auth = format!(
        "X-Device-Id: {}\r\nAuthorization: Bearer {}\r\n",
        phone.id, record.secret
    );
    let items = format!(
        "POST /v1/items HTTP/1.1\r\nHost: x\r\n{auth}Content-Length: {}\r\n\r\n",
        9 * 1024 * 1024
    );
    assert_eq!(raw(&rig, items.as_bytes()).await.0, 413);
    let no_length = format!("POST /v1/items HTTP/1.1\r\nHost: x\r\n{auth}\r\n");
    assert_eq!(raw(&rig, no_length.as_bytes()).await.0, 411);
    let chunk = format!(
        "PUT /v1/items/abcdefgh/data HTTP/1.1\r\nHost: x\r\n{auth}X-Offset: 0\r\nContent-Length: {}\r\n\r\n",
        proto::MAX_CHUNK_BYTES + 1
    );
    assert_eq!(raw(&rig, chunk.as_bytes()).await.0, 413);
    let offset = format!(
        "PUT /v1/items/abcdefgh/data HTTP/1.1\r\nHost: x\r\n{auth}X-Offset: -1\r\nContent-Length: 1\r\n\r\nx"
    );
    assert_eq!(raw(&rig, offset.as_bytes()).await.0, 400);
    let wait = format!("GET /v1/outbox?wait=abc HTTP/1.1\r\nHost: x\r\n{auth}\r\n");
    assert_eq!(raw(&rig, wait.as_bytes()).await.0, 400);
    let range = format!(
        "GET /v1/outbox/abcdefgh/data HTTP/1.1\r\nHost: x\r\n{auth}Range: bytes=0-5\r\n\r\n"
    );
    assert_eq!(raw(&rig, range.as_bytes()).await.0, 404);
    let not_json = format!(
        "POST /v1/gallery/check HTTP/1.1\r\nHost: x\r\n{auth}Content-Length: 4\r\n\r\nnope"
    );
    assert_eq!(raw(&rig, not_json.as_bytes()).await.0, 400);
    let many: Vec<String> = (0..1001).map(|i| format!("\"a{i}\"")).collect();
    let body = format!("{{\"ids\":[{}]}}", many.join(","));
    let ids = format!(
        "POST /v1/gallery/check HTTP/1.1\r\nHost: x\r\n{auth}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    assert_eq!(raw(&rig, ids.as_bytes()).await.0, 413);
}

#[tokio::test]
async fn ten_wrong_secrets_block_the_address_before_tls() {
    let rig = Rig::start().await;
    let bad = "GET /v1/hello HTTP/1.1\r\nHost: x\r\nX-Device-Id: someone-else-1\r\nAuthorization: Bearer AAAA\r\n\r\n";
    for _ in 0..10 {
        assert_eq!(raw(&rig, bad.as_bytes()).await.0, 401);
    }
    let blocked = connect(rig.port, rig.host.fingerprint()).await;
    assert!(blocked.is_err(), "the eleventh connection got through");
}

#[tokio::test]
async fn a_peer_holds_at_most_six_connections_and_a_silent_one_is_dropped() {
    let dir = Temp::new("slow");
    let mut config = config(dir.path(), Arc::new(Events::default()));
    config.options.head_timeout = Duration::from_millis(300);
    let host = Host::open(config).await.unwrap();
    let port = host
        .start(0, Some("127.0.0.1".parse().unwrap()))
        .await
        .unwrap();
    let pin = host.fingerprint();
    let mut held = Vec::new();
    for _ in 0..6 {
        held.push(connect(port, pin).await.unwrap());
    }
    // The seventh from the same address is closed before the handshake.
    assert!(connect(port, pin).await.is_err());
    // The ones that say nothing are closed when the head's time is up.
    tokio::time::sleep(Duration::from_millis(600)).await;
    let mut buf = [0u8; 16];
    let read = tokio::time::timeout(Duration::from_secs(2), held[0].read(&mut buf))
        .await
        .unwrap();
    assert!(matches!(read, Ok(0) | Err(_)));
    drop(held);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(connect(port, pin).await.is_ok());
    host.stop().await;
}

#[tokio::test]
async fn a_peer_that_is_not_on_the_network_is_closed_before_tls() {
    let dir = Temp::new("peer");
    let mut config = config(dir.path(), Arc::new(Events::default()));
    config.options.allow_peer = Some(Arc::new(|address, _| address.to_string() != "127.0.0.1"));
    let host = Host::open(config).await.unwrap();
    let port = host
        .start(0, Some("127.0.0.1".parse().unwrap()))
        .await
        .unwrap();
    assert!(connect(port, host.fingerprint()).await.is_err());
    host.stop().await;
}

// Every prefix of a request, and the request with one byte changed anywhere, parses without a panic
// and only ever as the same head or as a refusal.
#[test]
fn damaged_heads_never_panic_and_never_read_as_something_else() {
    let data = {
        let text = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../testdata/link/http-heads.json"),
        )
        .unwrap();
        serde_json::from_slice::<serde_json::Value>(&text).unwrap()
    };
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for case in data["cases"].as_array().unwrap() {
        let bytes: Vec<u8> = case["request"]
            .as_str()
            .unwrap()
            .chars()
            .map(|c| c as u8)
            .collect();
        for end in 0..=bytes.len() {
            if let Parsed::Complete(_, used) = http::parse(&bytes[..end]) {
                assert!(used <= end);
            }
        }
        for _ in 0..200 {
            let mut copy = bytes.clone();
            let at = (next() as usize) % copy.len();
            copy[at] = next() as u8;
            if let Parsed::Complete(head, used) = http::parse(&copy) {
                assert!(used <= copy.len() && head.target.starts_with('/'));
                assert!(
                    !head.method.is_empty() && head.headers.len() <= http::MAX_HEADER_COUNT + 1
                );
            }
        }
    }
}

#[test]
fn any_text_becomes_a_safe_name_and_dates_round_trip() {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let pieces = [
        "a",
        ".",
        " ",
        "/",
        "\\",
        ":",
        "\u{0}",
        "\u{202e}",
        "\u{e9}",
        "\u{1f600}",
        "NUL",
        "COM1",
        "..",
        "x".repeat(300).leak(),
    ];
    for _ in 0..2000 {
        let name: String = (0..(next() % 8))
            .map(|_| pieces[(next() as usize) % pieces.len()])
            .collect();
        let clean = names::clean_file_name(&name, "file");
        assert!(
            !clean.is_empty() && clean.len() <= names::MAX_NAME_BYTES,
            "{name:?} -> {clean:?}"
        );
        assert!(
            !clean.contains(['/', '\\', ':', '\u{0}']),
            "{name:?} -> {clean:?}"
        );
        assert!(!clean.ends_with(['.', ' ']), "{name:?} -> {clean:?}");
    }
    for _ in 0..2000 {
        let ms = (next() % 4_102_444_800_000) as i64;
        assert_eq!(names::parse_iso(&names::format_iso(ms)), Some(ms));
    }
}

async fn settled(rig: &Rig) {
    for _ in 0..100 {
        if rig.host.awaiting_approval() == 0
            && rig.events.settled.load(std::sync::atomic::Ordering::SeqCst) > 0
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!(
        "the approval never settled: {} waiting",
        rig.host.awaiting_approval()
    );
}

#[tokio::test]
async fn an_approval_that_fails_leaves_nothing_counted_and_nobody_paired() {
    let rig = Rig::start().await;
    rig.events
        .fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let offer = rig.host.open_pairing(vec!["127.0.0.1".into()]).unwrap();
    assert!(
        guest("Test iPhone")
            .pair_with_link(&offer.uri)
            .await
            .is_err()
    );
    settled(&rig).await;
    assert!(rig.host.devices().is_empty());
}

#[tokio::test]
async fn a_guest_that_hangs_up_while_the_person_decides_is_not_paired() {
    let rig = Rig::start().await;
    *rig.events.delay.lock().unwrap() = Duration::from_secs(5);
    let offer = rig.host.open_pairing(vec!["127.0.0.1".into()]).unwrap();
    let body = format!(
        "{{\"token\":\"{}\",\"phoneId\":\"abcdefgh12\",\"phoneName\":\"Gone\",\"platform\":\"windows\",\"appVersion\":\"1\"}}",
        offer.uri.token
    );
    let request = format!(
        "POST /v1/pair HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut tls = connect(rig.port, rig.host.fingerprint()).await.unwrap();
    tls.write_all(request.as_bytes()).await.unwrap();
    tls.flush().await.unwrap();
    while rig.events.asked.lock().unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let _ = tls.shutdown().await;
    drop(tls);
    // The question is still open for seconds, but the request ends as soon as the guest is gone.
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(
        rig.host.awaiting_approval(),
        0,
        "still waiting for a guest that is gone"
    );
    assert!(
        rig.host.devices().is_empty(),
        "paired with a guest that was gone"
    );
}

#[tokio::test]
async fn the_peer_check_sees_one_form_of_the_address_and_a_panic_in_it_refuses_only_that_peer() {
    let dir = Temp::new("peercheck");
    let mut config = config(dir.path(), Arc::new(Events::default()));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (log, once) = (seen.clone(), first.clone());
    config.options.allow_peer = Some(Arc::new(move |address, _| {
        log.lock().unwrap().push(address.to_string());
        assert!(
            !once.swap(false, std::sync::atomic::Ordering::SeqCst),
            "the callback fails"
        );
        true
    }));
    let host = Host::open(config).await.unwrap();
    let port = host.start(0, None).await.unwrap();
    let pin = host.fingerprint();
    assert!(connect(port, pin).await.is_err());
    assert!(connect(port, pin).await.is_ok());
    assert_eq!(*seen.lock().unwrap(), ["127.0.0.1", "127.0.0.1"]);
    host.stop().await;
}

#[tokio::test]
async fn only_a_request_that_was_asked_about_settles_an_approval() {
    let rig = Rig::start().await;
    let offer = rig.host.open_pairing(vec!["127.0.0.1".into()]).unwrap();
    let mut wrong = offer.uri.clone();
    wrong.token = lazy_send_link::proto::base64url(&[9u8; 16]);
    let stranger = guest("Stranger");
    let refused = stranger.pair_with_link(&wrong).await.unwrap_err();
    assert_eq!(refused.code(), Some("tokenInvalid"));
    assert!(rig.events.settled_ids.lock().unwrap().is_empty());
    assert_eq!(rig.host.awaiting_approval(), 0);
    let phone = guest("Test iPhone");
    phone.pair_with_link(&offer.uri).await.unwrap();
    settled(&rig).await;
    assert_eq!(*rig.events.settled_ids.lock().unwrap(), [phone.id]);
}

#[tokio::test]
async fn a_flood_is_turned_away_before_the_peer_check_is_asked() {
    let dir = Temp::new("flood");
    let mut config = config(dir.path(), Arc::new(Events::default()));
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = asked.clone();
    config.options.allow_peer = Some(Arc::new(move |_, _| {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        true
    }));
    let host = Host::open(config).await.unwrap();
    let port = host
        .start(0, Some("127.0.0.1".parse().unwrap()))
        .await
        .unwrap();
    let pin = host.fingerprint();
    let mut held = Vec::new();
    for _ in 0..6 {
        held.push(connect(port, pin).await.unwrap());
    }
    for _ in 0..10 {
        assert!(connect(port, pin).await.is_err());
    }
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 6);
    drop(held);
    host.stop().await;
}

#[tokio::test]
async fn the_check_is_told_which_local_address_the_peer_came_in_on() {
    let dir = Temp::new("local");
    let mut config = config(dir.path(), Arc::new(Events::default()));
    config.options.allow_peer = Some(Arc::new(|_, local| local.to_string() != "127.0.0.1"));
    let host = Host::open(config).await.unwrap();
    let port = host
        .start(0, Some("127.0.0.1".parse().unwrap()))
        .await
        .unwrap();
    assert!(connect(port, host.fingerprint()).await.is_err());
    host.stop().await;
}
