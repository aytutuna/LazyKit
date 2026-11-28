//! testdata/link/sessions.json against the Rust host: the same live sessions the C#, Swift and
//! Kotlin hosts run.

mod common;
mod data;

use common::{Rig, guest};
use lazy_send_link::client::{Credentials, LinkClient, LinkError};
use lazy_send_link::{Guest, HostRecord, proto};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

fn pattern(from: u64, to: u64) -> Vec<u8> {
    (from..to).map(|i| (i % 251) as u8).collect()
}

fn hex_of(data: &[u8]) -> String {
    proto::hex(&Sha256::digest(data))
}

struct Session<'a> {
    rig: &'a Rig,
    port: u16,
    phone: Guest,
    record: HostRecord,
    large: Value,
    id: String,
    size: u64,
    offset: u64,
    settled: u64,
    polled: Vec<String>,
}

impl Session<'_> {
    fn client(&self) -> LinkClient {
        LinkClient::new(
            "127.0.0.1",
            self.port,
            Some(self.record.fingerprint),
            Some(Credentials {
                device_id: self.phone.id.clone(),
                secret: self.record.secret.clone(),
            }),
        )
        .unwrap()
    }

    fn size_of(&self, content: &Value) -> u64 {
        match content {
            Value::String(_) => self.large["size"].as_u64().unwrap(),
            other => other["size"].as_u64().unwrap(),
        }
    }

    fn check_state(expect: &Value, offset: u64, done: bool) {
        if let Some(o) = expect.get("offset") {
            assert_eq!(o.as_u64().unwrap(), offset, "offset");
        }
        if let Some(d) = expect.get("done") {
            assert_eq!(d.as_bool().unwrap(), done, "done");
        }
    }

    fn check_error(step: &Value, error: LinkError) {
        let LinkError::Refused {
            status,
            code,
            offset,
            ..
        } = error
        else {
            panic!("no answer: {error}");
        };
        assert_eq!(u64::from(status), step["status"].as_u64().unwrap());
        assert_eq!(code, step["code"].as_str().unwrap());
        if let Some(o) = step.get("offset") {
            assert_eq!(offset, o.as_i64());
        }
    }

    async fn drop_mid_chunk(&self, offset: u64, declared: u64, sent: u64) {
        let (config, _) = lazy_link::tls::pinned_config(Some(self.record.fingerprint)).unwrap();
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", self.port))
            .await
            .unwrap();
        let name = rustls::pki_types::ServerName::try_from("127.0.0.1").unwrap();
        let mut tls = tokio_rustls::TlsConnector::from(std::sync::Arc::new(config))
            .connect(name, tcp)
            .await
            .unwrap();
        let head = format!(
            "PUT /v1/items/{}/data HTTP/1.1\r\nHost: 127.0.0.1\r\n{}: {}\r\nAuthorization: Bearer {}\r\nX-Offset: {offset}\r\nContent-Length: {declared}\r\n\r\n",
            self.id,
            proto::DEVICE_ID_HEADER,
            self.phone.id,
            self.record.secret
        );
        tls.write_all(head.as_bytes()).await.unwrap();
        tls.write_all(&pattern(offset, offset + sent))
            .await
            .unwrap();
        tls.flush().await.unwrap();
        // Hung up without a close_notify, as a phone that lost its connection does.
        drop(tls);
    }

    async fn step(&mut self, s: &Value) {
        match s["op"].as_str().unwrap() {
            "begin" => {
                self.size = self.size_of(&s["content"]);
                let sha256 = if s.get("hash").is_some() {
                    Some(if s["content"].is_string() {
                        self.large["sha256"].as_str().unwrap().to_string()
                    } else {
                        hex_of(&pattern(0, self.size))
                    })
                } else if s.get("hashOfOther").is_some() {
                    Some(hex_of(b"other"))
                } else {
                    None
                };
                let state = self
                    .client()
                    .post_item(&proto::ItemRequest {
                        kind: "file".into(),
                        name: s["name"].as_str().map(String::from),
                        size: Some(self.size as i64),
                        sha256,
                        ..Default::default()
                    })
                    .await
                    .unwrap();
                self.id = state.id.clone();
                self.offset = state.offset;
                Self::check_state(&s["expect"], state.offset, state.done);
            }
            "put" => {
                let (from, to) = (s["from"].as_u64().unwrap(), s["to"].as_u64().unwrap());
                let state = self
                    .client()
                    .put_chunk(&self.id, from, &pattern(from, to))
                    .await
                    .unwrap();
                self.offset = state.offset;
                Self::check_state(&s["expect"], state.offset, state.done);
            }
            "putAll" => {
                let chunk = s["chunk"].as_u64().unwrap();
                let mut last = None;
                while self.offset < self.size {
                    let end = self.size.min(self.offset + chunk);
                    let state = self
                        .client()
                        .put_chunk(&self.id, self.offset, &pattern(self.offset, end))
                        .await
                        .unwrap();
                    self.offset = state.offset;
                    last = Some(state);
                }
                let last = last.unwrap();
                Self::check_state(&s["expect"], last.offset, last.done);
            }
            "putError" => {
                let (from, to) = (s["from"].as_u64().unwrap(), s["to"].as_u64().unwrap());
                let error = self
                    .client()
                    .put_chunk(&self.id, from, &pattern(from, to))
                    .await
                    .unwrap_err();
                Self::check_error(s, error);
            }
            "drop" => {
                let (offset, declared, sent) = (
                    s["offset"].as_u64().unwrap(),
                    s["declared"].as_u64().unwrap(),
                    s["sent"].as_u64().unwrap(),
                );
                self.drop_mid_chunk(offset, declared, sent).await;
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            "settle" => {
                let mut last = u64::MAX;
                for _ in 0..100 {
                    let offset = self.client().item_state(&self.id).await.unwrap().offset;
                    if offset == last {
                        break;
                    }
                    last = offset;
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
                let between = s["between"].as_array().unwrap();
                assert!(
                    (between[0].as_u64().unwrap()..=between[1].as_u64().unwrap()).contains(&last),
                    "settled at {last}"
                );
                self.settled = last;
            }
            "resume" => {
                let state = self
                    .client()
                    .put_chunk(&self.id, self.settled, &pattern(self.settled, self.size))
                    .await
                    .unwrap();
                Self::check_state(&s["expect"], state.offset, state.done);
            }
            "state" => {
                let state = self.client().item_state(&self.id).await.unwrap();
                Self::check_state(&s["expect"], state.offset, state.done);
            }
            "stateError" => {
                let error = self.client().item_state(&self.id).await.unwrap_err();
                Self::check_error(s, error);
            }
            "restart" => {
                self.rig.host.stop().await;
                self.port = self
                    .rig
                    .host
                    .start(0, Some("127.0.0.1".parse().unwrap()))
                    .await
                    .unwrap();
            }
            "expectFile" => {
                let path = self
                    .rig
                    .received()
                    .join("Test iPhone")
                    .join(s["name"].as_str().unwrap());
                if s["content"].is_string() {
                    let mut hash = Sha256::new();
                    std::io::copy(&mut std::fs::File::open(&path).unwrap(), &mut hash).unwrap();
                    assert_eq!(
                        proto::hex(&hash.finalize()),
                        self.large["sha256"].as_str().unwrap()
                    );
                } else {
                    let size = s["content"]["size"].as_u64().unwrap();
                    assert_eq!(std::fs::read(&path).unwrap(), pattern(0, size));
                }
            }
            "expectNoFile" => {
                let path = self
                    .rig
                    .received()
                    .join("Test iPhone")
                    .join(s["name"].as_str().unwrap());
                assert!(!path.exists());
            }
            "post" => {
                let request = match s["kind"].as_str().unwrap() {
                    "text" => proto::ItemRequest {
                        kind: "text".into(),
                        text: s["text"].as_str().map(String::from),
                        ..Default::default()
                    },
                    _ => proto::ItemRequest {
                        kind: "link".into(),
                        url: s["url"].as_str().map(String::from),
                        ..Default::default()
                    },
                };
                self.client().post_item(&request).await.unwrap();
            }
            "expectReceived" => {
                let got: Vec<(String, String)> = self
                    .rig
                    .host
                    .history()
                    .into_iter()
                    .rev()
                    .map(|i| (i.kind.clone(), i.text.or(i.url).unwrap_or_default()))
                    .collect();
                let want: Vec<(String, String)> = s["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|i| (i[0].as_str().unwrap().into(), i[1].as_str().unwrap().into()))
                    .collect();
                assert_eq!(want, got);
            }
            "queue" => {
                if s["kind"] == "text" {
                    self.rig
                        .host
                        .queue_text(&self.phone.id, s["text"].as_str().unwrap(), false)
                        .unwrap();
                } else {
                    self.rig
                        .host
                        .queue_link(&self.phone.id, s["url"].as_str().unwrap(), false)
                        .unwrap();
                }
            }
            "poll" => {
                let items = self.client().outbox(0).await.unwrap().items;
                self.polled = items.iter().map(|i| i.id.clone()).collect();
                let got: Vec<(String, String)> = items
                    .into_iter()
                    .map(|i| (i.kind.clone(), i.text.or(i.url).unwrap_or_default()))
                    .collect();
                let want: Vec<(String, String)> = s["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|i| (i[0].as_str().unwrap().into(), i[1].as_str().unwrap().into()))
                    .collect();
                assert_eq!(want, got);
            }
            "ack" => {
                let index = s["index"].as_u64().unwrap() as usize;
                self.client()
                    .acknowledge(&self.polled[index])
                    .await
                    .unwrap();
                self.polled.remove(index);
            }
            other => panic!("unknown op {other}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions_run_as_the_data_says() {
    let data = data::load("sessions.json");
    let large = data::load("large-file.json");
    let mut ran = 0;
    for case in data["cases"].as_array().unwrap() {
        if let Some(readers) = case.get("readers")
            && !readers.as_array().unwrap().iter().any(|r| r == "rust")
        {
            continue;
        }
        let rig = Rig::start().await;
        let phone = guest("Test iPhone");
        let offer = rig.host.open_pairing(vec!["127.0.0.1".into()]).unwrap();
        let record = phone.pair_with_link(&offer.uri).await.unwrap();
        let mut session = Session {
            rig: &rig,
            port: rig.port,
            phone,
            record,
            large: large.clone(),
            id: String::new(),
            size: 0,
            offset: 0,
            settled: 0,
            polled: Vec::new(),
        };
        for (n, step) in case["steps"].as_array().unwrap().iter().enumerate() {
            eprintln!("{}, step {} ({})", case["name"], n + 1, step["op"]);
            session.step(step).await;
        }
        ran += 1;
    }
    assert!(ran >= 9, "{ran} cases ran");
}
