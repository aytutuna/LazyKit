//! A small XML reader for the markup the annotation code reads: rich text, XFDF. It reads what .NET's XmlReader reads
//! with the DTD refused and the checks on: namespaces are resolved, line ends and attribute white space normalized,
//! and anything that is not well-formed is an error. Nothing is fetched and no entity is defined.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub struct XmlError(pub String);

impl fmt::Display for XmlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn error<T>(message: &str) -> Result<T, XmlError> {
    Err(XmlError(message.to_string()))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Attr {
    pub prefix: String,
    pub local: String,
    pub ns: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Element {
    pub prefix: String,
    pub local: String,
    pub ns: String,
    pub attrs: Vec<Attr>,
    pub children: Vec<Node>,
    /// Written as `<a/>`.
    pub empty: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Element(Element),
    Text(String),
    CData(String),
    Comment(String),
    Pi(String, String),
}

impl Element {
    /// The value of an attribute with no namespace.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|a| a.prefix.is_empty() && a.local == name)
            .map(|a| a.value.as_str())
    }

    pub fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|n| match n {
            Node::Element(e) => Some(e),
            _ => None,
        })
    }

    /// The text of the element and what is below it, CDATA included.
    pub fn value(&self) -> String {
        let mut out = String::new();
        self.collect(&mut out);
        out
    }

    fn collect(&self, out: &mut String) {
        for n in &self.children {
            match n {
                Node::Text(t) | Node::CData(t) => out.push_str(t),
                Node::Element(e) => e.collect(out),
                _ => {}
            }
        }
    }
}

const MAX_DEPTH: usize = 256;
/// The bytes of a document the reader takes, as the reference's limit of 64 million characters.
const MAX_DOCUMENT: usize = 64 << 20;
const MAX_NODES: usize = 4_000_000;

/// The text of a file as the reader decodes it: a byte order mark decides between UTF-8 and UTF-16, else UTF-8.
pub fn decode(bytes: &[u8]) -> Result<String, XmlError> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8(rest.to_vec()).or_else(|_| error("invalid UTF-8"));
    }
    let utf16 = |rest: &[u8], big: bool| -> Result<String, XmlError> {
        if !rest.len().is_multiple_of(2) {
            return error("invalid UTF-16");
        }
        let units: Vec<u16> = rest
            .chunks(2)
            .map(|p| {
                if big {
                    u16::from_be_bytes([p[0], p[1]])
                } else {
                    u16::from_le_bytes([p[0], p[1]])
                }
            })
            .collect();
        String::from_utf16(&units).or_else(|_| error("invalid UTF-16"))
    };
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, false);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, true);
    }
    String::from_utf8(bytes.to_vec()).or_else(|_| error("invalid UTF-8"))
}

/// A document: one root element, with comments and processing instructions around it.
pub fn parse_document(text: &str) -> Result<Element, XmlError> {
    if text.len() > MAX_DOCUMENT {
        return error("the document is too long");
    }
    let nodes = Reader::new(text).run(false)?;
    let mut root = None;
    for node in nodes {
        match node {
            Node::Element(e) => {
                if root.replace(e).is_some() {
                    return error("multiple root elements");
                }
            }
            Node::Text(t) => {
                if !t.chars().all(is_space) {
                    return error("text outside the root element");
                }
            }
            Node::CData(_) => return error("text outside the root element"),
            _ => {}
        }
    }
    root.ok_or_else(|| XmlError("no root element".into()))
}

/// A fragment: any number of elements and text at the top.
pub fn parse_fragment(text: &str) -> Result<Vec<Node>, XmlError> {
    Reader::new(text).run(true)
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

fn is_xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
}

fn is_name_start(c: char) -> bool {
    c == '_'
        || c == ':'
        || c.is_alphabetic()
        || matches!(c, '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{2FF}' | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}' | '\u{200C}'..='\u{200D}' | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}' | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}' | '\u{10000}'..='\u{EFFFF}')
}

fn is_name_char(c: char) -> bool {
    is_name_start(c)
        || c == '-'
        || c == '.'
        || c.is_ascii_digit()
        || c == '\u{B7}'
        || matches!(c, '\u{300}'..='\u{36F}' | '\u{203F}'..='\u{2040}')
}

struct Reader {
    chars: Vec<char>,
    at: usize,
    count: usize,
}

struct Scope {
    names: Vec<(String, String)>,
}

impl Reader {
    fn new(text: &str) -> Reader {
        // Line ends are LF from here on.
        let mut chars = Vec::with_capacity(text.len());
        let mut iter = text.chars().peekable();
        while let Some(c) = iter.next() {
            if c == '\r' {
                if iter.peek() == Some(&'\n') {
                    iter.next();
                }
                chars.push('\n');
            } else {
                chars.push(c);
            }
        }
        Reader {
            chars,
            at: 0,
            count: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn starts_with(&self, what: &str) -> bool {
        what.chars()
            .enumerate()
            .all(|(i, c)| self.chars.get(self.at + i) == Some(&c))
    }

    fn run(&mut self, fragment: bool) -> Result<Vec<Node>, XmlError> {
        if self.peek() == Some('\u{FEFF}') {
            self.at += 1;
        }
        if self.starts_with("<?xml")
            && self
                .chars
                .get(self.at + 5)
                .is_some_and(|c| is_space(*c) || *c == '?')
        {
            self.declaration()?;
        }
        let mut scope = Scope {
            names: vec![
                ("xml".into(), "http://www.w3.org/XML/1998/namespace".into()),
                (String::new(), String::new()),
            ],
        };
        let nodes = self.content(&mut scope, 0, true, fragment)?;
        if self.at < self.chars.len() {
            return error("unexpected end element");
        }
        Ok(nodes)
    }

    fn declaration(&mut self) -> Result<(), XmlError> {
        let end = (self.at..self.chars.len())
            .find(|&i| self.chars[i] == '?' && self.chars.get(i + 1) == Some(&'>'))
            .ok_or_else(|| XmlError("unterminated declaration".into()))?;
        let body: String = self.chars[self.at + 5..end].iter().collect();
        self.at = end + 2;
        let mut parts = Vec::new();
        let mut rest = body.trim_start();
        if body.len() == rest.len() {
            return error("bad declaration");
        }
        while !rest.is_empty() {
            let eq = rest
                .find('=')
                .ok_or_else(|| XmlError("bad declaration".into()))?;
            let name = rest[..eq].trim();
            let after = rest[eq + 1..].trim_start();
            let quote = after.chars().next().filter(|c| *c == '"' || *c == '\'');
            let Some(q) = quote else {
                return error("bad declaration");
            };
            let close = after[1..]
                .find(q)
                .ok_or_else(|| XmlError("bad declaration".into()))?;
            parts.push((name.to_string(), after[1..1 + close].to_string()));
            rest = after[close + 2..].trim_start();
        }
        match parts.first() {
            Some((n, v)) if n == "version" && v == "1.0" => {}
            _ => return error("bad declaration"),
        }
        let mut next = 1;
        if let Some((n, v)) = parts.get(next)
            && n == "encoding"
        {
            if v.is_empty() {
                return error("bad declaration");
            }
            next += 1;
        }
        if let Some((n, v)) = parts.get(next)
            && n == "standalone"
            && (v == "yes" || v == "no")
        {
            next += 1;
        }
        if next != parts.len() {
            return error("bad declaration");
        }
        Ok(())
    }

    fn count(&mut self) -> Result<(), XmlError> {
        self.count += 1;
        if self.count > MAX_NODES {
            return error("too many nodes");
        }
        Ok(())
    }

    // The content up to the end tag of the open element (or the end of the text at the top).
    fn content(
        &mut self,
        scope: &mut Scope,
        depth: usize,
        top: bool,
        fragment: bool,
    ) -> Result<Vec<Node>, XmlError> {
        if depth > MAX_DEPTH {
            return error("too deep");
        }
        let mut nodes = Vec::new();
        let mut text = String::new();
        loop {
            let Some(c) = self.peek() else {
                if !top {
                    return error("unexpected end of the file");
                }
                break;
            };
            if c == '<' {
                if self.starts_with("</") {
                    if top {
                        return error("unexpected end element");
                    }
                    break;
                }
                if !text.is_empty() {
                    nodes.push(Node::Text(std::mem::take(&mut text)));
                }
                self.count()?;
                if self.starts_with("<!--") {
                    nodes.push(self.comment()?);
                } else if self.starts_with("<![CDATA[") {
                    if top && !fragment {
                        return error("CDATA outside the root element");
                    }
                    nodes.push(self.cdata()?);
                } else if self.starts_with("<!") {
                    return error("DTD is prohibited");
                } else if self.starts_with("<?") {
                    nodes.push(self.pi()?);
                } else {
                    nodes.push(Node::Element(self.element(scope, depth, fragment)?));
                }
            } else if c == '&' {
                text.push(self.entity()?);
            } else {
                if c == ']' && self.starts_with("]]>") {
                    return error("]]> in text");
                }
                if !is_xml_char(c) {
                    return error("invalid character");
                }
                text.push(c);
                self.at += 1;
            }
        }
        if !text.is_empty() {
            nodes.push(Node::Text(text));
        }
        Ok(nodes)
    }

    fn entity(&mut self) -> Result<char, XmlError> {
        let start = self.at;
        self.at += 1;
        let end = (self.at..self.chars.len().min(self.at + 40))
            .find(|&i| self.chars[i] == ';')
            .ok_or_else(|| XmlError("bad entity".into()))?;
        let body: String = self.chars[self.at..end].iter().collect();
        self.at = end + 1;
        let c = match body.as_str() {
            "lt" => '<',
            "gt" => '>',
            "amp" => '&',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let number = if let Some(hex) = body.strip_prefix("#x") {
                    (!hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()))
                        .then(|| u32::from_str_radix(hex.trim_start_matches('0'), 16).unwrap_or(0))
                        .filter(|_| hex.trim_start_matches('0').len() <= 8)
                } else if let Some(dec) = body.strip_prefix('#') {
                    (!dec.is_empty() && dec.chars().all(|c| c.is_ascii_digit()))
                        .then(|| dec.trim_start_matches('0').parse::<u32>().unwrap_or(0))
                        .filter(|_| dec.trim_start_matches('0').len() <= 10)
                } else {
                    None
                };
                match number.and_then(char::from_u32).filter(|c| is_xml_char(*c)) {
                    Some(c) => c,
                    None => {
                        self.at = start;
                        return error("bad entity");
                    }
                }
            }
        };
        Ok(c)
    }

    fn comment(&mut self) -> Result<Node, XmlError> {
        self.at += 4;
        let mut body = String::new();
        loop {
            let Some(c) = self.peek() else {
                return error("unterminated comment");
            };
            if self.starts_with("--") {
                if self.starts_with("-->") {
                    self.at += 3;
                    return Ok(Node::Comment(body));
                }
                return error("-- in a comment");
            }
            if !is_xml_char(c) {
                return error("invalid character");
            }
            body.push(c);
            self.at += 1;
        }
    }

    fn cdata(&mut self) -> Result<Node, XmlError> {
        self.at += 9;
        let mut body = String::new();
        loop {
            let Some(c) = self.peek() else {
                return error("unterminated CDATA");
            };
            if self.starts_with("]]>") {
                self.at += 3;
                return Ok(Node::CData(body));
            }
            if !is_xml_char(c) {
                return error("invalid character");
            }
            body.push(c);
            self.at += 1;
        }
    }

    fn pi(&mut self) -> Result<Node, XmlError> {
        self.at += 2;
        let target = self.name()?;
        if target.eq_ignore_ascii_case("xml") {
            return error("the XML declaration is only allowed at the start");
        }
        let mut data = String::new();
        if self.starts_with("?>") {
            self.at += 2;
            return Ok(Node::Pi(target, data));
        }
        if !self.peek().is_some_and(is_space) {
            return error("bad processing instruction");
        }
        while self.peek().is_some_and(is_space) {
            self.at += 1;
        }
        loop {
            let Some(c) = self.peek() else {
                return error("unterminated processing instruction");
            };
            if self.starts_with("?>") {
                self.at += 2;
                return Ok(Node::Pi(target, data));
            }
            if !is_xml_char(c) {
                return error("invalid character");
            }
            data.push(c);
            self.at += 1;
        }
    }

    fn name(&mut self) -> Result<String, XmlError> {
        let start = self.at;
        match self.peek() {
            Some(c) if is_name_start(c) => self.at += 1,
            _ => return error("bad name"),
        }
        while self.peek().is_some_and(is_name_char) {
            self.at += 1;
        }
        Ok(self.chars[start..self.at].iter().collect())
    }

    fn skip_space(&mut self) -> bool {
        let start = self.at;
        while self.peek().is_some_and(is_space) {
            self.at += 1;
        }
        self.at > start
    }

    fn element(
        &mut self,
        scope: &mut Scope,
        depth: usize,
        fragment: bool,
    ) -> Result<Element, XmlError> {
        self.at += 1;
        let qname = self.name()?;
        let mut raw: Vec<(String, String)> = Vec::new();
        let mut names = std::collections::HashSet::new();
        loop {
            let spaced = self.skip_space();
            match self.peek() {
                Some('/') | Some('>') => break,
                Some(_) if spaced => {
                    let name = self.name()?;
                    self.skip_space();
                    if self.peek() != Some('=') {
                        return error("attribute without a value");
                    }
                    self.at += 1;
                    self.skip_space();
                    let value = self.attribute_value()?;
                    if !names.insert(name.clone()) {
                        return error("duplicate attribute");
                    }
                    raw.push((name, value));
                }
                _ => return error("bad start tag"),
            }
        }
        let empty = if self.peek() == Some('/') {
            self.at += 1;
            if self.peek() != Some('>') {
                return error("bad start tag");
            }
            true
        } else {
            false
        };
        self.at += 1;
        let mark = scope.names.len();
        for (name, value) in &raw {
            if name == "xmlns" {
                scope.names.push((String::new(), value.clone()));
            } else if let Some(prefix) = name.strip_prefix("xmlns:") {
                if prefix.contains(':') || value.is_empty() {
                    return error("bad namespace declaration");
                }
                scope.names.push((prefix.to_string(), value.clone()));
            }
        }
        let lookup = |scope: &Scope, prefix: &str| -> Option<String> {
            scope
                .names
                .iter()
                .rev()
                .find(|(p, _)| p == prefix)
                .map(|(_, u)| u.clone())
        };
        let split = |q: &str| -> Result<(String, String), XmlError> {
            match q.split_once(':') {
                Some((p, l)) if !p.is_empty() && !l.is_empty() && !l.contains(':') => {
                    Ok((p.to_string(), l.to_string()))
                }
                Some(_) => error("bad qualified name"),
                None => Ok((String::new(), q.to_string())),
            }
        };
        let (prefix, local) = split(&qname)?;
        let Some(ns) = lookup(scope, &prefix) else {
            return error("undeclared prefix");
        };
        let mut attrs = Vec::new();
        for (name, value) in raw {
            let (p, l) = if name == "xmlns" {
                (String::new(), "xmlns".to_string())
            } else {
                split(&name)?
            };
            let ns = if name == "xmlns" || p == "xmlns" {
                "http://www.w3.org/2000/xmlns/".to_string()
            } else if p.is_empty() {
                String::new()
            } else {
                match lookup(scope, &p) {
                    Some(ns) => ns,
                    None => return error("undeclared prefix"),
                }
            };
            attrs.push(Attr {
                prefix: p,
                local: l,
                ns,
                value,
            });
        }
        let mut qualified = std::collections::HashSet::new();
        for a in &attrs {
            if !a.ns.is_empty() && !qualified.insert((a.ns.as_str(), a.local.as_str())) {
                return error("duplicate attribute");
            }
        }
        let mut element = Element {
            prefix,
            local,
            ns,
            attrs,
            children: Vec::new(),
            empty,
        };
        if !empty {
            element.children = self.content(scope, depth + 1, false, fragment)?;
            self.at += 2;
            let end = self.name()?;
            self.skip_space();
            if end != qname || self.peek() != Some('>') {
                return error("mismatched end tag");
            }
            self.at += 1;
        }
        scope.names.truncate(mark);
        Ok(element)
    }

    fn attribute_value(&mut self) -> Result<String, XmlError> {
        let quote = match self.peek() {
            Some(q @ ('"' | '\'')) => q,
            _ => return error("attribute value without quotes"),
        };
        self.at += 1;
        let mut out = String::new();
        loop {
            let Some(c) = self.peek() else {
                return error("unterminated attribute");
            };
            if c == quote {
                self.at += 1;
                return Ok(out);
            }
            match c {
                '<' => return error("< in an attribute"),
                '&' => out.push(self.entity()?),
                '\t' | '\n' => {
                    out.push(' ');
                    self.at += 1;
                }
                c if !is_xml_char(c) => return error("invalid character"),
                c => {
                    out.push(c);
                    self.at += 1;
                }
            }
        }
    }
}
