//! The network transport against servers on this machine: plain HTTP, HTTPS with a certificate of the test's own, chunked
//! answers, redirects, limits and failures.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use lazy_pdf_sign::http::{HttpTransport, Limits};
use lazy_pdf_sign::types::Transport;

fn read_request(stream: &mut impl Read) -> Vec<u8> {
    let mut data = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        let n = stream.read(&mut buffer).unwrap_or(0);
        if n == 0 {
            return data;
        }
        data.extend_from_slice(&buffer[..n]);
        if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..end]).to_ascii_lowercase();
            let length = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length: "))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if data.len() >= end + 4 + length {
                return data;
            }
        }
    }
}

/// A server that answers each connection with what `reply` makes of the request, and counts them.
fn serve(reply: impl Fn(&[u8]) -> Vec<u8> + Send + 'static) -> (String, thread::JoinHandle<usize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(false).unwrap();
    let handle = thread::spawn(move || {
        let mut served = 0;
        listener.set_nonblocking(true).unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < end {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let request = read_request(&mut stream);
                    let _ = stream.write_all(&reply(&request));
                    served += 1;
                }
                Err(_) => thread::sleep(Duration::from_millis(5)),
            }
        }
        served
    });
    (format!("http://127.0.0.1:{port}"), handle)
}

fn ok(body: &[u8]) -> Vec<u8> {
    [
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes(),
        body.to_vec(),
    ]
    .concat()
}

fn transport() -> HttpTransport {
    HttpTransport::system()
        .unwrap()
        .allow_private_addresses()
        .with_limits(Limits {
            timeout: Duration::from_secs(3),
            max_body: 1 << 20,
        })
}

#[test]
fn a_post_sends_its_body_and_content_type_and_gets_the_answer() {
    let (base, _server) = serve(|request| {
        let text = String::from_utf8_lossy(request).to_string();
        assert!(text.starts_with("POST /ts HTTP/1.1\r\n"), "{text}");
        assert!(text.contains("Content-Type: application/timestamp-query\r\n"));
        assert!(text.ends_with("hello"));
        ok(b"answer")
    });
    assert_eq!(
        transport().post(
            &format!("{base}/ts"),
            "application/timestamp-query",
            b"hello"
        ),
        Some(b"answer".to_vec())
    );
}

#[test]
fn a_get_reads_chunked_answers_and_follows_a_redirect_on_the_same_server() {
    let (base, server) = serve(|request| {
        let text = String::from_utf8_lossy(request);
        if text.starts_with("GET /old ") {
            b"HTTP/1.1 301 Moved\r\nLocation: /new\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
        } else {
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n3\r\nabc\r\n4;ext=1\r\ndefg\r\n0\r\n\r\n".to_vec()
        }
    });
    assert_eq!(
        transport().get(&format!("{base}/old")),
        Some(b"abcdefg".to_vec())
    );
    assert_eq!(server.join().unwrap(), 2);
}

#[test]
fn a_post_is_never_redirected_and_other_statuses_are_answers_of_no_kind() {
    let (base, server) = serve(|_| {
        b"HTTP/1.1 307 Redirect\r\nLocation: http://elsewhere.invalid/\r\nContent-Length: 0\r\n\r\n"
            .to_vec()
    });
    assert_eq!(transport().post(&format!("{base}/"), "x/y", b"a"), None);
    assert_eq!(server.join().unwrap(), 1);
    let (base, _server) =
        serve(|_| b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec());
    assert_eq!(transport().get(&format!("{base}/")), None);
}

#[test]
fn an_answer_over_the_limit_a_cut_off_body_and_bad_chunks_give_nothing() {
    let (base, _server) = serve(|_| ok(&vec![7u8; 2 << 20]));
    assert_eq!(transport().get(&format!("{base}/big")), None);
    let (base, _server) =
        serve(|_| b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nshort".to_vec());
    assert_eq!(transport().get(&format!("{base}/cut")), None);
    let (base, _server) = serve(|_| {
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\nabc\r\n0\r\n\r\n".to_vec()
    });
    assert_eq!(transport().get(&format!("{base}/bad")), None);
    let (base, _server) = serve(|_| b"garbage".to_vec());
    assert_eq!(transport().get(&format!("{base}/junk")), None);
}

#[test]
fn addresses_that_are_not_http_and_servers_that_are_not_there_give_nothing() {
    let t = transport();
    for url in [
        "ftp://example.invalid/x",
        "file:///etc/passwd",
        "http://",
        "http://user@host/",
        "javascript:1",
        "",
    ] {
        assert_eq!(t.get(url), None, "{url}");
    }
    // Nothing listens on a port just given back.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    assert_eq!(t.get(&format!("http://127.0.0.1:{port}/")), None);
}

#[test]
fn a_server_that_never_answers_is_given_up_on() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let quiet = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        thread::sleep(Duration::from_secs(3));
        drop(stream);
    });
    let t = HttpTransport::system()
        .unwrap()
        .allow_private_addresses()
        .with_limits(Limits {
            timeout: Duration::from_millis(600),
            max_body: 1 << 20,
        });
    let started = std::time::Instant::now();
    assert_eq!(t.get(&format!("http://127.0.0.1:{port}/")), None);
    assert!(started.elapsed() < Duration::from_secs(2));
    quiet.join().unwrap();
}

#[test]
fn https_works_with_a_root_the_app_names_and_fails_without_it() {
    let key = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let cert_der = key.cert.der().to_vec();
    let key_der = key.signing_key.serialize_der();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![rustls::pki_types::CertificateDer::from(cert_der.clone())],
            rustls::pki_types::PrivateKeyDer::try_from(key_der).unwrap(),
        )
        .unwrap();
    let config = Arc::new(config);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let Ok((tcp, _)) = listener.accept() else {
                return;
            };
            let connection = rustls::ServerConnection::new(config.clone()).unwrap();
            let mut stream =
                rustls::StreamOwned::new(connection, TcpStream::try_clone(&tcp).unwrap());
            stream
                .sock
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let request = read_request(&mut stream);
            if !request.is_empty() {
                let _ = stream.write_all(&ok(b"secure"));
                let _ = stream.flush();
                stream.conn.send_close_notify();
                let _ = stream.flush();
            }
        }
    });
    let url = format!("https://localhost:{port}/x");
    let with_root = HttpTransport::with_roots(vec![cert_der])
        .unwrap()
        .allow_private_addresses()
        .with_limits(Limits {
            timeout: Duration::from_secs(5),
            max_body: 1 << 20,
        });
    assert_eq!(with_root.get(&url), Some(b"secure".to_vec()));
    // The system does not know this certificate.
    assert_eq!(transport().get(&url), None);
    let _ = server.join();
}
