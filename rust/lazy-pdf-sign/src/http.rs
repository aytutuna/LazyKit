//! A blocking transport for the servers a signature talks to: time stamp authorities, OCSP responders, CRL points and issuer
//! links. Plain HTTP, and HTTPS over rustls on aws-lc-rs with the system's certificate check (Mozilla's roots on Android).
//! It contacts only the URL it is given, follows at most three redirects of a GET, and never keeps a connection or a cookie.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, StreamOwned};

use crate::types::Transport;
use crate::url::Url;

const MAX_REDIRECTS: usize = 3;
const MAX_HEAD: usize = 64 << 10;

/// What a request may take: its time in all, and the size of the answer (a CRL can be megabytes).
#[derive(Clone, Copy)]
pub struct Limits {
    pub timeout: Duration,
    pub max_body: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            timeout: Duration::from_secs(20),
            max_body: 32 << 20,
        }
    }
}

pub struct HttpTransport {
    config: Arc<ClientConfig>,
    limits: Limits,
    allow_private: bool,
    hosts: Option<Vec<String>>,
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

impl HttpTransport {
    /// Certificates are judged by the system (Mozilla's roots on Android).
    pub fn system() -> Result<HttpTransport, String> {
        Self::with_roots(Vec::new())
    }

    /// Certificates are judged by the system and by these roots too (DER), for a server of the app's own.
    pub fn with_roots(roots: Vec<Vec<u8>>) -> Result<HttpTransport, String> {
        let builder = ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?;
        let extra: Vec<CertificateDer<'static>> =
            roots.into_iter().map(CertificateDer::from).collect();
        Ok(HttpTransport {
            config: Arc::new(verified(builder, extra)?),
            limits: Limits::default(),
            allow_private: false,
            hosts: None,
        })
    }

    pub fn with_limits(mut self, limits: Limits) -> HttpTransport {
        self.limits = limits;
        self
    }

    /// Lets requests reach this machine and private networks, which they never do otherwise (for a server of the app's own).
    pub fn allow_private_addresses(mut self) -> HttpTransport {
        self.allow_private = true;
        self
    }

    /// Restricts requests, and every redirect, to these hosts (as `dss::servers` lists them). Without a list a redirect may go
    /// only to the host that was asked.
    pub fn only_hosts(mut self, hosts: Vec<String>) -> HttpTransport {
        self.hosts = Some(hosts.into_iter().map(|h| h.to_ascii_lowercase()).collect());
        self
    }

    fn fetch(
        &self,
        method: &str,
        url: &str,
        content_type: Option<&str>,
        body: &[u8],
    ) -> Option<Vec<u8>> {
        let deadline = Instant::now() + self.limits.timeout;
        let first = Url::parse(url)?;
        let mut current = first.clone();
        for _ in 0..=MAX_REDIRECTS {
            if !self.host_allowed(&current, &first) {
                return None;
            }
            let response = self.once(method, &current, content_type, body, deadline)?;
            match response.status {
                200 => return Some(response.body),
                301 | 302 | 303 | 307 | 308 if method == "GET" => {
                    let next = Url::parse(&absolute(&current, &response.location?)?)?;
                    // Never from https to http, and the address is read by the same rules as the first.
                    if current.tls && !next.tls {
                        return None;
                    }
                    current = next;
                }
                _ => return None,
            }
        }
        None
    }

    fn host_allowed(&self, url: &Url, first: &Url) -> bool {
        match &self.hosts {
            Some(list) => list.contains(&url.host),
            None => url.host == first.host,
        }
    }

    fn once(
        &self,
        method: &str,
        parsed: &Url,
        content_type: Option<&str>,
        body: &[u8],
        deadline: Instant,
    ) -> Option<Response> {
        let remaining = || {
            deadline
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
        };
        // Only the addresses that pass are connected to, so a name that resolves to somewhere private is not followed there.
        let mut addrs: Vec<_> = (parsed.host.as_str(), parsed.port)
            .to_socket_addrs()
            .ok()?
            .filter(|a| self.allow_private || !is_private(a.ip()))
            .collect();
        // A refused IPv6 connection can take seconds on some systems; IPv4 first leaves the time for it.
        addrs.sort_by_key(|a| a.is_ipv6());
        let mut tcp = None;
        for addr in addrs {
            if let Ok(s) = TcpStream::connect_timeout(&addr, remaining()?) {
                tcp = Some(s);
                break;
            }
        }
        let tcp = tcp?;
        tcp.set_read_timeout(remaining()).ok()?;
        tcp.set_write_timeout(remaining()).ok()?;

        let mut head = format!(
            "{method} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: lazy-pdf-sign\r\nAccept: */*\r\nConnection: close\r\n",
            parsed.path, parsed.authority
        );
        if let Some(t) = content_type {
            head.push_str(&format!("Content-Type: {t}\r\n"));
        }
        if method == "POST" {
            head.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        head.push_str("\r\n");
        let mut request = head.into_bytes();
        request.extend_from_slice(body);

        let raw = if parsed.tls {
            let name = ServerName::try_from(parsed.host.clone()).ok()?;
            let connection = ClientConnection::new(self.config.clone(), name).ok()?;
            let mut stream = StreamOwned::new(connection, tcp);
            stream.write_all(&request).ok()?;
            read_all(&mut stream, self.limits.max_body + MAX_HEAD, deadline)?
        } else {
            let mut stream = tcp;
            stream.write_all(&request).ok()?;
            read_all(&mut stream, self.limits.max_body + MAX_HEAD, deadline)?
        };
        parse_response(&raw, self.limits.max_body)
    }
}

impl Transport for HttpTransport {
    fn post(&self, url: &str, content_type: &str, body: &[u8]) -> Option<Vec<u8>> {
        self.fetch("POST", url, Some(content_type), body)
    }

    fn get(&self, url: &str) -> Option<Vec<u8>> {
        self.fetch("GET", url, None, &[])
    }
}

#[cfg(target_os = "android")]
fn verified(
    builder: rustls::ConfigBuilder<ClientConfig, rustls::WantsVerifier>,
    extra: Vec<CertificateDer<'static>>,
) -> Result<ClientConfig, String> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    for root in extra {
        roots.add(root).map_err(|e| e.to_string())?;
    }
    Ok(builder.with_root_certificates(roots).with_no_client_auth())
}

#[cfg(not(target_os = "android"))]
fn verified(
    builder: rustls::ConfigBuilder<ClientConfig, rustls::WantsVerifier>,
    extra: Vec<CertificateDer<'static>>,
) -> Result<ClientConfig, String> {
    use rustls_platform_verifier::{BuilderVerifierExt, Verifier};
    if extra.is_empty() {
        return Ok(builder
            .with_platform_verifier()
            .map_err(|e| e.to_string())?
            .with_no_client_auth());
    }
    let verifier = Verifier::new_with_extra_roots(extra, provider()).map_err(|e| e.to_string())?;
    Ok(builder
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth())
}

struct Response {
    status: u16,
    location: Option<String>,
    body: Vec<u8>,
}

fn read_all(stream: &mut dyn Read, max: usize, deadline: Instant) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut buffer = [0u8; 16 << 10];
    loop {
        if Instant::now() >= deadline {
            return None;
        }
        match stream.read(&mut buffer) {
            Ok(0) => return Some(out),
            Ok(n) => {
                out.extend_from_slice(&buffer[..n]);
                if out.len() > max {
                    return None;
                }
            }
            // A server that closes without TLS's close_notify has still sent what it had.
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof && !out.is_empty() => {
                return Some(out);
            }
            Err(_) => return None,
        }
    }
}

fn parse_response(raw: &[u8], max_body: usize) -> Option<Response> {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut headers);
    let httparse::Status::Complete(head) = response.parse(raw).ok()? else {
        return None;
    };
    let status = response.code?;
    let header = |name: &str| {
        response
            .headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .map(|h| h.value)
    };
    let location = header("Location")
        .and_then(|v| std::str::from_utf8(v).ok())
        .map(str::to_string);
    let rest = &raw[head..];
    let body = if header("Transfer-Encoding").is_some_and(|v| v.eq_ignore_ascii_case(b"chunked")) {
        dechunk(rest, max_body)?
    } else if let Some(length) = header("Content-Length")
        .and_then(|v| std::str::from_utf8(v).ok())
        .and_then(|v| v.trim().parse::<usize>().ok())
    {
        // A body that is shorter than it says is cut off, not an answer.
        rest.get(..length)?.to_vec()
    } else {
        rest.to_vec()
    };
    if body.len() > max_body {
        return None;
    }
    Some(Response {
        status,
        location,
        body,
    })
}

fn dechunk(mut rest: &[u8], max: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = rest.windows(2).position(|w| w == b"\r\n")?;
        let size_text = std::str::from_utf8(&rest[..line_end]).ok()?;
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Some(out);
        }
        if out.len().checked_add(size)? > max
            || rest.len() < size + 2
            || &rest[size..size + 2] != b"\r\n"
        {
            return None;
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
}

// A redirect to another place on the same server, or to a full address.
fn absolute(base: &Url, location: &str) -> Option<String> {
    if location.starts_with("http://") || location.starts_with("https://") {
        return Some(location.to_string());
    }
    if location.starts_with('/') && !location.starts_with("//") {
        return Some(format!("{}://{}{location}", base.scheme(), base.authority));
    }
    None
}

/// Addresses a request for validation data has no business reaching: this machine, the local network and the ranges set aside
/// for special uses. A certificate could otherwise point the app at a router or a service on the same machine.
pub fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || a == 0
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0)
                || (a == 198 && (18..20).contains(&b))
                || a >= 240
        }
        IpAddr::V6(v6) => {
            // An address that carries an IPv4 address is judged by that one: it is where the packet ends up.
            if let Some(v4) = embedded_v4(&v6) {
                return is_private(IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xFE00) == 0xFC00
                || (first & 0xFFC0) == 0xFE80
                || (first & 0xFFC0) == 0xFEC0
                || (first == 0x2001 && v6.segments()[1] == 0x0db8)
                // 64:ff9b:1::/48 is for local use.
                || (first == 0x0064 && v6.segments()[1] == 0xff9b)
        }
    }
}

/// The IPv4 address an IPv6 one stands for, in the forms that have one: mapped (::ffff:a.b.c.d), compatible (::a.b.c.d),
/// translated (::ffff:0:a.b.c.d), NAT64 (64:ff9b::/96), 6to4 (2002::/16, bits 16 to 47) and Teredo (2001::/32, the client in
/// the last 32 bits, inverted).
fn embedded_v4(v6: &std::net::Ipv6Addr) -> Option<std::net::Ipv4Addr> {
    let s = v6.segments();
    let last =
        |a: u16, b: u16| std::net::Ipv4Addr::new((a >> 8) as u8, a as u8, (b >> 8) as u8, b as u8);
    if let Some(v4) = v6.to_ipv4_mapped() {
        return Some(v4);
    }
    // ::a.b.c.d, other than :: and ::1.
    if s[..6] == [0; 6] && (s[6] != 0 || s[7] > 1) {
        return Some(last(s[6], s[7]));
    }
    // ::ffff:0:a.b.c.d
    if s[..4] == [0; 4] && s[4] == 0xFFFF && s[5] == 0 {
        return Some(last(s[6], s[7]));
    }
    // 64:ff9b::a.b.c.d
    if s[0] == 0x0064 && s[1] == 0xFF9B && s[2..6] == [0; 4] {
        return Some(last(s[6], s[7]));
    }
    // 2002:a.b.c.d::
    if s[0] == 0x2002 {
        return Some(last(s[1], s[2]));
    }
    // 2001:0:...:inverted a.b.c.d
    if s[0] == 0x2001 && s[1] == 0 {
        return Some(last(!s[6], !s[7]));
    }
    None
}
