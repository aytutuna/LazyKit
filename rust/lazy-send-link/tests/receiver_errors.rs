//! What the receiver does with answers and failures that should leave an item queued, and with
//! the ones that cannot get better: a host that answers as a test says, a folder that is not there.

mod common;

use common::{Rig, Temp, guest};
use lazy_send_link::guest::{Connector, Received, Receiver, Taken};
use lazy_send_link::store::{GalleryIndex, system_clock};
use lazy_send_link::{Identity, LinkClient};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

// A host that lists one file and answers its download with `status`, counting acknowledgements.
struct FakeHost {
    port: u16,
    acknowledged: Arc<AtomicUsize>,
    fingerprint: [u8; 32],
}

async fn fake_host(status: u16) -> FakeHost {
    let identity = Identity::generate("fake").unwrap();
    let key = PrivateKeyDer::try_from(identity.key_pkcs8_der().to_vec()).unwrap();
    let config = ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![CertificateDer::from(identity.certificate_der().to_vec())],
        key,
    )
    .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let acknowledged = Arc::new(AtomicUsize::new(0));
    let counter = acknowledged.clone();
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let (acceptor, counter) = (acceptor.clone(), counter.clone());
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut head = Vec::new();
                let mut buf = [0u8; 1024];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match tls.read(&mut buf).await {
                        Ok(n) if n > 0 => head.extend_from_slice(&buf[..n]),
                        _ => return,
                    }
                }
                let text = String::from_utf8_lossy(&head).into_owned();
                let line = text.lines().next().unwrap_or("");
                let (code, body) = if line.starts_with("GET /v1/outbox?") {
                    (
                        200,
                        r#"{"items":[{"id":"item-0001-abcd","kind":"file","name":"a.bin","size":10}]}"#.to_string(),
                    )
                } else if line.starts_with("GET /v1/outbox/") {
                    (
                        status,
                        r#"{"error":"serverError","message":"no"}"#.to_string(),
                    )
                } else if line.starts_with("DELETE ") {
                    counter.fetch_add(1, Ordering::SeqCst);
                    (204, String::new())
                } else {
                    (404, String::new())
                };
                let answer = format!(
                    "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tls.write_all(answer.as_bytes()).await;
                let _ = tls.shutdown().await;
            });
        }
    });
    FakeHost {
        port,
        acknowledged,
        fingerprint: identity.fingerprint(),
    }
}

fn client(host: &FakeHost) -> LinkClient {
    LinkClient::new(
        "127.0.0.1",
        host.port,
        Some(host.fingerprint),
        Some(lazy_send_link::Credentials {
            device_id: "device-0001".into(),
            secret: "x".into(),
        }),
    )
    .unwrap()
}

fn receiver(root: std::path::PathBuf, index: &Temp) -> Receiver {
    Receiver::new(
        root,
        Arc::new(GalleryIndex::open(index.path().join("index"))),
        "host-0001-abcd",
        system_clock(),
        Arc::new(|_| 0),
    )
}

#[tokio::test]
async fn answers_that_may_pass_leave_the_item_queued() {
    for status in [500u16, 503, 401, 429, 302] {
        let host = fake_host(status).await;
        let temp = Temp::new("answers");
        let mut receiver = receiver(temp.path().join("got"), &temp);
        let (taken, result) = receiver.collect_vec(&client(&host), "Fake", 0).await;
        assert!(taken.is_empty(), "{status}: {taken:?}");
        assert!(result.is_err(), "{status} was taken as final");
        assert_eq!(
            host.acknowledged.load(Ordering::SeqCst),
            0,
            "{status} acknowledged the item"
        );
    }
}

#[tokio::test]
async fn answers_that_cannot_change_are_reported_and_acknowledged() {
    for status in [404u16, 409, 416] {
        let host = fake_host(status).await;
        let temp = Temp::new("final");
        let mut receiver = receiver(temp.path().join("got"), &temp);
        let (taken, result) = receiver.collect_vec(&client(&host), "Fake", 0).await;
        assert!(result.is_ok(), "{status}: {result:?}");
        assert!(
            matches!(taken.as_slice(), [Taken::Failed { .. }]),
            "{status}: {taken:?}"
        );
        assert_eq!(host.acknowledged.load(Ordering::SeqCst), 1, "{status}");
    }
}

#[tokio::test]
async fn a_folder_that_cannot_be_made_leaves_everything_queued() {
    let rig = Rig::start().await;
    let phone = guest("Test iPhone");
    let offer = rig.host.open_pairing(vec!["127.0.0.1".into()]).unwrap();
    let record = phone.pair_with_link(&offer.uri).await.unwrap();
    let src = Temp::new("src");
    let path = src.path().join("a.bin");
    std::fs::write(&path, [1u8; 100]).unwrap();
    rig.host
        .queue_file(&phone.id, &path, None, None, None, false)
        .unwrap();
    rig.host
        .queue_file(&phone.id, &path, None, None, None, false)
        .unwrap();
    // A drive that is not there: the receive root sits below a plain file.
    let temp = Temp::new("nodrive");
    std::fs::write(temp.path().join("plain"), b"x").unwrap();
    let mut receiver = receiver(temp.path().join("plain").join("got"), &temp);
    let client = Connector::new(record, &phone.id).connect().await.unwrap();
    let (taken, result) = receiver.collect_vec(&client, "Test PC", 0).await;
    assert!(taken.is_empty());
    assert!(
        matches!(result, Err(lazy_send_link::LinkError::FolderUnusable(_))),
        "{result:?}"
    );
    assert_eq!(rig.host.outbox().pending(&phone.id).len(), 2);
    // The drive comes back: everything arrives.
    let mut receiver = self::receiver(temp.path().join("back"), &temp);
    let (taken, result) = receiver.collect_vec(&client, "Test PC", 0).await;
    assert!(result.is_ok());
    assert_eq!(
        taken
            .iter()
            .filter(|t| matches!(t, Taken::Item(Received::File { .. })))
            .count(),
        2
    );
    assert!(rig.host.outbox().pending(&phone.id).is_empty());
}
