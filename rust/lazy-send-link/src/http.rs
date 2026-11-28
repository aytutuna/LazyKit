//! The small part of HTTP/1.1 the link uses, read strictly: one request per connection, a request
//! line of GET, PUT, POST or DELETE with an origin-form target and version HTTP/1.1, CRLF line ends
//! only, no folded headers, a Host header, a body only by one plain Content-Length (any
//! Transfer-Encoding is refused) and `Expect: 100-continue` as the only expectation.
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

pub const MAX_REQUEST_LINE_BYTES: usize = 2048;
pub const MAX_HEAD_BYTES: usize = 16 * 1024;
pub const MAX_HEADER_COUNT: usize = 64;
/// Content-Length digits read (a larger body is refused anyway).
pub const MAX_CONTENT_LENGTH_DIGITS: usize = 15;

pub const CONTINUE_RESPONSE: &[u8] = b"HTTP/1.1 100 Continue\r\n\r\n";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestHead {
    pub method: String,
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub content_length: Option<u64>,
    pub expects_continue: bool,
}

impl RequestHead {
    pub fn path(&self) -> &str {
        self.target.split_once('?').map_or(&self.target, |(p, _)| p)
    }

    pub fn query(&self) -> &str {
        self.target.split_once('?').map_or("", |(_, q)| q)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn bearer_token(&self) -> Option<&str> {
        let value = self.header("Authorization")?;
        let (scheme, token) = value.split_at_checked(7)?;
        scheme.eq_ignore_ascii_case("Bearer ").then(|| token.trim())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Parsed {
    /// The head has not fully arrived; read more.
    Incomplete,
    /// The head and the bytes it took, its blank line included.
    Complete(RequestHead, usize),
    /// The request is refused; answer with this status and close.
    Invalid(u16),
}

pub fn parse(data: &[u8]) -> Parsed {
    HeadScanner::default().feed(data)
}

/// `parse` that goes on where the last call stopped, so a head that arrives in many reads is
/// looked at once and not once per read. Each call gets all the bytes read so far.
#[derive(Default)]
pub struct HeadScanner {
    line_start: usize,
    at: usize,
    scanned: usize,
    lines: Vec<String>,
}

impl HeadScanner {
    /// How many bytes the scanner has looked at in all its calls: never more than the head's length.
    pub fn scanned(&self) -> usize {
        self.scanned
    }

    pub fn feed(&mut self, data: &[u8]) -> Parsed {
        // Lines end in CRLF; a bare CR or LF is refused as soon as it is seen.
        let mut line_start = self.line_start;
        let mut i = self.at;
        let from = i;
        let lines = &mut self.lines;
        while i < data.len() {
            let b = data[i];
            if b == b'\n' {
                return Parsed::Invalid(400);
            }
            if b != b'\r' {
                i += 1;
                continue;
            }
            if i + 1 >= data.len() {
                break;
            }
            if data[i + 1] != b'\n' {
                return Parsed::Invalid(400);
            }
            if lines.is_empty() && i - line_start > MAX_REQUEST_LINE_BYTES {
                return Parsed::Invalid(414);
            }
            if i + 2 > MAX_HEAD_BYTES {
                return Parsed::Invalid(431);
            }
            if i == line_start {
                if lines.is_empty() {
                    return Parsed::Invalid(400);
                }
                return head(lines, i + 2);
            }
            if lines.len() > MAX_HEADER_COUNT {
                return Parsed::Invalid(431);
            }
            lines.push(data[line_start..i].iter().map(|&b| b as char).collect());
            line_start = i + 2;
            i += 2;
        }
        self.line_start = line_start;
        self.at = i;
        self.scanned += i - from;
        if self.lines.is_empty() && data.len() - line_start > MAX_REQUEST_LINE_BYTES {
            return Parsed::Invalid(414);
        }
        if data.len() >= MAX_HEAD_BYTES {
            return Parsed::Invalid(431);
        }
        Parsed::Incomplete
    }
}

fn head(lines: &[String], consumed: usize) -> Parsed {
    let parts: Vec<&str> = lines[0].split(' ').collect();
    let [method, target, version] = parts[..] else {
        return Parsed::Invalid(400);
    };
    if method.is_empty() || !method.chars().all(is_token_char) {
        return Parsed::Invalid(400);
    }
    if !["GET", "PUT", "POST", "DELETE"].contains(&method) {
        return Parsed::Invalid(501);
    }
    if version != "HTTP/1.1" {
        let b = version.as_bytes();
        let looks_like_version = version.starts_with("HTTP/")
            && b.len() == 8
            && b[5].is_ascii_digit()
            && b[6] == b'.'
            && b[7].is_ascii_digit();
        return Parsed::Invalid(if looks_like_version { 505 } else { 400 });
    }
    if !target.starts_with('/')
        || target
            .chars()
            .any(|c| c <= ' ' || c >= '\u{7F}' || c == '#')
    {
        return Parsed::Invalid(400);
    }

    let mut headers = Vec::with_capacity(lines.len() - 1);
    let mut content_length = None;
    let mut expects_continue = false;
    let mut has_host = false;
    for line in &lines[1..] {
        if line.starts_with([' ', '\t']) {
            return Parsed::Invalid(400);
        }
        let Some((name, value)) = line.split_once(':') else {
            return Parsed::Invalid(400);
        };
        if name.is_empty() || !name.chars().all(is_token_char) {
            return Parsed::Invalid(400);
        }
        let value = value.trim_matches([' ', '\t']);
        if value
            .chars()
            .any(|c| c != '\t' && !(' '..'\u{7F}').contains(&c))
        {
            return Parsed::Invalid(400);
        }
        headers.push((name.to_string(), value.to_string()));
        if name.eq_ignore_ascii_case("Content-Length") {
            if content_length.is_some()
                || value.is_empty()
                || value.len() > MAX_CONTENT_LENGTH_DIGITS
                || !value.bytes().all(|b| b.is_ascii_digit())
            {
                return Parsed::Invalid(400);
            }
            content_length = value.parse().ok();
        } else if name.eq_ignore_ascii_case("Transfer-Encoding") {
            return Parsed::Invalid(501);
        } else if name.eq_ignore_ascii_case("Host") {
            if has_host {
                return Parsed::Invalid(400);
            }
            has_host = true;
        } else if name.eq_ignore_ascii_case("Expect") {
            if !value.eq_ignore_ascii_case("100-continue") {
                return Parsed::Invalid(417);
            }
            expects_continue = true;
        }
    }
    if !has_host {
        return Parsed::Invalid(400);
    }
    Parsed::Complete(
        RequestHead {
            method: method.to_string(),
            target: target.to_string(),
            headers,
            content_length,
            expects_continue,
        },
        consumed,
    )
}

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c)
}

pub fn reason_phrase(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        206 => "Partial Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Content Too Large",
        414 => "URI Too Long",
        416 => "Range Not Satisfiable",
        417 => "Expectation Failed",
        422 => "Unprocessable Content",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        505 => "HTTP Version Not Supported",
        507 => "Insufficient Storage",
        _ => "Unknown",
    }
}

/// A response's head: the status line, the headers in order, then Content-Length and
/// `Connection: close`, and the blank line.
pub fn response_head(status: u16, headers: &[(String, String)], content_length: u64) -> Vec<u8> {
    let mut text = format!("HTTP/1.1 {status} {}\r\n", reason_phrase(status));
    for (name, value) in headers {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    text.push_str(&format!(
        "Content-Length: {content_length}\r\nConnection: close\r\n\r\n"
    ));
    text.into_bytes()
}

/// A query's parameters, the first value of each name, as sent (not decoded).
pub fn query_parameter<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query
        .split('&')
        .filter(|part| !part.is_empty())
        .find_map(|part| {
            let (n, v) = part.split_once('=').unwrap_or((part, ""));
            (n == name).then_some(v)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complete(text: &str) -> RequestHead {
        match parse(text.as_bytes()) {
            Parsed::Complete(head, used) => {
                assert_eq!(used, text.len());
                head
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_plain_request_is_read() {
        let head = complete(
            "GET /v1/outbox?wait=5 HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer abc\r\n\r\n",
        );
        assert_eq!(head.path(), "/v1/outbox");
        assert_eq!(query_parameter(head.query(), "wait"), Some("5"));
        assert_eq!(head.bearer_token(), Some("abc"));
        assert_eq!(head.content_length, None);
    }

    #[test]
    fn a_partial_head_waits_and_a_bare_lf_is_refused() {
        assert_eq!(parse(b"GET /v1/health HT"), Parsed::Incomplete);
        assert_eq!(
            parse(b"GET / HTTP/1.1\nHost: x\r\n\r\n"),
            Parsed::Invalid(400)
        );
        assert_eq!(parse(b"GET / HTTP/1.1\rX"), Parsed::Invalid(400));
    }

    #[test]
    fn the_strict_rules_hold() {
        let refused = |text: &str, status| {
            assert_eq!(parse(text.as_bytes()), Parsed::Invalid(status), "{text}")
        };
        refused("GET / HTTP/1.1\r\n\r\n", 400);
        refused("PATCH / HTTP/1.1\r\nHost: x\r\n\r\n", 501);
        refused("GET / HTTP/1.0\r\nHost: x\r\n\r\n", 505);
        refused("GET / HTTP/x\r\nHost: x\r\n\r\n", 400);
        refused("GET /a#b HTTP/1.1\r\nHost: x\r\n\r\n", 400);
        refused(
            "GET / HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n",
            501,
        );
        refused(
            "PUT / HTTP/1.1\r\nHost: x\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\n",
            400,
        );
        refused(
            "PUT / HTTP/1.1\r\nHost: x\r\nContent-Length: +1\r\n\r\n",
            400,
        );
        refused("GET / HTTP/1.1\r\nHost: x\r\nHost: y\r\n\r\n", 400);
        refused("GET / HTTP/1.1\r\nHost: x\r\n folded\r\n\r\n", 400);
        refused("GET / HTTP/1.1\r\nHost: x\r\nExpect: nothing\r\n\r\n", 417);
    }

    #[test]
    fn a_head_read_in_pieces_is_the_head_read_at_once() {
        let heads = [
            "PUT /v1/items/x/data HTTP/1.1".to_string()
                + CR
                + "Host: x"
                + CR
                + "Content-Length: 3"
                + CR
                + CR
                + "abc",
            "GET / HTTP/1.1".to_string() + CR + "Host: x" + CR + "Host: y" + CR + CR,
            "GET / HTTP/1.1".to_string() + "\n" + "Host: x" + CR + CR,
            "GET /a b HTTP/1.1".to_string() + CR + CR,
        ];
        for text in heads {
            let whole = parse(text.as_bytes());
            let mut scanner = HeadScanner::default();
            let mut last = Parsed::Incomplete;
            for end in 1..=text.len() {
                last = scanner.feed(&text.as_bytes()[..end]);
                if last != Parsed::Incomplete {
                    break;
                }
            }
            assert_eq!(last, whole, "{text:?}");
            assert!(scanner.scanned() <= text.len());
        }
        // The first is a real request, so the comparison above is not between two refusals.
        assert!(matches!(
            parse(heads_first().as_bytes()),
            Parsed::Complete(_, _)
        ));
    }

    fn heads_first() -> String {
        format!("PUT /v1/items/x/data HTTP/1.1{CR}Host: x{CR}Content-Length: 3{CR}{CR}abc")
    }

    // A head that comes a byte at a time costs one look at each byte, not one look at the whole of it per byte.
    #[test]
    fn a_head_fed_a_byte_at_a_time_is_scanned_once() {
        let mut text = format!("GET /v1/outbox HTTP/1.1{CR}Host: x{CR}");
        for i in 0..60 {
            text.push_str(&format!("X-Header-{i}: {}{CR}", "v".repeat(200)));
        }
        text.push_str(CR);
        assert!(text.len() < MAX_HEAD_BYTES);
        let mut scanner = HeadScanner::default();
        let mut last = Parsed::Incomplete;
        for end in 1..=text.len() {
            last = scanner.feed(&text.as_bytes()[..end]);
        }
        assert!(matches!(last, Parsed::Complete(_, used) if used == text.len()));
        // The last read ends the head and is not counted, which is a line at most.
        assert!(
            scanner.scanned() + 300 > text.len(),
            "scanned only {}",
            scanner.scanned()
        );
        assert!(
            scanner.scanned() <= text.len(),
            "{} looks at {} bytes",
            scanner.scanned(),
            text.len()
        );
    }

    const CR: &str = "\r\n";

    #[test]
    fn the_limits_hold() {
        let long = format!("GET /{} HTTP/1.1\r\nHost: x\r\n\r\n", "a".repeat(2100));
        assert_eq!(parse(long.as_bytes()), Parsed::Invalid(414));
        let mut many = String::from("GET / HTTP/1.1\r\nHost: x\r\n");
        for i in 0..70 {
            many.push_str(&format!("X-{i}: y\r\n"));
        }
        many.push_str("\r\n");
        assert_eq!(parse(many.as_bytes()), Parsed::Invalid(431));
        let huge = format!(
            "GET / HTTP/1.1\r\nHost: x\r\nX: {}\r\n\r\n",
            "a".repeat(MAX_HEAD_BYTES)
        );
        assert_eq!(parse(huge.as_bytes()), Parsed::Invalid(431));
    }

    #[test]
    fn the_head_keeps_the_bytes_of_the_body_after_it() {
        let text = "PUT /v1/items/x/data HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\nExpect: 100-continue\r\n\r\nabc";
        match parse(text.as_bytes()) {
            Parsed::Complete(head, used) => {
                assert_eq!(&text[used..], "abc");
                assert!(head.expects_continue);
                assert_eq!(head.content_length, Some(3));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_response_head_carries_length_and_close() {
        let head = response_head(206, &[("Accept-Ranges".into(), "bytes".into())], 5);
        assert_eq!(
            String::from_utf8(head).unwrap(),
            "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Length: 5\r\nConnection: close\r\n\r\n"
        );
    }
}
