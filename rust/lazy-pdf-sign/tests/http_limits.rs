//! What the transport refuses to send and where it refuses to go: found in review, each test fails without its fix.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use lazy_pdf_sign::http::{HttpTransport, Limits, is_private};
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
        if data.windows(4).any(|w| w == b"\r\n\r\n") {
            return data;
        }
    }
}

/// A server for a few seconds that answers each connection with what `reply` makes of the request, and counts them.
fn serve(reply: impl Fn(&[u8]) -> Vec<u8> + Send + 'static) -> (String, thread::JoinHandle<usize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let handle = thread::spawn(move || {
        let mut served = 0;
        let end = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < end {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(1)))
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
fn addresses_with_line_breaks_or_spaces_are_never_sent() {
    let (base, server) = serve(|_| ok(b"x"));
    let t = transport();
    let port = base.rsplit(':').next().unwrap();
    for tail in [
        "/a HTTP/1.1\r\nHost: x\r\n\r\nPOST /admin HTTP/1.1",
        "/a b",
        "/a\nb",
        "/\u{e9}",
        "/a\tb",
    ] {
        assert_eq!(
            t.get(&format!("http://127.0.0.1:{port}{tail}")),
            None,
            "{tail:?}"
        );
        assert_eq!(
            t.post(&format!("http://127.0.0.1:{port}{tail}"), "x/y", b"a"),
            None
        );
    }
    assert_eq!(server.join().unwrap(), 0, "nothing reached the server");
}

#[test]
fn this_machine_and_private_networks_are_not_reached_unless_the_app_says_so() {
    let (base, server) = serve(|_| ok(b"inside"));
    let guarded = HttpTransport::system().unwrap().with_limits(Limits {
        timeout: Duration::from_secs(2),
        max_body: 1 << 20,
    });
    assert_eq!(guarded.get(&format!("{base}/")), None);
    assert_eq!(server.join().unwrap(), 0);
    for blocked in [
        "127.0.0.1",
        "10.1.2.3",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "0.0.0.0",
        "100.64.0.1",
        "::1",
        "fe80::1",
        "fc00::1",
        "::ffff:127.0.0.1",
        "::ffff:10.0.0.1",
    ] {
        assert!(is_private(blocked.parse().unwrap()), "{blocked}");
    }
    for open in [
        "8.8.8.8",
        "93.184.216.34",
        "2606:4700::1111",
        "64:ff9b::808:808",
        "::808:808",
        "::ffff:0:808:808",
        "2002:808:808::1",
        "2001::f7f7:f7f7",
    ] {
        assert!(!is_private(open.parse().unwrap()), "{open}");
    }
}

#[test]
fn a_redirect_stays_on_the_host_asked_or_on_the_hosts_listed() {
    fn reply(request: &[u8]) -> Vec<u8> {
        let text = String::from_utf8_lossy(request);
        if text.starts_with("GET /go ") {
            let port = text
                .lines()
                .find_map(|l| l.strip_prefix("Host: 127.0.0.1:"))
                .unwrap_or("0")
                .trim()
                .to_string();
            format!("HTTP/1.1 302 Found\r\nLocation: http://localhost:{port}/there\r\nContent-Length: 0\r\n\r\n").into_bytes()
        } else {
            ok(b"there")
        }
    }
    // To another host: refused, though it is the same machine.
    let (base, server) = serve(reply);
    assert_eq!(transport().get(&format!("{base}/go")), None);
    assert_eq!(server.join().unwrap(), 1);
    // With the other host on the list: followed.
    let (base, server) = serve(reply);
    let listed = transport().only_hosts(vec!["127.0.0.1".into(), "LOCALHOST".into()]);
    assert_eq!(listed.get(&format!("{base}/go")), Some(b"there".to_vec()));
    assert_eq!(server.join().unwrap(), 2);
    // A host that is not on the list is never asked, not even first.
    let (base, server) = serve(reply);
    assert_eq!(
        transport()
            .only_hosts(vec!["example.com".into()])
            .get(&format!("{base}/go")),
        None
    );
    assert_eq!(server.join().unwrap(), 0);
}

#[test]
fn a_redirect_from_https_to_http_is_never_followed() {
    let (plain_base, plain_server) = serve(|_| ok(b"plain"));
    let target = format!("{plain_base}/x");
    let key = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let cert_der = key.cert.der().to_vec();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = Arc::new(
        rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![rustls::pki_types::CertificateDer::from(cert_der.clone())],
                rustls::pki_types::PrivateKeyDer::try_from(key.signing_key.serialize_der())
                    .unwrap(),
            )
            .unwrap(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let Ok((tcp, _)) = listener.accept() else {
            return;
        };
        let connection = rustls::ServerConnection::new(config).unwrap();
        let mut stream = rustls::StreamOwned::new(connection, TcpStream::try_clone(&tcp).unwrap());
        stream
            .sock
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        if !read_request(&mut stream).is_empty() {
            let _ = stream.write_all(
                format!("HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\n\r\n")
                    .as_bytes(),
            );
            let _ = stream.flush();
            stream.conn.send_close_notify();
            let _ = stream.flush();
        }
    });
    let t = HttpTransport::with_roots(vec![cert_der])
        .unwrap()
        .allow_private_addresses()
        .only_hosts(vec!["localhost".into(), "127.0.0.1".into()])
        .with_limits(Limits {
            timeout: Duration::from_secs(5),
            max_body: 1 << 20,
        });
    assert_eq!(t.get(&format!("https://localhost:{port}/x")), None);
    let _ = server.join();
    assert_eq!(
        plain_server.join().unwrap(),
        0,
        "the plain server was never asked"
    );
}
