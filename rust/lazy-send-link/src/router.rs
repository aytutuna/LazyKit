//! What the host does with each request. Unpaired guests may only check reachability and pair
//! with the open pairing session's token; everything else needs a paired guest's id and secret,
//! and a wrong secret gets 401. Every request counts towards the sender's rate limit, every failed
//! secret or token towards its failure limit.
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

use crate::body::Body;
use crate::http::{self, RequestHead};
use crate::inbox::{Inbox, InboxFailure, Refusal};
use crate::limiter::RateLimiter;
use crate::proto::{self, ErrorBody, ItemRequest, ItemState};
use crate::response::Response;
use crate::store::{
    Clock, GalleryIndex, Outbox, PairError, PairedDevice, PairedDevices, ReceivedHistory,
    ReceivedItem,
};
use async_trait::async_trait;
use lazy_link::{PairingSession, Peer, RedeemResult, check_code, match_code, normalize_short_code};
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncSeekExt;

/// What the app hears from the host, and the one question it answers.
#[async_trait]
pub trait HostEvents: Send + Sync {
    /// Whether the guest that presented a valid token may pair, with the six digits both screens
    /// should show. Without an answer within the approval time the pairing is declined; the
    /// default declines too, since a code is only shown where someone can answer.
    async fn approve_pairing(&self, _request: &proto::PairRequest, _match_code: &str) -> bool {
        false
    }

    fn device_paired(&self, _device: &PairedDevice) {}

    fn device_removed(&self, _device: &PairedDevice) {}

    fn text_received(&self, _item: &ReceivedItem) {}

    fn file_received(&self, _file: &crate::inbox::ReceivedFile) {}

    /// The question of `approve_pairing` for this guest is over, answered or not (a timeout, a
    /// guest that hung up). Only called for a request that was asked about, so a request that
    /// failed on its token does not close another guest's open dialog.
    fn approval_settled(&self, _guest_id: &str) {}
}

pub struct NoEvents;

#[async_trait]
impl HostEvents for NoEvents {}

/// The connection broke or timed out: nothing is answered.
pub struct Aborted;

pub struct Router {
    pub devices: PairedDevices,
    pub inbox: Inbox,
    pub history: ReceivedHistory,
    pub outbox: Outbox,
    pub gallery: Arc<GalleryIndex>,
    pub limiter: Arc<RateLimiter>,
    pub clock: Clock,
    pub events: Arc<dyn HostEvents>,
    pub fingerprint: [u8; 32],
    pub name: Mutex<String>,
    pub addresses: Box<dyn Fn() -> Vec<String> + Send + Sync>,
    pub pairing: Mutex<Option<Arc<PairingSession>>>,
    pub approval_timeout: Duration,
    pub awaiting_approval: AtomicUsize,
}

fn allow(method: &str) -> Response {
    Response::error(405, ErrorBody::method_not_allowed()).with_header("Allow", method)
}

fn unauthorized() -> Response {
    Response::error(401, ErrorBody::unauthorized()).with_header("WWW-Authenticate", "Bearer")
}

fn refusal(r: Refusal) -> Response {
    Response::error(r.status, r.error)
}

fn bad_request() -> Response {
    Response::error(400, ErrorBody::bad_request())
}

impl Router {
    pub fn current_pairing(&self) -> Option<Arc<PairingSession>> {
        let now = (self.clock)();
        let session = self.pairing.lock().unwrap().clone()?;
        (session.state_at(now) == lazy_link::SessionState::Open).then_some(session)
    }

    /// Forgets a guest and what it had begun and not finished or waiting for it.
    pub async fn forget_device(&self, id: &str) -> bool {
        let device = self.devices.devices().into_iter().find(|d| d.id == id);
        if !self.devices.remove(id) {
            return false;
        }
        self.outbox.clear(id);
        self.inbox.remove_device(id).await;
        if let Some(device) = device {
            self.events.device_removed(&device);
        }
        true
    }

    pub async fn handle(
        self: &Arc<Self>,
        head: &RequestHead,
        body: &mut Body<'_>,
        remote: IpAddr,
    ) -> Result<Response, Aborted> {
        let now = (self.clock)();
        if !self.limiter.try_request(remote, now) {
            return Ok(
                Response::error(429, ErrorBody::rate_limited()).with_header("Retry-After", "60")
            );
        }
        let path = head.path();
        let method = head.method.as_str();
        let reply = match path {
            proto::HEALTH_PATH => {
                if method == "GET" {
                    self.health(head, remote, now)
                } else {
                    allow("GET")
                }
            }
            proto::PAIR_PATH => {
                if method == "POST" {
                    self.pair(head, body, remote, now).await?
                } else {
                    allow("POST")
                }
            }
            proto::HELLO_PATH => {
                if method == "GET" {
                    self.hello(head, remote, now)
                } else {
                    allow("GET")
                }
            }
            proto::DEVICE_SELF_PATH => {
                if method == "DELETE" {
                    self.remove_self(head, remote, now).await
                } else {
                    allow("DELETE")
                }
            }
            proto::ITEMS_PATH => {
                if method == "POST" {
                    self.post_item(head, body, remote, now).await?
                } else {
                    allow("POST")
                }
            }
            proto::GALLERY_CHECK_PATH => {
                if method == "POST" {
                    self.gallery_check(head, body, remote, now).await?
                } else {
                    allow("POST")
                }
            }
            proto::OUTBOX_PATH => {
                if method == "GET" {
                    self.outbox_list(head, remote, now).await
                } else {
                    allow("GET")
                }
            }
            _ => {
                if let Some(rest) = path.strip_prefix(proto::ITEMS_PREFIX) {
                    if let Some(id) = rest.strip_suffix("/data") {
                        if method == "PUT" {
                            self.put_chunk(head, body, id, remote, now).await?
                        } else {
                            allow("PUT")
                        }
                    } else if method == "GET" {
                        self.item_status(head, rest, remote, now).await
                    } else {
                        allow("GET")
                    }
                } else if let Some(rest) = path.strip_prefix(proto::OUTBOX_PREFIX) {
                    if let Some(id) = rest.strip_suffix("/data") {
                        if method == "GET" {
                            self.outbox_data(head, id, remote, now).await
                        } else {
                            allow("GET")
                        }
                    } else if method == "DELETE" {
                        self.acknowledge(head, rest, remote, now)
                    } else {
                        allow("DELETE")
                    }
                } else {
                    Response::error(404, ErrorBody::not_found())
                }
            }
        };
        Ok(reply)
    }

    /// The paired guest the request comes from; `None` (a failure counted) when its id and secret do not match one.
    fn authenticate(&self, head: &RequestHead, remote: IpAddr, now: i64) -> Option<PairedDevice> {
        let device = self.devices.authenticate(
            head.header(proto::DEVICE_ID_HEADER),
            head.bearer_token(),
            now,
        );
        if device.is_none() {
            self.limiter.record_failure(remote, now);
        }
        device
    }

    fn health(&self, head: &RequestHead, remote: IpAddr, now: i64) -> Response {
        let mut paired = false;
        if head.bearer_token().is_some() || head.header(proto::DEVICE_ID_HEADER).is_some() {
            if self.authenticate(head, remote, now).is_none() {
                return unauthorized();
            }
            paired = true;
        }
        Response::json(
            200,
            &proto::HealthResponse {
                service: proto::SERVICE_NAME.into(),
                protocol_version: proto::VERSION,
                paired,
            },
        )
    }

    fn hello(&self, head: &RequestHead, remote: IpAddr, now: i64) -> Response {
        if self.authenticate(head, remote, now).is_none() {
            return unauthorized();
        }
        Response::json(
            200,
            &proto::HelloResponse {
                protocol_version: proto::VERSION,
                desktop_id: self.devices.desktop_id(),
                desktop_name: self.name.lock().unwrap().clone(),
                max_chunk_bytes: proto::MAX_CHUNK_BYTES as i64,
                addresses: (self.addresses)(),
            },
        )
    }

    async fn pair(
        self: &Arc<Self>,
        head: &RequestHead,
        body: &mut Body<'_>,
        remote: IpAddr,
        now: i64,
    ) -> Result<Response, Aborted> {
        let Some(length) = head.content_length else {
            return Ok(Response::error(411, ErrorBody::length_required()));
        };
        if length > proto::MAX_SMALL_BODY_BYTES {
            return Ok(Response::error(413, ErrorBody::too_large()));
        }
        // Before the body is read: a body is only worth waiting for while a code is shown.
        let Some(session) = self.current_pairing() else {
            return Ok(Response::error(403, ErrorBody::pairing_closed()));
        };
        let bytes = body.read_exact_all(length).await.map_err(|_| Aborted)?;
        let Ok(mut pair) = serde_json::from_slice::<proto::PairRequest>(&bytes) else {
            return Ok(bad_request());
        };
        if !proto::is_valid_id(&pair.phone_id) {
            return Ok(bad_request());
        }
        // Counted from before the token is used until the guest is stored (or refused), so the host
        // never stops listening in between. The guard settles it however this ends.
        let approval = Approval::begin(self);
        let peer = Some(Peer::from(remote));
        match session.redeem(Some(&pair.token), now, peer) {
            RedeemResult::Accepted => {}
            other => {
                return Ok(match other {
                    RedeemResult::WrongToken => {
                        self.limiter.record_failure(remote, now);
                        Response::error(403, ErrorBody::token_invalid())
                    }
                    RedeemResult::Expired => Response::error(403, ErrorBody::token_expired()),
                    RedeemResult::AlreadyUsed => Response::error(403, ErrorBody::token_used()),
                    _ => Response::error(403, ErrorBody::pairing_closed()),
                });
            }
        }
        let name = proto::clean_name(&pair.phone_name);
        pair.phone_name = if name.is_empty() {
            "Phone".into()
        } else {
            name
        };
        let digits = match normalize_short_code(&pair.token) {
            Some(code) => match_code(&self.fingerprint, &code),
            None => check_code(&self.fingerprint),
        };
        Ok(self.approve_and_pair(pair, &digits, body, approval).await)
    }

    async fn approve_and_pair(
        self: &Arc<Self>,
        pair: proto::PairRequest,
        digits: &str,
        body: &mut Body<'_>,
        mut approval: Approval,
    ) -> Response {
        approval.asked = Some(pair.phone_id.clone());
        let asked = self.events.approve_pairing(&pair, digits);
        // A guest that hangs up while the person decides is not paired: nobody would hold the secret.
        let approved = tokio::select! {
            answer = tokio::time::timeout(self.approval_timeout, asked) => answer.unwrap_or(false),
            () = body.closed() => false,
        };
        if !approved {
            return Response::error(403, ErrorBody::declined());
        }
        let secret = match self.devices.pair(
            &pair.phone_id,
            &pair.phone_name,
            &pair.platform,
            &pair.app_version,
            (self.clock)(),
        ) {
            Ok(secret) => secret,
            Err(PairError::TooManyDevices) => {
                return Response::error(409, ErrorBody::too_many_devices());
            }
            Err(PairError::Io) => return Response::error(500, ErrorBody::server_error()),
        };
        let mut reply = Response::json(
            200,
            &proto::PairResponse {
                protocol_version: proto::VERSION,
                desktop_id: self.devices.desktop_id(),
                desktop_name: self.name.lock().unwrap().clone(),
                device_secret: secret,
            },
        );
        // The guest counts as paired once it has the secret; when the reply never got to it (or was
        // dropped before it was written), it is forgotten again when the guard goes.
        approval.paired = Some(pair.phone_id);
        reply.written = Some(Box::new(move |delivered| approval.finish(delivered)));
        reply
    }

    async fn remove_self(&self, head: &RequestHead, remote: IpAddr, now: i64) -> Response {
        let Some(device) = self.authenticate(head, remote, now) else {
            return unauthorized();
        };
        self.forget_device(&device.id).await;
        Response::empty(204)
    }

    async fn post_item(
        &self,
        head: &RequestHead,
        body: &mut Body<'_>,
        remote: IpAddr,
        now: i64,
    ) -> Result<Response, Aborted> {
        let Some(device) = self.authenticate(head, remote, now) else {
            return Ok(unauthorized());
        };
        let Some(length) = head.content_length else {
            return Ok(Response::error(411, ErrorBody::length_required()));
        };
        if length > proto::MAX_ITEM_BODY_BYTES {
            return Ok(Response::error(413, ErrorBody::too_large()));
        }
        let bytes = body.read_exact_all(length).await.map_err(|_| Aborted)?;
        let Ok(item) = serde_json::from_slice::<ItemRequest>(&bytes) else {
            return Ok(bad_request());
        };
        if item
            .send_id
            .as_deref()
            .is_some_and(|s| !proto::is_valid_send_id(s))
        {
            return Ok(bad_request());
        }
        let clip = item.clip == Some(true);
        match item.kind.as_str() {
            proto::KIND_TEXT => {
                let Some(text) = item.text.as_deref().filter(|t| !t.is_empty()) else {
                    return Ok(bad_request());
                };
                if text.len() > proto::MAX_TEXT_BYTES {
                    return Ok(Response::error(413, ErrorBody::too_large()));
                }
                if let Some(repeated) = self.repeated_send(&device, &item, proto::KIND_TEXT, now) {
                    return Ok(repeated);
                }
                let stored = self.history.add(
                    &device,
                    proto::KIND_TEXT,
                    Some(text),
                    None,
                    now,
                    None,
                    item.send_id.clone(),
                    clip,
                );
                Ok(self.stored(stored))
            }
            proto::KIND_LINK => {
                let Some(url) = item.url.as_deref().filter(|u| proto::is_acceptable_url(u)) else {
                    return Ok(bad_request());
                };
                if let Some(repeated) = self.repeated_send(&device, &item, proto::KIND_LINK, now) {
                    return Ok(repeated);
                }
                let stored = self.history.add(
                    &device,
                    proto::KIND_LINK,
                    None,
                    Some(url),
                    now,
                    None,
                    item.send_id.clone(),
                    clip,
                );
                Ok(self.stored(stored))
            }
            proto::KIND_FILE => {
                if let Some(send) = item.send_id.as_deref()
                    && self.history.find_send(&device.id, send, now).is_some()
                {
                    return Ok(bad_request());
                }
                match self.inbox.begin(&device, &item).await {
                    Ok((state, repeat)) => {
                        let status = if repeat || state.done { 200 } else { 201 };
                        Ok(Response::json(status, &state))
                    }
                    Err(r) => Ok(refusal(r)),
                }
            }
            _ => Ok(bad_request()),
        }
    }

    // A text or link keeps no size or hash, so only its kind can disagree with an earlier post.
    fn repeated_send(
        &self,
        device: &PairedDevice,
        item: &ItemRequest,
        kind: &str,
        now: i64,
    ) -> Option<Response> {
        let send = item.send_id.as_deref()?;
        if let Some(known) = self.history.find_send(&device.id, send, now) {
            return Some(if known.kind == kind {
                Response::json(
                    200,
                    &ItemState {
                        id: known.id,
                        offset: 0,
                        done: true,
                        duplicate: None,
                    },
                )
            } else {
                bad_request()
            });
        }
        self.inbox.has_send(&device.id, send).then(bad_request)
    }

    fn stored(&self, item: ReceivedItem) -> Response {
        self.events.text_received(&item);
        Response::json(
            201,
            &ItemState {
                id: item.id,
                offset: 0,
                done: true,
                duplicate: None,
            },
        )
    }

    async fn item_status(
        &self,
        head: &RequestHead,
        id: &str,
        remote: IpAddr,
        now: i64,
    ) -> Response {
        let Some(device) = self.authenticate(head, remote, now) else {
            return unauthorized();
        };
        if !proto::is_valid_id(id) {
            return Response::error(404, ErrorBody::not_found());
        }
        match self.inbox.state(&device.id, id).await {
            Some(state) => Response::json(200, &state),
            None => Response::error(404, ErrorBody::not_found()),
        }
    }

    async fn put_chunk(
        &self,
        head: &RequestHead,
        body: &mut Body<'_>,
        id: &str,
        remote: IpAddr,
        now: i64,
    ) -> Result<Response, Aborted> {
        let Some(device) = self.authenticate(head, remote, now) else {
            return Ok(unauthorized());
        };
        if !proto::is_valid_id(id) {
            return Ok(Response::error(404, ErrorBody::not_found()));
        }
        let Some(length) = head.content_length else {
            return Ok(Response::error(411, ErrorBody::length_required()));
        };
        if length > proto::MAX_CHUNK_BYTES {
            return Ok(Response::error(413, ErrorBody::too_large()));
        }
        let offset = head
            .header(proto::OFFSET_HEADER)
            .filter(|t| t.len() <= 15 && t.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|t| t.parse::<u64>().ok());
        let Some(offset) = offset else {
            return Ok(bad_request());
        };
        match self.inbox.write(&device.id, id, offset, length, body).await {
            Ok(state) => Ok(Response::json(200, &state)),
            Err(InboxFailure::Refused(r)) => Ok(refusal(r)),
            Err(InboxFailure::Aborted) => Err(Aborted),
        }
    }

    async fn gallery_check(
        &self,
        head: &RequestHead,
        body: &mut Body<'_>,
        remote: IpAddr,
        now: i64,
    ) -> Result<Response, Aborted> {
        let Some(device) = self.authenticate(head, remote, now) else {
            return Ok(unauthorized());
        };
        let Some(length) = head.content_length else {
            return Ok(Response::error(411, ErrorBody::length_required()));
        };
        if length > proto::MAX_GALLERY_CHECK_BODY_BYTES {
            return Ok(Response::error(413, ErrorBody::too_large()));
        }
        let bytes = body.read_exact_all(length).await.map_err(|_| Aborted)?;
        let Ok(proto::GalleryCheckRequest { ids: Some(ids) }) = serde_json::from_slice(&bytes)
        else {
            return Ok(bad_request());
        };
        if ids.iter().any(|id| !proto::is_valid_source_id(id)) {
            return Ok(bad_request());
        }
        if ids.len() > proto::MAX_GALLERY_CHECK_IDS {
            return Ok(Response::error(413, ErrorBody::too_large()));
        }
        Ok(Response::json(
            200,
            &proto::GalleryCheckResponse {
                missing: self.gallery.missing(&device.id, &ids),
            },
        ))
    }

    async fn outbox_list(&self, head: &RequestHead, remote: IpAddr, now: i64) -> Response {
        let Some(device) = self.authenticate(head, remote, now) else {
            return unauthorized();
        };
        let mut wait = 0u64;
        if let Some(text) = http::query_parameter(head.query(), "wait") {
            match text.parse::<u64>() {
                Ok(n)
                    if !text.is_empty()
                        && text.len() <= 6
                        && text.bytes().all(|b| b.is_ascii_digit()) =>
                {
                    wait = n
                }
                _ => return bad_request(),
            }
        }
        let wait = wait.min(proto::MAX_OUTBOX_WAIT_SECONDS);
        let items = self.outbox.wait(&device.id, wait * 1000).await;
        let now = (self.clock)();
        let mut entries = Vec::new();
        let mut inline = 0usize;
        for item in &items {
            let bytes =
                item.text.as_deref().map_or(0, str::len) + item.url.as_deref().map_or(0, str::len);
            if !entries.is_empty()
                && (entries.len() >= proto::MAX_OUTBOX_ITEMS_PER_REPLY
                    || inline + bytes > proto::MAX_OUTBOX_INLINE_BYTES)
            {
                break;
            }
            entries.push(item.to_entry(now));
            inline += bytes;
        }
        let more = (entries.len() < items.len()).then_some(true);
        Response::json(
            200,
            &proto::OutboxResponse {
                items: entries,
                more,
            },
        )
    }

    async fn outbox_data(
        &self,
        head: &RequestHead,
        id: &str,
        remote: IpAddr,
        now: i64,
    ) -> Response {
        let Some(device) = self.authenticate(head, remote, now) else {
            return unauthorized();
        };
        let Some(item) = self
            .outbox
            .find(&device.id, id)
            .filter(|i| i.kind == proto::KIND_FILE && i.path.is_some())
        else {
            return Response::error(404, ErrorBody::not_found());
        };
        let mut start = 0u64;
        let range = head.header("Range");
        let mut partial = range.is_some();
        if let Some(range) = range {
            // Only "bytes=n-" is understood: a download resumed where it broke.
            let digits = range
                .strip_prefix("bytes=")
                .and_then(|r| r.strip_suffix('-'))
                .filter(|d| {
                    !d.is_empty() && d.len() <= 15 && d.bytes().all(|b| b.is_ascii_digit())
                });
            match digits.and_then(|d| d.parse().ok()) {
                Some(n) => start = n,
                None => return Response::error(416, ErrorBody::range_not_satisfiable()),
            }
        }
        let Ok(mut file) = tokio::fs::File::open(item.path.as_deref().unwrap_or("")).await else {
            return Response::error(404, ErrorBody::not_found());
        };
        let Ok(meta) = file.metadata().await else {
            return Response::error(404, ErrorBody::not_found());
        };
        let size = meta.len();
        if size == 0 {
            partial = false;
        }
        if item.size.is_some_and(|queued| queued as u64 != size) {
            return Response::error(409, ErrorBody::changed());
        }
        if start > size || (partial && start == size && size > 0) {
            return Response::error(416, ErrorBody::range_not_satisfiable())
                .with_header("Content-Range", &format!("bytes */{size}"));
        }
        if file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
            return Response::error(404, ErrorBody::not_found());
        }
        let mime = item.mime.as_deref().unwrap_or("application/octet-stream");
        if !partial {
            return Response::file(200, file, size)
                .with_header("Content-Type", mime)
                .with_header("Accept-Ranges", "bytes");
        }
        Response::file(206, file, size - start)
            .with_header("Content-Type", mime)
            .with_header("Accept-Ranges", "bytes")
            .with_header(
                "Content-Range",
                &format!("bytes {start}-{}/{size}", size - 1),
            )
    }

    fn acknowledge(&self, head: &RequestHead, id: &str, remote: IpAddr, now: i64) -> Response {
        let Some(device) = self.authenticate(head, remote, now) else {
            return unauthorized();
        };
        self.outbox.acknowledge(&device.id, id);
        Response::empty(204)
    }
}

// A pairing request that presented a valid token and has not ended yet.
struct Approval {
    router: Arc<Router>,
    // The guest stored before its reply was written; forgotten again unless the reply got through.
    paired: Option<String>,
    // The guest the host's question was asked about, once it has been asked.
    asked: Option<String>,
}

impl Approval {
    fn begin(router: &Arc<Router>) -> Self {
        router.awaiting_approval.fetch_add(1, Ordering::SeqCst);
        Self {
            router: router.clone(),
            paired: None,
            asked: None,
        }
    }

    fn finish(mut self, delivered: bool) {
        if delivered
            && let Some(id) = self.paired.take()
            && let Some(device) = self
                .router
                .devices
                .devices()
                .into_iter()
                .find(|d| d.id == id)
        {
            self.router.events.device_paired(&device);
        }
    }
}

impl Drop for Approval {
    fn drop(&mut self) {
        if let Some(id) = self.paired.take() {
            self.router.devices.remove(&id);
        }
        self.router.awaiting_approval.fetch_sub(1, Ordering::SeqCst);
        if let Some(id) = self.asked.take() {
            self.router.events.approval_settled(&id);
        }
    }
}
