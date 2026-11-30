//! The link server: TLS 1.2 or 1.3 over TCP with the host's own certificate, one request per
//! connection, the small HTTP/1.1 subset of `http`, every request handed to the router. Peers the
//! app refuses or the limiter blocks are closed before TLS, and every step is bounded in time.
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

use crate::body::{Body, Stream};
use crate::http::{self, MAX_HEAD_BYTES, Parsed};
use crate::limiter::RateLimiter;
use crate::proto::{self, ErrorBody};
use crate::response::{Response, ResponseBody};
use crate::router::Router;
use crate::store::Clock;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio_rustls::TlsAcceptor;

#[derive(Clone)]
pub struct ServerOptions {
    pub max_connections: usize,
    /// How many of those one address may hold, so that it cannot shut the guests out.
    pub max_connections_per_peer: usize,
    pub handshake_timeout: Duration,
    /// How long the request line and headers may take to arrive.
    pub head_timeout: Duration,
    /// How long a body may stall between two reads, and a response between two writes. A file upload has no other limit.
    pub idle_timeout: Duration,
    /// How long a small body (pairing) may take in all, from its first read.
    pub body_timeout: Duration,
    /// A refused request's unread body is read and dropped up to this size before closing.
    pub max_discard_bytes: u64,
    /// The whole time that dropping may take, however slowly the client sends.
    pub discard_timeout: Duration,
    /// Which peers are answered (others are closed before TLS); every peer when `None`.
    /// Whether to serve a peer, given its address and the local address it connected to (which says which
    /// interface it came in on).
    pub allow_peer: Option<Arc<dyn Fn(IpAddr, IpAddr) -> bool + Send + Sync>>,
    /// When stopping, how long requests already being served may take to finish before they are cut off.
    pub stop_grace: Duration,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            max_connections: 16,
            max_connections_per_peer: 6,
            handshake_timeout: Duration::from_secs(10),
            head_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(30),
            body_timeout: Duration::from_secs(15),
            max_discard_bytes: 1024 * 1024,
            discard_timeout: Duration::from_secs(5),
            allow_peer: None,
            stop_grace: Duration::from_secs(2),
        }
    }
}

#[derive(Default)]
struct Connections {
    total: usize,
    per_peer: HashMap<IpAddr, usize>,
}

struct Slot {
    connections: Arc<Mutex<Connections>>,
    peer: IpAddr,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut held = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        held.total -= 1;
        if let Some(count) = held.per_peer.get_mut(&self.peer) {
            *count -= 1;
            if *count == 0 {
                held.per_peer.remove(&self.peer);
            }
        }
    }
}

fn normalize(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(address, IpAddr::V4),
        v4 => v4,
    }
}

pub(crate) struct Running {
    pub port: u16,
    /// Set to true to stop accepting; the requests being served get the grace time.
    pub stop: watch::Sender<bool>,
    pub task: tokio::task::JoinHandle<()>,
}

// One dual-stack listener takes every interface, IPv4 and IPv6, wired ones included.
fn dual_stack(port: u16) -> std::io::Result<TcpListener> {
    let socket = socket2::Socket::new(socket2::Domain::IPV6, socket2::Type::STREAM, None)?;
    socket.set_only_v6(false)?;
    socket.bind(&SocketAddr::new(IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED), port).into())?;
    socket.listen(32)?;
    socket.set_nonblocking(true)?;
    TcpListener::from_std(socket.into())
}

pub(crate) async fn bind(address: Option<IpAddr>, port: u16) -> std::io::Result<TcpListener> {
    let attempt = |port: u16| async move {
        match address {
            Some(address) => TcpListener::bind(SocketAddr::new(address, port)).await,
            None => match dual_stack(port) {
                Ok(listener) => Ok(listener),
                Err(_) => {
                    TcpListener::bind(SocketAddr::new(
                        IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
                        port,
                    ))
                    .await
                }
            },
        }
    };
    match attempt(port).await {
        Ok(listener) => Ok(listener),
        Err(_) if port != 0 => attempt(0).await,
        Err(e) => Err(e),
    }
}

pub(crate) fn start(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    router: Arc<Router>,
    limiter: Arc<RateLimiter>,
    options: ServerOptions,
    clock: Clock,
) -> Running {
    let port = listener.local_addr().map_or(0, |a| a.port());
    let (stop, watching) = watch::channel(false);
    let task = tokio::spawn(accept_loop(
        listener, acceptor, router, limiter, options, clock, watching,
    ));
    Running { port, stop, task }
}

async fn accept_loop(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    router: Arc<Router>,
    limiter: Arc<RateLimiter>,
    options: ServerOptions,
    clock: Clock,
    mut stop: watch::Receiver<bool>,
) {
    let connections = Arc::new(Mutex::new(Connections::default()));
    let mut serving = JoinSet::new();
    let options = Arc::new(options);
    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            _ = stop.changed() => break,
            Some(_) = serving.join_next(), if !serving.is_empty() => continue,
        };
        let (tcp, from) = match accepted {
            Ok(pair) => pair,
            Err(_) => {
                // A connection reset while it was being accepted is no reason to stop accepting.
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        // The peer as one address whether it came as IPv4 or as an IPv4-mapped IPv6 one.
        let peer = normalize(from.ip());
        let remote = peer;
        let local = tcp.local_addr().map_or(peer, |a| normalize(a.ip()));
        // The caps come first, so a flood is turned away without asking the app's check each time.
        let slot = {
            let mut held = connections.lock().unwrap_or_else(|e| e.into_inner());
            if held.total >= options.max_connections
                || held.per_peer.get(&peer).copied().unwrap_or(0)
                    >= options.max_connections_per_peer
            {
                None
            } else {
                held.total += 1;
                *held.per_peer.entry(peer).or_default() += 1;
                Some(Slot {
                    connections: connections.clone(),
                    peer,
                })
            }
        };
        let Some(slot) = slot else { continue };
        // The app's check runs outside the lock, and a callback that panics refuses that peer,
        // nothing more. A refused peer gives its slot back as it is dropped.
        let allowed = options.allow_peer.as_ref().is_none_or(|allow| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| allow(peer, local)))
                .unwrap_or(false)
        }) && !limiter.is_blocked(peer, clock());
        if !allowed {
            continue;
        }
        let (acceptor, router, options) = (acceptor.clone(), router.clone(), options.clone());
        serving.spawn(async move {
            let _slot = slot;
            serve(tcp, remote, acceptor, router, &options).await;
        });
    }
    drop(listener);
    // Requests already being served finish for the grace time, then are cut off.
    let _ = tokio::time::timeout(options.stop_grace, async {
        while serving.join_next().await.is_some() {}
    })
    .await;
    serving.abort_all();
    while serving.join_next().await.is_some() {}
}

async fn serve(
    tcp: TcpStream,
    remote: IpAddr,
    acceptor: TlsAcceptor,
    router: Arc<Router>,
    options: &ServerOptions,
) {
    let _ = tcp.set_nodelay(true);
    let Ok(Ok(mut tls)) =
        tokio::time::timeout(options.handshake_timeout, acceptor.accept(tcp)).await
    else {
        return;
    };
    let _ = serve_request(&mut tls, remote, &router, options).await;
    let _ = tokio::time::timeout(Duration::from_secs(2), tls.shutdown()).await;
}

async fn serve_request(
    stream: &mut dyn Stream,
    remote: IpAddr,
    router: &Arc<Router>,
    options: &ServerOptions,
) -> std::io::Result<()> {
    let mut buffer = vec![0u8; MAX_HEAD_BYTES + 4096];
    let mut filled = 0;
    let mut scanner = http::HeadScanner::default();
    let read_head = async {
        loop {
            let read = stream.read(&mut buffer[filled..]).await?;
            if read == 0 {
                return Ok(None);
            }
            filled += read;
            match scanner.feed(&buffer[..filled]) {
                Parsed::Incomplete if filled == buffer.len() => {
                    return Ok(Some(Parsed::Invalid(431)));
                }
                Parsed::Incomplete => {}
                parsed => return Ok(Some(parsed)),
            }
        }
    };
    let parsed = match tokio::time::timeout(options.head_timeout, read_head).await {
        Ok(Ok(Some(parsed))) => parsed,
        Ok(Ok(None)) => return Ok(()),
        Ok(Err(e)) => return Err(e),
        Err(_) => return Err(std::io::ErrorKind::TimedOut.into()),
    };
    let (head, consumed) = match parsed {
        Parsed::Complete(head, consumed) => (head, consumed),
        Parsed::Invalid(status) => {
            let reply = Response::error(status, ErrorBody::bad_request());
            return write_response(stream, reply, options).await;
        }
        Parsed::Incomplete => return Ok(()),
    };

    let length = head.content_length.unwrap_or(0);
    let small = head
        .content_length
        .is_some_and(|l| l <= proto::MAX_SMALL_BODY_BYTES);
    let mut body = Body::new(
        stream,
        length,
        &buffer[consumed..filled],
        head.expects_continue,
        options.idle_timeout,
        small.then_some(options.body_timeout),
    );
    let Ok(mut reply) = router.handle(&head, &mut body, remote).await else {
        // A connection that broke or timed out ends quietly.
        return Ok(());
    };
    let written = reply.written.take();
    let outcome = write_response(body.stream(), reply, options).await;
    if let Some(callback) = written {
        callback(outcome.is_ok());
    }
    // Leave the client its whole send when it is small, so closing does not cut off the answer.
    let _ = tokio::time::timeout(
        options.discard_timeout,
        body.discard(options.max_discard_bytes),
    )
    .await;
    outcome
}

async fn write_all_idle(
    stream: &mut dyn Stream,
    data: &[u8],
    idle: Duration,
) -> std::io::Result<()> {
    match tokio::time::timeout(idle, stream.write_all(data)).await {
        Ok(done) => done,
        Err(_) => Err(std::io::ErrorKind::TimedOut.into()),
    }
}

async fn write_response(
    stream: &mut dyn Stream,
    reply: Response,
    options: &ServerOptions,
) -> std::io::Result<()> {
    let idle = options.idle_timeout;
    let length = reply.content_length();
    write_all_idle(
        stream,
        &http::response_head(reply.status, &reply.headers, length),
        idle,
    )
    .await?;
    match reply.body {
        ResponseBody::Bytes(bytes) => write_all_idle(stream, &bytes, idle).await?,
        ResponseBody::File(mut file, length) => {
            let mut buffer = vec![0u8; 256 * 1024];
            let mut left = length;
            while left > 0 {
                let limit = buffer
                    .len()
                    .min(usize::try_from(left).unwrap_or(usize::MAX));
                let read = file.read(&mut buffer[..limit]).await?;
                if read == 0 {
                    return Err(std::io::Error::other(
                        "the file ended before its announced length",
                    ));
                }
                write_all_idle(stream, &buffer[..read], idle).await?;
                left -= read as u64;
            }
        }
    }
    match tokio::time::timeout(idle, stream.flush()).await {
        Ok(done) => done,
        Err(_) => Err(std::io::ErrorKind::TimedOut.into()),
    }
}
