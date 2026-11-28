#![allow(dead_code)]

use async_trait::async_trait;
use lazy_send_link::proto::PairRequest;
use lazy_send_link::store::{PairedDevice, ReceivedItem};
use lazy_send_link::{Guest, Host, HostConfig, HostEvents, Identity};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub struct Temp(pub PathBuf);

impl Temp {
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "lazy-send-link-{name}-{}",
            lazy_send_link::proto::new_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
pub struct Events {
    /// How long the person takes to answer.
    pub delay: Mutex<std::time::Duration>,
    /// The approval question fails.
    pub fail: std::sync::atomic::AtomicBool,
    pub settled: std::sync::atomic::AtomicUsize,
    pub settled_ids: Mutex<Vec<String>>,
    pub approve: Mutex<Option<bool>>,
    pub asked: Mutex<Vec<(String, String)>>,
    pub texts: Mutex<Vec<ReceivedItem>>,
    pub files: Mutex<Vec<lazy_send_link::inbox::ReceivedFile>>,
    pub paired: Mutex<Vec<PairedDevice>>,
    pub removed: Mutex<Vec<PairedDevice>>,
}

#[async_trait]
impl HostEvents for Events {
    async fn approve_pairing(&self, request: &PairRequest, match_code: &str) -> bool {
        self.asked
            .lock()
            .unwrap()
            .push((request.phone_name.clone(), match_code.into()));
        let delay = *self.delay.lock().unwrap();
        tokio::time::sleep(delay).await;
        assert!(
            !self.fail.load(std::sync::atomic::Ordering::SeqCst),
            "the approval dialog failed"
        );
        self.approve.lock().unwrap().unwrap_or(true)
    }

    fn approval_settled(&self, guest_id: &str) {
        self.settled_ids.lock().unwrap().push(guest_id.to_string());
        self.settled
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    fn device_paired(&self, device: &PairedDevice) {
        self.paired.lock().unwrap().push(device.clone());
    }

    fn device_removed(&self, device: &PairedDevice) {
        self.removed.lock().unwrap().push(device.clone());
    }

    fn text_received(&self, item: &ReceivedItem) {
        self.texts.lock().unwrap().push(item.clone());
    }

    fn file_received(&self, file: &lazy_send_link::inbox::ReceivedFile) {
        self.files.lock().unwrap().push(file.clone());
    }
}

pub struct Rig {
    pub dir: Temp,
    pub host: Host,
    pub events: Arc<Events>,
    pub port: u16,
}

pub fn config(dir: &Path, events: Arc<Events>) -> HostConfig {
    let identity = Identity::generate("test").unwrap();
    let mut config = HostConfig::new(identity, dir.join("state"), dir.join("received"), "Test PC");
    config.events = events;
    config
}

impl Rig {
    pub async fn start() -> Self {
        let dir = Temp::new("host");
        let events = Arc::new(Events::default());
        let host = Host::open(config(dir.path(), events.clone()))
            .await
            .unwrap();
        let port = host
            .start(0, Some("127.0.0.1".parse().unwrap()))
            .await
            .unwrap();
        Self {
            dir,
            host,
            events,
            port,
        }
    }

    pub fn received(&self) -> PathBuf {
        self.dir.path().join("received")
    }
}

pub fn guest(name: &str) -> Guest {
    Guest {
        id: lazy_send_link::proto::new_id(),
        name: name.into(),
        platform: "windows".into(),
        app_version: "1.0".into(),
    }
}

pub fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}
