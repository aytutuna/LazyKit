//! The one reader of the addresses a certificate or a request names. What it refuses is never sent, and the hosts listed to a
//! person before validation data is fetched are the hosts it reads here.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    pub tls: bool,
    /// Lower case; an IPv6 address without its brackets.
    pub host: String,
    pub port: u16,
    pub authority: String,
    /// The path and query, starting with "/", with only printable ASCII.
    pub path: String,
}

fn host_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']' | '%')
}

impl Url {
    /// An http or https address of printable ASCII: no spaces, control characters or non-ASCII (a line break in an address would
    /// start another request), no user name, and a plain host.
    pub fn parse(url: &str) -> Option<Url> {
        if url.is_empty()
            || url.len() > 2048
            || !url.bytes().all(|b| (0x21..=0x7E).contains(&b))
            || url.contains('\\')
        {
            return None;
        }
        let (tls, rest) = if let Some(r) = strip_scheme(url, "https://") {
            (true, r)
        } else {
            (false, strip_scheme(url, "http://")?)
        };
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, tail) = rest.split_at(end);
        if authority.is_empty() || authority.contains('@') {
            return None;
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p))
                if !authority.ends_with(']')
                    && !p.is_empty()
                    && p.bytes().all(|b| b.is_ascii_digit()) =>
            {
                (h, p.parse().ok()?)
            }
            _ => (authority, if tls { 443 } else { 80 }),
        };
        let host = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        if host.is_empty() || !host.chars().all(host_char) || host.starts_with('.') {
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
            host,
            port,
            authority: authority.to_string(),
            path,
        })
    }

    /// "http" or "https".
    pub fn scheme(&self) -> &'static str {
        if self.tls { "https" } else { "http" }
    }
}

fn strip_scheme<'a>(url: &'a str, scheme: &str) -> Option<&'a str> {
    url.get(..scheme.len())
        .filter(|s| s.eq_ignore_ascii_case(scheme))
        .map(|_| &url[scheme.len()..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_plain_addresses_and_refuses_the_rest() {
        let u = Url::parse("HTTP://Example.COM:8080/a/b?c=d#frag").unwrap();
        assert_eq!(
            (u.tls, u.host.as_str(), u.port, u.path.as_str()),
            (false, "example.com", 8080, "/a/b?c=d")
        );
        assert_eq!(Url::parse("https://[::1]/x").unwrap().host, "::1");
        for bad in [
            "",
            "ftp://x/",
            "http://",
            "http://u@h/",
            "http://h/a b",
            "http://h/a\r\nHost: x",
            "http://h/\u{e9}",
            "http://h/a\\b",
            "http://.h/",
            "http://h h/",
        ] {
            assert!(Url::parse(bad).is_none(), "{bad:?}");
        }
    }
}
