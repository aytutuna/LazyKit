//! The Rust host and guest against each other on the loopback.

mod common;

use common::{Rig, Temp, guest, pattern};
use lazy_link::{match_code, spaced};
use lazy_send_link::client::{Credentials, LinkClient};
use lazy_send_link::guest::{
    Connector, FileOptions, GalleryAsset, Received, Receiver, Sender, Taken,
};
use lazy_send_link::store::{GalleryIndex, system_clock};
use lazy_send_link::{Guest, HostRecord, proto};
use std::sync::Arc;
use std::time::Duration;

async fn pair(rig: &Rig, guest: &Guest) -> HostRecord {
    let offer = rig.host.open_pairing(vec!["127.0.0.1".into()]).unwrap();
    guest.pair_with_link(&offer.uri).await.unwrap()
}

fn sender(record: HostRecord, guest: &Guest) -> Sender {
    Sender::new(Connector::new(record, &guest.id))
        .with_retry_delays(vec![Duration::from_millis(50); 4])
}

#[tokio::test]
async fn pairing_by_link_gives_a_secret_that_opens_the_other_routes() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let record = pair(&rig, &phone).await;
    assert_eq!(record.id, rig.host.desktop_id());
    assert_eq!(record.fingerprint, rig.host.fingerprint());
    let client = LinkClient::new(
        "127.0.0.1",
        rig.port,
        Some(record.fingerprint),
        Some(Credentials {
            device_id: phone.id.clone(),
            secret: record.secret.clone(),
        }),
    )
    .unwrap();
    let hello = client.hello().await.unwrap();
    assert_eq!(hello.desktop_name, "Test PC");
    assert_eq!(rig.host.devices().len(), 1);
    assert_eq!(rig.events.paired.lock().unwrap().len(), 1);

    let wrong = LinkClient::new(
        "127.0.0.1",
        rig.port,
        Some(record.fingerprint),
        Some(Credentials {
            device_id: phone.id.clone(),
            secret: proto::base64url(&[7u8; 32]),
        }),
    )
    .unwrap();
    assert_eq!(wrong.hello().await.unwrap_err().status(), Some(401));
}

#[tokio::test]
async fn a_wrong_key_is_refused_before_anything_is_sent() {
    let rig = Rig::start().await;
    let client = LinkClient::new("127.0.0.1", rig.port, Some([9u8; 32]), None).unwrap();
    assert!(client.health().await.is_err());
}

#[tokio::test]
async fn pairing_by_short_code_shows_the_same_match_digits_on_both_sides() {
    let rig = Rig::start().await;
    let phone = guest("Test Android");
    let offer = rig.host.open_pairing(vec!["127.0.0.1".into()]).unwrap();
    let shown = std::sync::Mutex::new(String::new());
    let record = phone
        .pair_with_code(
            &["127.0.0.1".into()],
            rig.port,
            &offer.short_code.to_lowercase(),
            |digits| {
                *shown.lock().unwrap() = digits;
                async { true }
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*shown.lock().unwrap(), offer.match_code);
    assert_eq!(rig.events.asked.lock().unwrap()[0].1, offer.match_code);
    assert_eq!(record.fingerprint, rig.host.fingerprint());
    assert_eq!(spaced(&offer.match_code).len(), 7);
    assert_eq!(
        match_code(&rig.host.fingerprint(), &offer.short_code),
        offer.match_code
    );
}

#[tokio::test]
async fn saying_no_to_the_match_digits_sends_nothing_and_a_declined_pairing_stores_nothing() {
    let rig = Rig::start().await;
    let phone = guest("Test Android");
    let offer = rig.host.open_pairing(vec!["127.0.0.1".into()]).unwrap();
    let answer = phone
        .pair_with_code(
            &["127.0.0.1".into()],
            rig.port,
            &offer.short_code,
            |_| async { false },
        )
        .await
        .unwrap();
    assert!(answer.is_none());
    assert!(rig.events.asked.lock().unwrap().is_empty());

    *rig.events.approve.lock().unwrap() = Some(false);
    let err = phone.pair_with_link(&offer.uri).await.unwrap_err();
    assert_eq!(err.code(), Some("declined"));
    assert!(rig.host.devices().is_empty());
}

#[tokio::test]
async fn a_used_or_closed_session_answers_pairing_closed() {
    let rig = Rig::start().await;
    let offer = rig.host.open_pairing(vec!["127.0.0.1".into()]).unwrap();
    let first = guest("One");
    first.pair_with_link(&offer.uri).await.unwrap();
    // A used session is no longer shown, so the host answers as it does for a closed one.
    let second = guest("Two").pair_with_link(&offer.uri).await.unwrap_err();
    assert_eq!(second.code(), Some("pairingClosed"));
    let fresh = rig.host.open_pairing(vec!["127.0.0.1".into()]).unwrap();
    rig.host.close_pairing();
    let closed = guest("Three").pair_with_link(&fresh.uri).await.unwrap_err();
    assert_eq!(closed.code(), Some("pairingClosed"));
}

#[tokio::test]
async fn text_and_links_arrive_once_even_when_sent_twice_with_one_send_id() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let record = pair(&rig, &phone).await;
    let mut send = sender(record.clone(), &phone);
    send.send_text("hello there", true).await.unwrap();
    send.send_link("https://example.com/a", false)
        .await
        .unwrap();
    let history = rig.host.history();
    assert_eq!(history.len(), 2);
    assert_eq!(history[1].text.as_deref(), Some("hello there"));
    assert_eq!(history[1].clip, Some(true));
    assert_eq!(history[0].url.as_deref(), Some("https://example.com/a"));

    let client = Connector::new(record, &phone.id).connect().await.unwrap();
    let request = proto::ItemRequest {
        kind: "text".into(),
        text: Some("again".into()),
        send_id: Some("abcdefghijklmnop".into()),
        ..Default::default()
    };
    let first = client.post_item(&request).await.unwrap();
    let again = client.post_item(&request).await.unwrap();
    assert_eq!(first.id, again.id);
    assert!(again.done);
    assert_eq!(rig.host.history().len(), 3);
    let other_kind = proto::ItemRequest {
        kind: "link".into(),
        url: Some("https://x.test".into()),
        ..request
    };
    assert_eq!(
        client.post_item(&other_kind).await.unwrap_err().code(),
        Some("badRequest")
    );
}

#[tokio::test]
async fn refused_items_get_their_codes() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let record = pair(&rig, &phone).await;
    let client = Connector::new(record, &phone.id).connect().await.unwrap();
    let post = |item: proto::ItemRequest| {
        let client = &client;
        async move { client.post_item(&item).await.unwrap_err() }
    };
    let text = |t: &str| proto::ItemRequest {
        kind: "text".into(),
        text: Some(t.into()),
        ..Default::default()
    };
    assert_eq!(post(text("")).await.code(), Some("badRequest"));
    assert_eq!(
        post(text(&"a".repeat(proto::MAX_TEXT_BYTES + 1)))
            .await
            .status(),
        Some(413)
    );
    let link = proto::ItemRequest {
        kind: "link".into(),
        url: Some("ftp://x.test/a".into()),
        ..Default::default()
    };
    assert_eq!(post(link).await.code(), Some("badRequest"));
    let bad_send_id = proto::ItemRequest {
        send_id: Some("short".into()),
        ..text("x")
    };
    assert_eq!(post(bad_send_id).await.code(), Some("badRequest"));
    let kind = proto::ItemRequest {
        kind: "video".into(),
        ..Default::default()
    };
    assert_eq!(post(kind).await.code(), Some("badRequest"));
    assert_eq!(
        client
            .item_state("00000000000000000000000000000000")
            .await
            .unwrap_err()
            .status(),
        Some(404)
    );
}

#[tokio::test]
async fn a_file_goes_up_in_chunks_and_lands_whole_with_its_time() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let record = pair(&rig, &phone).await;
    let src = Temp::new("src");
    let data = pattern(3_000_000);
    let path = src.path().join("report.bin");
    std::fs::write(&path, &data).unwrap();
    let modified = lazy_send_link::names::parse_iso("2025-06-01T12:00:00Z").unwrap();
    let mut send = sender(record, &phone).with_chunk_bytes(1_000_000);
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    let report = move |n: u64| log.lock().unwrap().push(n);
    let state = send
        .send_file(
            &path,
            FileOptions {
                modified: Some(modified),
                ..Default::default()
            },
            Some(&report),
        )
        .await
        .unwrap();
    assert!(state.done);
    let landed = rig.received().join("Test iPhone").join("report.bin");
    assert_eq!(std::fs::read(&landed).unwrap(), data);
    let time = std::fs::metadata(&landed).unwrap().modified().unwrap();
    assert_eq!(
        time.duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64,
        modified
    );
    assert_eq!(seen.lock().unwrap().last(), Some(&3_000_000));
    assert_eq!(rig.events.files.lock().unwrap().len(), 1);
    // Parts and a second file of the same name do not collide.
    let again = send
        .send_file(&path, FileOptions::default(), None)
        .await
        .unwrap();
    assert!(again.done);
    assert!(
        rig.received()
            .join("Test iPhone")
            .join("report (2).bin")
            .exists()
    );
}

#[tokio::test]
async fn a_wrong_chunk_offset_answers_where_to_continue_and_a_bad_hash_removes_the_file() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let record = pair(&rig, &phone).await;
    let client = Connector::new(record, &phone.id).connect().await.unwrap();
    let data = pattern(1000);
    let request = proto::ItemRequest {
        kind: "file".into(),
        name: Some("a.bin".into()),
        size: Some(1000),
        sha256: Some(proto::hex(&sha2_of(&data))),
        ..Default::default()
    };
    let state = client.post_item(&request).await.unwrap();
    assert_eq!(state.offset, 0);
    assert!(!state.done);
    let mismatch = client
        .put_chunk(&state.id, 300, &data[300..])
        .await
        .unwrap_err();
    assert_eq!(mismatch.code(), Some("offsetMismatch"));
    let half = client.put_chunk(&state.id, 0, &data[..400]).await.unwrap();
    assert_eq!(half.offset, 400);
    assert!(!half.done);
    assert_eq!(client.item_state(&state.id).await.unwrap().offset, 400);
    let mut wrong = data[400..].to_vec();
    wrong[0] ^= 1;
    let err = client.put_chunk(&state.id, 400, &wrong).await.unwrap_err();
    assert_eq!(err.code(), Some("hashMismatch"));
    assert_eq!(err.status(), Some(422));
    assert_eq!(
        client.item_state(&state.id).await.unwrap_err().status(),
        Some(404)
    );
    let beyond = client
        .post_item(&proto::ItemRequest {
            sha256: None,
            ..request.clone()
        })
        .await
        .unwrap();
    assert_eq!(
        client
            .put_chunk(&beyond.id, 0, &pattern(1001))
            .await
            .unwrap_err()
            .code(),
        Some("badRequest")
    );
}

fn sha2_of(data: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(data).into()
}

#[tokio::test]
async fn a_repeated_send_id_for_a_file_resumes_and_a_finished_one_adds_nothing() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let record = pair(&rig, &phone).await;
    let src = Temp::new("src");
    let data = pattern(2_000_000);
    let path = src.path().join("big.bin");
    std::fs::write(&path, &data).unwrap();
    let client = Connector::new(record.clone(), &phone.id)
        .connect()
        .await
        .unwrap();
    let request = proto::ItemRequest {
        kind: "file".into(),
        name: Some("big.bin".into()),
        size: Some(data.len() as i64),
        sha256: Some(proto::hex(&sha2_of(&data))),
        send_id: Some("resume-this-send-1".into()),
        ..Default::default()
    };
    let first = client.post_item(&request).await.unwrap();
    client
        .put_chunk(&first.id, 0, &data[..1_200_000])
        .await
        .unwrap();
    // The app was closed; the next run posts the same send id and is told where to go on.
    let resumed = client.post_item(&request).await.unwrap();
    assert_eq!(resumed.id, first.id);
    assert_eq!(resumed.offset, 1_200_000);
    assert!(!resumed.done);
    let done = client
        .put_chunk(&resumed.id, 1_200_000, &data[1_200_000..])
        .await
        .unwrap();
    assert!(done.done);
    let repeat = client.post_item(&request).await.unwrap();
    assert!(repeat.done);
    assert_eq!(repeat.id, first.id);
    assert_eq!(
        std::fs::read_dir(rig.received().join("Test iPhone"))
            .unwrap()
            .count(),
        1
    );
    let different = proto::ItemRequest {
        size: Some(5),
        ..request
    };
    assert_eq!(
        client.post_item(&different).await.unwrap_err().code(),
        Some("badRequest")
    );
}

#[tokio::test]
async fn a_gallery_is_checked_filed_by_month_and_never_sent_twice() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let record = pair(&rig, &phone).await;
    let src = Temp::new("src");
    let taken = lazy_send_link::names::parse_iso("2026-03-15T10:20:30Z").unwrap();
    let assets: Vec<GalleryAsset> = (0..5)
        .map(|i| {
            let path = src.path().join(format!("IMG_{i}.jpg"));
            std::fs::write(&path, pattern(1000 + i)).unwrap();
            GalleryAsset {
                source_id: format!("asset-{i}"),
                path,
                taken: Some(taken),
            }
        })
        .collect();
    let mut send = sender(record.clone(), &phone);
    let summary = send.send_gallery(&assets, None).await.unwrap();
    assert_eq!((summary.sent, summary.already_there), (5, 0));
    let month = rig
        .received()
        .join("Test iPhone")
        .join("Gallery")
        .join("2026-03");
    assert_eq!(std::fs::read_dir(&month).unwrap().count(), 5);
    let time = std::fs::metadata(month.join("IMG_0.jpg"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(
        time.duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64,
        taken
    );

    let again = send.send_gallery(&assets, None).await.unwrap();
    assert_eq!((again.sent, again.already_there), (0, 5));
    // The index outlives forgetting the phone, so pairing again does not send it twice.
    assert!(rig.host.remove_device(&phone.id).await);
    let record = pair(&rig, &phone).await;
    let after = sender(record, &phone)
        .send_gallery(&assets, None)
        .await
        .unwrap();
    assert_eq!((after.sent, after.already_there), (0, 5));
}

#[tokio::test]
async fn the_outbox_hands_text_links_and_files_to_a_guest_that_acknowledges_them() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let record = pair(&rig, &phone).await;
    let src = Temp::new("src");
    let path = src.path().join("photo.jpg");
    std::fs::write(&path, pattern(700_000)).unwrap();
    let taken = lazy_send_link::names::parse_iso("2026-02-03T04:05:06Z").unwrap();
    rig.host
        .queue_text(&phone.id, "from the computer", true)
        .unwrap();
    rig.host
        .queue_link(&phone.id, "https://example.com/x", false)
        .unwrap();
    rig.host
        .queue_file(
            &phone.id,
            &path,
            Some("image/jpeg"),
            Some("host-asset-1"),
            Some(taken),
            false,
        )
        .unwrap();
    assert!(
        rig.host
            .queue_link(&phone.id, "javascript:alert(1)", false)
            .is_err()
    );

    let dest = Temp::new("dest");
    let index = Arc::new(GalleryIndex::open(dest.path().join("guest-index")));
    let mut receiver = Receiver::new(
        dest.path().join("got"),
        index,
        &record.id,
        system_clock(),
        Arc::new(|_| 0),
    );
    let client = Connector::new(record, &phone.id).connect().await.unwrap();
    let (batch, more) = receiver.collect_vec(&client, "Test PC", 0).await;
    let got = items_of(batch);
    assert_eq!(got.len(), 3);
    assert!(!more.unwrap());
    assert!(rig.host.outbox().pending(&phone.id).is_empty());
    let file = got.iter().find_map(|r| match r {
        lazy_send_link::guest::Received::File {
            path, source_id, ..
        } => Some((path.clone(), source_id.clone())),
        _ => None,
    });
    let (file, source) = file.unwrap();
    assert_eq!(source.as_deref(), Some("host-asset-1"));
    assert!(
        file.starts_with(
            dest.path()
                .join("got")
                .join("Test PC")
                .join("Gallery")
                .join("2026-02")
        )
    );
    assert_eq!(std::fs::read(&file).unwrap(), pattern(700_000));
    let time = std::fs::metadata(&file).unwrap().modified().unwrap();
    assert_eq!(
        time.duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64,
        taken
    );

    // The host queues the same asset again: it is only acknowledged.
    rig.host
        .queue_file(
            &phone.id,
            &path,
            None,
            Some("host-asset-1"),
            Some(taken),
            false,
        )
        .unwrap();
    let (again, _) = receiver.collect_vec(&client, "Test PC", 0).await;
    assert!(again.is_empty());
    assert!(rig.host.outbox().pending(&phone.id).is_empty());
}

#[tokio::test]
async fn a_long_poll_wakes_when_something_is_queued() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let record = pair(&rig, &phone).await;
    let client = Connector::new(record, &phone.id).connect().await.unwrap();
    let host = &rig.host;
    let id = phone.id.clone();
    let (answer, _) = tokio::join!(client.outbox(10), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        host.queue_text(&id, "late", false).unwrap();
    });
    assert_eq!(answer.unwrap().items.len(), 1);
    let empty = client.outbox(0).await.unwrap();
    assert_eq!(empty.items.len(), 1);
}

#[tokio::test]
async fn a_download_resumes_with_a_range_and_a_changed_file_is_refused() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let record = pair(&rig, &phone).await;
    let src = Temp::new("src");
    let path = src.path().join("movie.bin");
    let data = pattern(100_000);
    std::fs::write(&path, &data).unwrap();
    let item = rig
        .host
        .queue_file(&phone.id, &path, None, None, None, false)
        .unwrap();
    let client = Connector::new(record, &phone.id).connect().await.unwrap();
    let mut rest = client.download(&item.id, 60_000).await.unwrap();
    assert_eq!(rest.status, 206);
    assert_eq!(rest.size, Some(100_000));
    let mut got = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        let n = rest.read(&mut buffer).await.unwrap();
        if n == 0 {
            break;
        }
        got.extend_from_slice(&buffer[..n]);
    }
    assert_eq!(got, data[60_000..]);
    assert_eq!(
        client
            .download(&item.id, 100_000)
            .await
            .err()
            .unwrap()
            .code(),
        Some("rangeNotSatisfiable")
    );
    std::fs::write(&path, pattern(10)).unwrap();
    assert_eq!(
        client.download(&item.id, 0).await.err().unwrap().code(),
        Some("changed")
    );
}

#[tokio::test]
async fn forgetting_yourself_drops_what_was_queued_and_begun() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let record = pair(&rig, &phone).await;
    let client = Connector::new(record, &phone.id).connect().await.unwrap();
    rig.host.queue_text(&phone.id, "waiting", false).unwrap();
    let begun = client
        .post_item(&proto::ItemRequest {
            kind: "file".into(),
            name: Some("x.bin".into()),
            size: Some(10),
            ..Default::default()
        })
        .await
        .unwrap();
    client.forget_self().await.unwrap();
    assert!(rig.host.devices().is_empty());
    assert!(rig.host.outbox().pending(&phone.id).is_empty());
    assert_eq!(rig.events.removed.lock().unwrap().len(), 1);
    assert_eq!(
        client.item_state(&begun.id).await.unwrap_err().status(),
        Some(401)
    );
    assert!(rig.host.inbox().in_progress().is_empty());
}

#[tokio::test]
async fn the_host_stops_and_starts_again_with_its_state_kept() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let record = pair(&rig, &phone).await;
    rig.host.stop().await;
    assert!(rig.host.port().is_none());
    let port = rig
        .host
        .start(0, Some("127.0.0.1".parse().unwrap()))
        .await
        .unwrap();
    let client = LinkClient::new(
        "127.0.0.1",
        port,
        Some(record.fingerprint),
        Some(Credentials {
            device_id: phone.id.clone(),
            secret: record.secret,
        }),
    )
    .unwrap();
    assert!(client.hello().await.is_ok());
}

#[tokio::test]
async fn one_listener_answers_on_ipv4_and_ipv6() {
    let dir = Temp::new("dual");
    let host = lazy_send_link::Host::open(common::config(
        dir.path(),
        Arc::new(common::Events::default()),
    ))
    .await
    .unwrap();
    let port = host.start(0, None).await.unwrap();
    let fingerprint = host.fingerprint();
    let v4 = LinkClient::new("127.0.0.1", port, Some(fingerprint), None).unwrap();
    assert!(v4.health().await.is_ok());
    // A machine without an IPv6 loopback has nothing to test here.
    if tokio::net::TcpListener::bind("[::1]:0").await.is_ok() {
        let v6 = LinkClient::new("::1", port, Some(fingerprint), None).unwrap();
        assert!(v6.health().await.is_ok());
    }
    host.stop().await;
}

fn items_of(taken: Vec<Taken>) -> Vec<Received> {
    taken
        .into_iter()
        .filter_map(|t| match t {
            Taken::Item(item) => Some(item),
            Taken::Failed { .. } => None,
        })
        .collect()
}

fn receiver_in(dir: &Temp, host_id: &str) -> Receiver {
    let index = Arc::new(GalleryIndex::open(dir.path().join("guest-index")));
    Receiver::new(
        dir.path().join("got"),
        index,
        host_id,
        system_clock(),
        Arc::new(|_| 0),
    )
}

#[tokio::test]
async fn a_file_that_changed_after_it_was_queued_is_reported_and_does_not_block_the_rest() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let record = pair(&rig, &phone).await;
    let src = Temp::new("src");
    let path = src.path().join("edited.bin");
    std::fs::write(&path, pattern(5000)).unwrap();
    rig.host.queue_text(&phone.id, "first", false).unwrap();
    rig.host
        .queue_file(&phone.id, &path, None, None, None, false)
        .unwrap();
    rig.host.queue_text(&phone.id, "last", false).unwrap();
    std::fs::write(&path, pattern(10)).unwrap();

    let dest = Temp::new("dest");
    let mut receiver = receiver_in(&dest, &record.id);
    let client = Connector::new(record, &phone.id).connect().await.unwrap();
    let (taken, more) = receiver.collect_vec(&client, "Test PC", 0).await;
    assert!(!more.unwrap());
    assert_eq!(taken.len(), 3);
    assert!(matches!(&taken[0], Taken::Item(Received::Text { text, .. }) if text == "first"));
    assert!(matches!(&taken[1], Taken::Failed { why, .. } if why.contains("changed")));
    assert!(matches!(&taken[2], Taken::Item(Received::Text { text, .. }) if text == "last"));
    assert!(rig.host.outbox().pending(&phone.id).is_empty());
    let (again, more) = receiver.collect_vec(&client, "Test PC", 0).await;
    assert!(again.is_empty() && !more.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_text_whose_acknowledgement_was_lost_is_not_delivered_twice() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let record = pair(&rig, &phone).await;
    rig.host.queue_text(&phone.id, "once", false).unwrap();
    let dest = Temp::new("dest");
    let mut receiver = receiver_in(&dest, &record.id);
    let client = Connector::new(record.clone(), &phone.id)
        .connect()
        .await
        .unwrap();
    let mut delivered = 0;
    let handle = tokio::runtime::Handle::current();
    let host = &rig.host;
    let first = receiver
        .collect(&client, "Test PC", 0, &mut |t| {
            delivered += usize::from(matches!(t, Taken::Item(_)));
            // The host goes away before the acknowledgement is sent.
            tokio::task::block_in_place(|| handle.block_on(host.stop()));
        })
        .await;
    assert!(first.is_err());
    assert_eq!(rig.host.outbox().pending(&phone.id).len(), 1);
    let port = rig
        .host
        .start(0, Some("127.0.0.1".parse().unwrap()))
        .await
        .unwrap();
    let client = LinkClient::new(
        "127.0.0.1",
        port,
        Some(record.fingerprint),
        Some(Credentials {
            device_id: phone.id.clone(),
            secret: record.secret,
        }),
    )
    .unwrap();
    receiver
        .collect(&client, "Test PC", 0, &mut |t| {
            delivered += usize::from(matches!(t, Taken::Item(_)))
        })
        .await
        .unwrap();
    assert_eq!(delivered, 1);
    assert!(rig.host.outbox().pending(&phone.id).is_empty());
}

#[tokio::test]
async fn a_gallery_file_already_in_its_folder_is_noted_and_not_downloaded() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let record = pair(&rig, &phone).await;
    let src = Temp::new("src");
    let path = src.path().join("p.jpg");
    std::fs::write(&path, pattern(3000)).unwrap();
    let taken_at = lazy_send_link::names::parse_iso("2026-03-15T10:20:30Z").unwrap();
    rig.host
        .queue_file(
            &phone.id,
            &path,
            None,
            Some("asset-9"),
            Some(taken_at),
            false,
        )
        .unwrap();
    let dest = Temp::new("dest");
    let folder = dest
        .path()
        .join("got")
        .join("Test PC")
        .join("Gallery")
        .join("2026-03");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("p.jpg"), pattern(3000)).unwrap();
    let mut receiver = receiver_in(&dest, &record.id);
    let client = Connector::new(record.clone(), &phone.id)
        .connect()
        .await
        .unwrap();
    let (taken, _) = receiver.collect_vec(&client, "Test PC", 0).await;
    assert!(taken.is_empty());
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
    assert!(rig.host.outbox().pending(&phone.id).is_empty());
    assert!(GalleryIndex::open(dest.path().join("guest-index")).contains(&record.id, "asset-9"));
}

#[tokio::test]
async fn looking_for_a_copy_of_a_big_file_does_not_hold_up_the_other_connections() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let record = pair(&rig, &phone).await;
    let size = 96 * 1024 * 1024;
    let folder = rig
        .received()
        .join("Test iPhone")
        .join("Gallery")
        .join("2026-03");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("big.mov"), vec![1u8; size]).unwrap();
    let client = Connector::new(record, &phone.id).connect().await.unwrap();
    // The longest time between two ticks of a task that only sleeps is the time the runtime stood still.
    let origin = std::time::Instant::now();
    let last = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let longest = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (seen, gap) = (last.clone(), longest.clone());
    let ticker = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(5)).await;
            let now = origin.elapsed().as_millis() as u64;
            gap.fetch_max(
                now - seen.load(std::sync::atomic::Ordering::SeqCst),
                std::sync::atomic::Ordering::SeqCst,
            );
            seen.store(now, std::sync::atomic::Ordering::SeqCst);
        }
    });
    // The same size under another content: the host has to hash the file it holds to tell.
    let request = proto::ItemRequest {
        kind: "file".into(),
        name: Some("big.mov".into()),
        size: Some(size as i64),
        modified: Some("2026-03-15T10:20:30Z".into()),
        source_id: Some("asset-big".into()),
        sha256: Some(proto::hex(&[7u8; 32])),
        ..Default::default()
    };
    let state = client.post_item(&request).await.unwrap();
    ticker.abort();
    assert!(!state.done);
    // A stall that ended with the answer is not seen by the ticker, which never got to run again.
    let after =
        origin.elapsed().as_millis() as u64 - last.load(std::sync::atomic::Ordering::SeqCst);
    let stood = longest.load(std::sync::atomic::Ordering::SeqCst).max(after);
    assert!(
        stood < 300,
        "the runtime stood still for {stood} ms while the file was hashed"
    );
}

// Files from another device are tagged as coming from the internet, as a browser download is.
#[cfg(windows)]
#[tokio::test]
async fn received_files_carry_the_internet_zone_mark_on_windows() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let record = pair(&rig, &phone).await;
    let src = Temp::new("src");
    let path = src.path().join("tool.exe");
    std::fs::write(&path, pattern(2000)).unwrap();
    let mut send = sender(record.clone(), &phone);
    send.send_file(&path, FileOptions::default(), None)
        .await
        .unwrap();
    let zone = |file: &std::path::Path| {
        let mut stream = file.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        std::fs::read_to_string(std::path::PathBuf::from(stream)).unwrap_or_default()
    };
    assert!(zone(&rig.received().join("Test iPhone").join("tool.exe")).contains("ZoneId=3"));

    rig.host
        .queue_file(&phone.id, &path, None, None, None, false)
        .unwrap();
    let dest = Temp::new("dest");
    let mut receiver = receiver_in(&dest, &record.id);
    let client = Connector::new(record, &phone.id).connect().await.unwrap();
    let (batch, _) = receiver.collect_vec(&client, "Test PC", 0).await;
    let Some(Received::File { path: got, .. }) = items_of(batch).into_iter().next() else {
        panic!("nothing was received");
    };
    assert!(zone(&got).contains("ZoneId=3"));
}

#[test]
fn a_client_that_trusts_what_it_meets_refuses_credentials() {
    let credentials = Credentials {
        device_id: "device-0001".into(),
        secret: "secret".into(),
    };
    assert!(LinkClient::new("127.0.0.1", 1, None, Some(credentials.clone())).is_err());
    assert!(LinkClient::new("127.0.0.1", 1, None, None).is_ok());
    assert!(LinkClient::new("127.0.0.1", 1, Some([1u8; 32]), Some(credentials)).is_ok());
}

#[tokio::test]
async fn the_host_names_the_gallery_ids_it_does_not_have() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let record = pair(&rig, &phone).await;
    let src = Temp::new("src");
    let path = src.path().join("IMG_1.jpg");
    std::fs::write(&path, pattern(1200)).unwrap();
    let mut send = sender(record, &phone);
    let asset = GalleryAsset {
        source_id: "asset-1".into(),
        path,
        taken: None,
    };
    let ids = vec!["asset-1".to_string(), "asset-2".to_string()];
    assert_eq!(send.gallery_missing(&ids).await.unwrap(), ids);
    send.send_gallery(std::slice::from_ref(&asset), None)
        .await
        .unwrap();
    assert_eq!(
        send.gallery_missing(&ids).await.unwrap(),
        vec!["asset-2".to_string()]
    );
}

#[tokio::test]
async fn a_stale_last_address_does_not_hold_up_the_live_one() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let mut record = pair(&rig, &phone).await;
    // Nothing answers on a documentation address, so asking it one after another would cost its whole timeout.
    record.last_address = Some("192.0.2.1".into());
    let mut connector = Connector::new(record, &phone.id);
    let started = std::time::Instant::now();
    connector.connect().await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(connector.host.last_address.as_deref(), Some("127.0.0.1"));
}

#[tokio::test]
async fn a_file_that_cannot_be_read_here_fails_at_once_and_is_not_a_network_failure() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let record = pair(&rig, &phone).await;
    let mut send = sender(record, &phone);
    let started = std::time::Instant::now();
    let error = send
        .send_file(
            std::path::Path::new("no-such-folder/gone.jpg"),
            Default::default(),
            None,
        )
        .await
        .unwrap_err();
    assert!(matches!(error, lazy_send_link::client::LinkError::Local(_)));
    assert!(started.elapsed() < Duration::from_secs(1));
    let asset = GalleryAsset {
        source_id: "asset-gone".into(),
        path: "no-such-folder/gone.jpg".into(),
        taken: None,
    };
    let summary = send.send_gallery(&[asset], None).await.unwrap();
    assert_eq!((summary.sent, summary.unreadable), (0, 1));
}
