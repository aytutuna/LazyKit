//! A blocking transport for the servers a signature talks to: time stamp authorities, OCSP responders, CRL points and issuer
//! links. Plain HTTP, and HTTPS over rustls on aws-lc-rs with the system's certificate check (Mozilla's roots on Android).
//! It contacts only the URL it is given, follows at most three redirects of a GET, and never keeps a connection or a cookie.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, StreamOwned};

use crate::types::Transport;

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
        })
    }

    pub fn with_limits(mut self, limits: Limits) -> HttpTransport {
        self.limits = limits;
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
        let mut url = url.to_string();
        for _ in 0..=MAX_REDIRECTS {
            let response = self.once(method, &url, content_type, body, deadline)?;
            match response.status {
                200 => return Some(response.body),
                301 | 302 | 303 | 307 | 308 if method == "GET" => {
                    url = absolute(&url, response.location?)?
                }
                _ => return None,
            }
        }
        None
    }

    fn once(
        &self,
        method: &str,
        url: &str,
        content_type: Option<&str>,
        body: &[u8],
        deadline: Instant,
    ) -> Option<Response> {
        let parsed = Url::parse(url)?;
        let remaining = || {
            deadline
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
        };
        let addrs: Vec<_> = (parsed.host.as_str(), parsed.port)
            .to_socket_addrs()
            .ok()?
            .collect();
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

struct Url {
    tls: bool,
    host: String,
    port: u16,
    authority: String,
    path: String,
}

impl Url {
    fn parse(url: &str) -> Option<Url> {
        let (tls, rest) = if let Some(r) = url.strip_prefix("https://") {
            (true, r)
        } else {
            (false, url.strip_prefix("http://")?)
        };
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, tail) = rest.split_at(end);
        if authority.is_empty() || authority.contains('@') {
            return None;
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
                (h, p.parse().ok()?)
            }
            _ => (authority, if tls { 443 } else { 80 }),
        };
        let host = host.trim_start_matches('[').trim_end_matches(']');
        if host.is_empty() {
            return None;
        }
        let path = tail.split('#').next().unwrap_or("");
        let path = if path.is_empty() {
            "/".to_string()
        } else if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{path}")
        };
        Some(Url {
            tls,
            host: host.to_string(),
            port,
            authority: authority.to_string(),
            path,
        })
    }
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
fn absolute(base: &str, location: String) -> Option<String> {
    if location.starts_with("http://") || location.starts_with("https://") {
        return Some(location);
    }
    let parsed = Url::parse(base)?;
    let scheme = if parsed.tls { "https" } else { "http" };
    if location.starts_with('/') {
        return Some(format!("{scheme}://{}{location}", parsed.authority));
    }
    None
}
