//! The host: the server, the pairing window and the stores behind them. A computer is a host
//! for phones and for other computers; a phone hosts while its app is open.
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

use crate::identity::{Identity, IdentityError};
use crate::inbox::{FreeSpace, Inbox, InboxConfig, LocalOffset, ReceivedFile};
use crate::limiter::RateLimiter;
use crate::router::{HostEvents, NoEvents, Router};
use crate::server::{self, Running, ServerOptions};
use crate::store::{
    Clock, GalleryIndex, Outbox, OutboxItem, PairedDevice, PairedDevices, QueueError,
    ReceivedHistory, ReceivedItem, system_clock,
};
use lazy_link::{PairingSession, PairingUri, check_code, fingerprint_text, match_code};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_rustls::TlsAcceptor;

pub struct HostConfig {
    pub identity: Identity,
    /// Where the host keeps `devices.json`, `history.json`, `outbox.json`, `incoming/` and `index/`.
    pub state_dir: PathBuf,
    /// The folder received files go under, asked for when a transfer starts.
    pub receive_root: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    pub name: String,
    pub options: ServerOptions,
    pub clock: Clock,
    pub free_space: FreeSpace,
    pub local_offset: LocalOffset,
    /// The host's addresses now, for `hello`, so a guest paired on one network finds it on another.
    pub addresses: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
    pub events: Arc<dyn HostEvents>,
    pub approval_timeout: Duration,
}

impl HostConfig {
    pub fn new(identity: Identity, state_dir: PathBuf, receive_root: PathBuf, name: &str) -> Self {
        Self {
            identity,
            state_dir,
            receive_root: Arc::new(move || receive_root.clone()),
            name: name.into(),
            options: ServerOptions {
                allow_peer: Some(Arc::new(|peer, _local| is_private_peer(peer))),
                ..Default::default()
            },
            clock: system_clock(),
            free_space: Arc::new(|_| u64::MAX),
            local_offset: Arc::new(|_| 0),
            addresses: Arc::new(Vec::new),
            events: Arc::new(NoEvents),
            approval_timeout: Duration::from_secs(120),
        }
    }
}

/// Loopback, private, link-local and unique-local addresses: the peers on the same network. The
/// app adds the subnet of its own addresses (a Tailscale address, say) in its own check.
pub fn is_private_peer(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_private_peer(IpAddr::V4(v4)),
            None => {
                v6.is_loopback()
                    || (v6.segments()[0] & 0xffc0) == 0xfe80
                    || (v6.segments()[0] & 0xfe00) == 0xfc00
            }
        },
    }
}

#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error("the server is already running")]
    Running,
    #[error("the server is not running")]
    NotRunning,
    #[error("{0}")]
    Identity(#[from] IdentityError),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Queue(String),
}

impl From<QueueError> for HostError {
    fn from(e: QueueError) -> Self {
        Self::Queue(format!("{e:?}"))
    }
}

/// What the screen shows while pairing is open.
#[derive(Debug, Clone)]
pub struct PairingOffer {
    pub uri: PairingUri,
    /// 8 characters without the dash.
    pub short_code: String,
    /// The six digits both screens show when the guest scanned the code.
    pub check_code: String,
    /// The six digits both screens show when the guest typed the short code.
    pub match_code: String,
}

pub struct Host {
    router: Arc<Router>,
    identity: Identity,
    acceptor: TlsAcceptor,
    limiter: Arc<RateLimiter>,
    options: ServerOptions,
    clock: Clock,
    running: Mutex<Option<Running>>,
}

impl Host {
    pub async fn open(config: HostConfig) -> Result<Self, HostError> {
        let acceptor = TlsAcceptor::from(Arc::new(config.identity.server_config()?));
        let clock = config.clock.clone();
        let dir = &config.state_dir;
        let gallery = Arc::new(GalleryIndex::open(dir.join("index")));
        let events = config.events.clone();
        let on_file = {
            let events = events.clone();
            Box::new(move |file: ReceivedFile| events.file_received(&file))
        };
        let inbox = Inbox::open(InboxConfig {
            directory: dir.join("incoming"),
            receive_root: config.receive_root,
            index: gallery.clone(),
            free_space: config.free_space,
            clock: clock.clone(),
            local_offset: config.local_offset,
            on_file,
        })
        .await;
        let limiter = Arc::new(RateLimiter::new());
        let router = Arc::new(Router {
            devices: PairedDevices::open(dir.join("devices.json")),
            inbox,
            history: ReceivedHistory::open(dir.join("history.json")),
            outbox: Outbox::open(dir.join("outbox.json"), clock.clone()),
            gallery,
            limiter: limiter.clone(),
            clock: clock.clone(),
            events,
            fingerprint: config.identity.fingerprint(),
            name: Mutex::new(config.name),
            addresses: Box::new(move || (config.addresses)()),
            pairing: Mutex::new(None),
            approval_timeout: config.approval_timeout,
            awaiting_approval: AtomicUsize::new(0),
        });
        Ok(Self {
            router,
            identity: config.identity,
            acceptor,
            limiter,
            options: config.options,
            clock,
            running: Mutex::new(None),
        })
    }

    pub fn desktop_id(&self) -> String {
        self.router.devices.desktop_id()
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        self.identity.fingerprint()
    }

    pub fn set_name(&self, name: &str) {
        *self.router.name.lock().unwrap() = name.into();
    }

    pub fn devices(&self) -> Vec<PairedDevice> {
        self.router.devices.devices()
    }

    pub fn history(&self) -> Vec<ReceivedItem> {
        self.router.history.items()
    }

    pub fn gallery(&self) -> &GalleryIndex {
        &self.router.gallery
    }

    pub fn outbox(&self) -> &Outbox {
        &self.router.outbox
    }

    pub fn inbox(&self) -> &Inbox {
        &self.router.inbox
    }

    /// Guests that presented a valid token and wait for the user's answer, so the app keeps listening for them.
    pub fn awaiting_approval(&self) -> usize {
        self.router
            .awaiting_approval
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn port(&self) -> Option<u16> {
        self.running.lock().unwrap().as_ref().map(|r| r.port)
    }

    /// Starts listening on `port` (the system picks one when it is 0 or taken) on every interface,
    /// IPv4 and IPv6, or only on `address` when given. Returns the port.
    pub async fn start(&self, port: u16, address: Option<IpAddr>) -> Result<u16, HostError> {
        if self.running.lock().unwrap().is_some() {
            return Err(HostError::Running);
        }
        let listener = server::bind(address, port).await?;
        let running = server::start(
            listener,
            self.acceptor.clone(),
            self.router.clone(),
            self.limiter.clone(),
            self.options.clone(),
            self.clock.clone(),
        );
        let port = running.port;
        *self.running.lock().unwrap() = Some(running);
        Ok(port)
    }

    /// Stops listening at once, lets the requests being served finish for the grace time, then cuts off the rest.
    pub async fn stop(&self) {
        let Some(running) = self.running.lock().unwrap().take() else {
            return;
        };
        let _ = running.stop.send(true);
        let _ = tokio::time::timeout(
            self.options.stop_grace + Duration::from_secs(10),
            running.task,
        )
        .await;
    }

    pub fn open_pairing(&self, addresses: Vec<String>) -> Result<PairingOffer, HostError> {
        let port = self.port().ok_or(HostError::NotRunning)?;
        let mut token = [0u8; lazy_link::TOKEN_LENGTH];
        let mut entropy = [0u8; 8];
        getrandom::fill(&mut token).expect("the system has no random source");
        getrandom::fill(&mut entropy).expect("the system has no random source");
        let session = Arc::new(
            PairingSession::new((self.clock)(), token, &entropy)
                .expect("eight bytes of entropy were given"),
        );
        if let Some(old) = self.router.pairing.lock().unwrap().replace(session.clone()) {
            old.close();
        }
        Ok(self.offer(&session, port, addresses))
    }

    /// The code of the open session again (the addresses may have changed); `None` when pairing is not open.
    pub fn pairing_offer(&self, addresses: Vec<String>) -> Option<PairingOffer> {
        let port = self.port()?;
        let session = self.router.current_pairing()?;
        Some(self.offer(&session, port, addresses))
    }

    fn offer(&self, session: &PairingSession, port: u16, addresses: Vec<String>) -> PairingOffer {
        let fingerprint = self.identity.fingerprint();
        let name = crate::proto::clean_name(&self.router.name.lock().unwrap());
        PairingOffer {
            uri: PairingUri {
                desktop_id: self.desktop_id(),
                name: if name.is_empty() {
                    "Computer".into()
                } else {
                    name
                },
                fingerprint: fingerprint_text(&fingerprint),
                addresses,
                port,
                token: session.token(),
            },
            short_code: session.short_code().to_string(),
            check_code: check_code(&fingerprint),
            match_code: match_code(&fingerprint, session.short_code()),
        }
    }

    pub fn close_pairing(&self) {
        if let Some(session) = self.router.pairing.lock().unwrap().as_ref() {
            session.close();
        }
    }

    pub async fn remove_device(&self, id: &str) -> bool {
        self.router.forget_device(id).await
    }

    pub fn queue_text(
        &self,
        device_id: &str,
        text: &str,
        clip: bool,
    ) -> Result<OutboxItem, HostError> {
        Ok(self.router.outbox.queue_text(device_id, text, clip)?)
    }

    pub fn queue_link(
        &self,
        device_id: &str,
        url: &str,
        clip: bool,
    ) -> Result<OutboxItem, HostError> {
        Ok(self.router.outbox.queue_link(device_id, url, clip)?)
    }

    /// Queues a file that stays where it is. A `source_id` marks a gallery file; `taken` is when
    /// the asset was taken, in milliseconds since the epoch.
    pub fn queue_file(
        &self,
        device_id: &str,
        path: &Path,
        mime: Option<&str>,
        source_id: Option<&str>,
        taken: Option<i64>,
        clip: bool,
    ) -> Result<OutboxItem, HostError> {
        Ok(self
            .router
            .outbox
            .queue_file(device_id, path, mime, source_id, taken, clip)?)
    }
}
