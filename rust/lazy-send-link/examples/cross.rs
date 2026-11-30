//! A Rust host or guest for the cross-version tests of Lazy Send, which run it against the Swift and
//! Kotlin cores. `host` serves until stdin closes and takes queue commands on stdin (`signer=1` serves
//! its certificate through a signer, as the Windows app does); `guest` runs one scenario and prints
//! what it saw. Both print JSON lines on stdout.
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

use async_trait::async_trait;
use lazy_link::parse_pairing_uri;
use lazy_send_link::guest::{
    Connector, FileOptions, GalleryAsset, Received, Receiver, Sender, Taken,
};
use lazy_send_link::identity::MessageSigner;
use lazy_send_link::inbox::ReceivedFile;
use lazy_send_link::store::{GalleryIndex, PairedDevice, ReceivedItem, system_clock};
use lazy_send_link::{Guest, Host, HostConfig, HostEvents, Identity, names, proto};
use rustls::SignatureScheme;
use rustls::crypto::aws_lc_rs::sign::any_ecdsa_type;
use rustls::pki_types::PrivateKeyDer;
use rustls::sign::SigningKey;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

// Signs for a key the host never holds, as the Windows app does with a key its store cannot export.
struct KeptElsewhere(Arc<dyn SigningKey>);

impl MessageSigner for KeptElsewhere {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, String> {
        let signer = self
            .0
            .choose_scheme(&[SignatureScheme::ECDSA_NISTP256_SHA256])
            .ok_or("no scheme")?;
        signer.sign(message).map_err(|e| e.to_string())
    }
}

// A new key and certificate, served through a signer when `signer=1`, so the pin the phone takes from the
// pairing code is the fingerprint of a certificate whose key is elsewhere.
fn host_identity(signer: bool) -> Identity {
    let identity = Identity::generate("cross").unwrap();
    if !signer {
        return identity;
    }
    let key = any_ecdsa_type(&PrivateKeyDer::try_from(identity.key_pkcs8_der().to_vec()).unwrap())
        .unwrap();
    Identity::from_signer(
        identity.certificate_der().to_vec(),
        Arc::new(KeptElsewhere(key)),
    )
    .unwrap()
}

fn emit(value: Value) {
    println!("{value}");
}

fn args() -> HashMap<String, String> {
    std::env::args()
        .skip(2)
        .filter_map(|a| {
            a.split_once('=')
                .map(|(k, v)| (k.to_string(), v.to_string()))
        })
        .collect()
}

// Forwards TCP to the host and cuts the connection that carries the byte the budget runs out on, once.
async fn cutting_proxy(
    target: u16,
    cut_after: u64,
    cut: Arc<AtomicBool>,
    sent: Arc<AtomicU64>,
) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((client, _)) = listener.accept().await else {
                return;
            };
            let (sent, cut) = (sent.clone(), cut.clone());
            tokio::spawn(async move {
                let Ok(server) = TcpStream::connect(("127.0.0.1", target)).await else {
                    return;
                };
                let (mut cr, mut cw) = client.into_split();
                let (mut sr, mut sw) = server.into_split();
                let up = async {
                    let mut buf = vec![0u8; 16 * 1024];
                    loop {
                        let n = cr.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        let before = sent.fetch_add(n as u64, Ordering::SeqCst);
                        if before + (n as u64) > cut_after && !cut.swap(true, Ordering::SeqCst) {
                            let keep = cut_after.saturating_sub(before) as usize;
                            let _ = sw.write_all(&buf[..keep.min(n)]).await;
                            break;
                        }
                        if sw.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                };
                let down = async {
                    let _ = tokio::io::copy(&mut sr, &mut cw).await;
                };
                tokio::select! { () = up => {}, () = down => {} }
            });
        }
    });
    port
}

struct Printer;

#[async_trait]
impl HostEvents for Printer {
    async fn approve_pairing(&self, request: &proto::PairRequest, match_code: &str) -> bool {
        emit(json!({"event": "approval", "name": request.phone_name, "match": match_code}));
        true
    }

    fn device_paired(&self, device: &PairedDevice) {
        emit(json!({"event": "paired", "id": device.id, "name": device.name}));
    }

    fn text_received(&self, item: &ReceivedItem) {
        emit(
            json!({"event": "text", "kind": item.kind, "text": item.text, "url": item.url, "sendId": item.send_id, "clip": item.clip}),
        );
    }

    fn file_received(&self, file: &ReceivedFile) {
        emit(
            json!({"event": "file", "path": file.path, "size": file.size, "sourceId": file.source_id, "clip": file.clip}),
        );
    }
}

fn offer_json(host: &Host, offer: &lazy_send_link::PairingOffer) -> Value {
    json!({
        "uri": offer.uri.format(),
        "shortCode": offer.short_code,
        "matchCode": offer.match_code,
        "checkCode": offer.check_code,
        "fingerprint": offer.uri.fingerprint,
        "desktopId": host.desktop_id(),
    })
}

async fn run_host(a: HashMap<String, String>) {
    let dir = PathBuf::from(&a["dir"]);
    let identity = host_identity(a.get("signer").is_some_and(|v| v == "1"));
    let mut config = HostConfig::new(
        identity,
        dir.join("state"),
        dir.join("received"),
        a.get("name").map_or("Rust PC", String::as_str),
    );
    config.events = Arc::new(Printer);
    let host = Host::open(config).await.unwrap();
    let port = host
        .start(0, Some("127.0.0.1".parse().unwrap()))
        .await
        .unwrap();
    let mut proxy_port = None;
    let cut = Arc::new(AtomicBool::new(false));
    let bytes = Arc::new(AtomicU64::new(0));
    if let Some(after) = a.get("cut") {
        proxy_port =
            Some(cutting_proxy(port, after.parse().unwrap(), cut.clone(), bytes.clone()).await);
    }
    let offer = host.open_pairing(vec!["127.0.0.1".into()]).unwrap();
    let mut ready = offer_json(&host, &offer);
    ready["event"] = "ready".into();
    ready["port"] = port.into();
    ready["proxyPort"] = proxy_port.into();
    ready["receiveRoot"] = dir.join("received").to_string_lossy().into_owned().into();
    emit(ready);

    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let (command, rest) = line.split_once(' ').unwrap_or((line.as_str(), ""));
        let result = match command {
            "pair" => {
                let offer = host.open_pairing(vec!["127.0.0.1".into()]).unwrap();
                emit(json!({"event": "offer", "offer": offer_json(&host, &offer)}));
                continue;
            }
            "text" | "cliptext" | "link" | "file" => {
                let Some((device, value)) = rest.split_once(' ') else {
                    emit(json!({"event": "error", "line": line}));
                    continue;
                };
                match command {
                    "text" => host.queue_text(device, value, false),
                    "cliptext" => host.queue_text(device, value, true),
                    "link" => host.queue_link(device, value, false),
                    _ => host.queue_file(device, Path::new(value), None, None, None, false),
                }
                .map(|i| i.id)
            }
            "gallery" => {
                let parts: Vec<&str> = rest.split(' ').collect();
                let [device, path, source, taken] = parts[..] else {
                    emit(json!({"event": "error", "line": line}));
                    continue;
                };
                host.queue_file(
                    device,
                    Path::new(path),
                    None,
                    Some(source),
                    names::parse_iso(taken),
                    false,
                )
                .map(|i| i.id)
            }
            "quit" => break,
            _ => {
                emit(json!({"event": "error", "line": line}));
                continue;
            }
        };
        match result {
            Ok(id) => emit(json!({"event": "queued", "id": id})),
            Err(e) => emit(json!({"event": "error", "line": line, "why": e.to_string()})),
        }
    }
    emit(
        json!({"event": "cut", "cut": cut.load(Ordering::SeqCst), "bytes": bytes.load(Ordering::SeqCst)}),
    );
    host.stop().await;
}

fn taken_json(taken: &Taken) -> Value {
    match taken {
        Taken::Item(Received::Text { text, clip, .. }) => {
            json!({"kind": "text", "text": text, "clip": clip})
        }
        Taken::Item(Received::Link { url, clip, .. }) => {
            json!({"kind": "link", "url": url, "clip": clip})
        }
        Taken::Item(Received::File {
            path,
            size,
            source_id,
            clip,
            ..
        }) => {
            json!({"kind": "file", "path": path, "size": size, "sourceId": source_id, "clip": clip})
        }
        Taken::Failed { id, why } => json!({"kind": "failed", "id": id, "why": why}),
    }
}

async fn run_guest(a: HashMap<String, String>) {
    let dir = PathBuf::from(&a["dir"]);
    std::fs::create_dir_all(&dir).unwrap();
    let guest = Guest {
        id: a.get("id").cloned().unwrap_or_else(proto::new_id),
        name: a
            .get("name")
            .cloned()
            .unwrap_or_else(|| "Rust Guest".into()),
        platform: "windows".into(),
        app_version: "1.0".into(),
    };
    let cut = Arc::new(AtomicBool::new(false));
    let bytes = Arc::new(AtomicU64::new(0));
    let host_port: u16 = a["port"].parse().unwrap();
    let port = match a.get("cut") {
        Some(after) => {
            cutting_proxy(
                host_port,
                after.parse().unwrap(),
                cut.clone(),
                bytes.clone(),
            )
            .await
        }
        None => host_port,
    };
    let record = if let Some(uri) = a.get("uri") {
        let mut uri = parse_pairing_uri(uri).unwrap();
        uri.port = port;
        guest.pair_with_link(&uri).await.unwrap()
    } else {
        let shown = Arc::new(std::sync::Mutex::new(String::new()));
        let seen = shown.clone();
        let record = guest
            .pair_with_code(
                &["127.0.0.1".into()],
                port,
                &a["code"],
                |digits| async move {
                    *seen.lock().unwrap() = digits;
                    true
                },
            )
            .await
            .unwrap()
            .unwrap();
        emit(json!({"event": "match", "match": shown.lock().unwrap().clone()}));
        record
    };
    let mut result = json!({
        "hostId": record.id, "hostName": record.name, "fingerprint": lazy_link::fingerprint_text(&record.fingerprint),
        "secretLength": record.secret.len(),
    });

    let mut sender = Sender::new(Connector::new(record.clone(), &guest.id))
        .with_retry_delays(vec![Duration::from_millis(100); 6]);
    if let Some(text) = a.get("text") {
        sender
            .send_text(text, a.contains_key("clip"))
            .await
            .unwrap();
        sender
            .send_link(
                a.get("link")
                    .map_or("https://example.com/rust", String::as_str),
                false,
            )
            .await
            .unwrap();
        // The same send twice: the host must add it once.
        let client = Connector::new(record.clone(), &guest.id)
            .connect()
            .await
            .unwrap();
        let request = proto::ItemRequest {
            kind: "text".into(),
            text: Some("sent twice".into()),
            send_id: Some("rust-cross-send-id-1".into()),
            ..Default::default()
        };
        let first = client.post_item(&request).await.unwrap();
        let again = client.post_item(&request).await.unwrap();
        result["repeat"] = json!({"sameId": first.id == again.id, "done": again.done});
    }
    if let Some(path) = a.get("file") {
        let started = std::time::Instant::now();
        let state = sender
            .send_file(Path::new(path), FileOptions::default(), None)
            .await
            .unwrap();
        result["file"] = json!({"done": state.done, "offset": state.offset, "id": state.id, "seconds": started.elapsed().as_secs_f32()});
    }
    if a.contains_key("repeatfile") {
        // The same send twice, as when an answer was lost: the host keeps one copy.
        let small = dir.join("small.bin");
        std::fs::write(
            &small,
            (0..10_000).map(|i| (i % 251) as u8).collect::<Vec<u8>>(),
        )
        .unwrap();
        let options = FileOptions {
            send_id: Some(proto::new_send_id()),
            ..Default::default()
        };
        let one = sender
            .send_file(&small, options.clone(), None)
            .await
            .unwrap();
        let two = sender.send_file(&small, options, None).await.unwrap();
        result["repeatFile"] = json!({"sameId": one.id == two.id, "done": two.done});
    }
    if let Some(gallery) = a.get("gallery") {
        let taken = a.get("taken").and_then(|t| names::parse_iso(t));
        let mut files: Vec<PathBuf> = std::fs::read_dir(gallery)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        files.sort();
        let assets: Vec<GalleryAsset> = files
            .into_iter()
            .map(|path| GalleryAsset {
                source_id: format!("g-{}", path.file_name().unwrap().to_string_lossy()),
                path,
                taken,
            })
            .collect();
        let first = sender.send_gallery(&assets, None).await.unwrap();
        let second = sender.send_gallery(&assets, None).await.unwrap();
        result["gallery"] =
            json!({"sent": first.sent, "again": second.already_there, "sentAgain": second.sent});
    }
    if a.contains_key("collect") {
        let index = Arc::new(GalleryIndex::open(dir.join("guest-index")));
        let mut receiver = Receiver::new(
            dir.join("got"),
            index,
            &record.id,
            system_clock(),
            Arc::new(|_| 0),
        );
        let client = Connector::new(record.clone(), &guest.id)
            .connect()
            .await
            .unwrap();
        let mut all = Vec::new();
        loop {
            let (taken, more) = receiver.collect_vec(&client, &record.name, 0).await;
            all.extend(taken.iter().map(taken_json));
            if !more.unwrap() {
                break;
            }
        }
        result["collected"] = all.into();
    }
    result["cut"] = cut.load(Ordering::SeqCst).into();
    result["proxyBytes"] = bytes.load(Ordering::SeqCst).into();
    emit(json!({"event": "result", "result": result}));
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    if mode != "host" && mode != "guest" {
        eprintln!("usage: cross host|guest key=value ...");
        std::process::exit(2);
    }
    // The scenario runs on a worker with room for the large futures of a debug build.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(16 * 1024 * 1024)
        .build()
        .unwrap();
    runtime.block_on(async {
        let task = if mode == "host" {
            tokio::spawn(run_host(args()))
        } else {
            tokio::spawn(run_guest(args()))
        };
        if let Err(e) = task.await {
            eprintln!("{e}");
            std::process::exit(1);
        }
    });
}
