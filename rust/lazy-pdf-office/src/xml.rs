//! A small non-validating XML reader for OOXML parts, written so that every engine reads a part alike. It reads UTF-8
//! and UTF-16 (BOM or not, strictly: bad bytes fail), elements, attributes, namespaces with prefixes resolved, text,
//! CDATA and the five predefined entities and numeric references. Line ends are normalized as the XML rules say.
//! There is no DTD: a DOCTYPE is refused, so no entity can be defined, let alone fetched. Comments and processing
//! instructions are dropped. Text on both sides of a comment is one text node. The parse is iterative.

use std::collections::HashMap;
use std::sync::Arc;

use crate::error::{Error, Result};

/// What an XML part may hold. Counts include namespace declarations; a document over a limit is refused, not cut.
#[derive(Debug, Clone, Copy)]
pub struct XmlLimits {
    pub max_depth: usize,
    pub max_elements: usize,
    pub max_attributes: usize,
    /// What the tree may cost in memory, estimated per element, attribute and text node.
    pub max_bytes: u64,
}

impl Default for XmlLimits {
    fn default() -> XmlLimits {
        XmlLimits {
            max_depth: 128,
            max_elements: 1_000_000,
            max_attributes: 128,
            max_bytes: 256 << 20,
        }
    }
}

#[derive(Debug)]
pub enum Node {
    Text(String),
    Element(Arc<Element>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute {
    pub uri: Arc<str>,
    pub name: String,
    pub value: String,
}

/// An element with its namespace resolved: `uri` and the local `name`. Namespace declarations are not attributes.
#[derive(Debug)]
pub struct Element {
    pub uri: Arc<str>,
    pub name: String,
    pub attributes: Vec<Attribute>,
    pub children: Vec<Node>,
}

impl Element {
    pub fn new(uri: &str, name: &str) -> Element {
        Element {
            uri: Arc::from(uri),
            name: name.to_string(),
            attributes: Vec::new(),
            children: Vec::new(),
        }
    }

    pub fn is(&self, uri: &str, name: &str) -> bool {
        &*self.uri == uri && self.name == name
    }

    pub fn elements(&self) -> impl Iterator<Item = &Arc<Element>> {
        self.children.iter().filter_map(|n| match n {
            Node::Element(e) => Some(e),
            Node::Text(_) => None,
        })
    }

    pub fn named<'a>(
        &'a self,
        uri: &'a str,
        name: &'a str,
    ) -> impl Iterator<Item = &'a Arc<Element>> {
        self.elements().filter(move |e| e.is(uri, name))
    }

    pub fn child(&self, uri: &str, name: &str) -> Option<&Arc<Element>> {
        self.elements().find(|e| e.is(uri, name))
    }

    pub fn attr_ns(&self, uri: &str, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|a| &*a.uri == uri && a.name == name)
            .map(|a| a.value.as_str())
    }

    /// An attribute with no namespace, which is how most of them are written.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attr_ns("", name)
    }

    /// The text directly inside the element, CDATA included, without that of its children.
    pub fn text(&self) -> String {
        let mut text = String::new();
        for n in &self.children {
            if let Node::Text(t) = n {
                text.push_str(t);
            }
        }
        text
    }
}

const XML_URI: &str = "http://www.w3.org/XML/1998/namespace";

fn bad(what: &str) -> Error {
    Error::damaged(format!("The XML is damaged: {what}"))
}

fn refused(what: &str) -> Error {
    Error::unsupported(format!("The XML is refused: {what}."))
}

fn decode(d: &[u8]) -> Result<String> {
    let invalid = || bad("the text is not valid UTF-8 or UTF-16.");
    let utf16 = |bytes: &[u8], big: bool| -> Result<String> {
        if !bytes.len().is_multiple_of(2) {
            return Err(invalid());
        }
        let units = bytes.as_chunks::<2>().0.iter().map(|&c| {
            if big {
                u16::from_be_bytes(c)
            } else {
                u16::from_le_bytes(c)
            }
        });
        char::decode_utf16(units)
            .collect::<std::result::Result<String, _>>()
            .map_err(|_| invalid())
    };
    if d.len() >= 3 && d[0] == 0xEF && d[1] == 0xBB && d[2] == 0xBF {
        return std::str::from_utf8(&d[3..])
            .map(str::to_string)
            .map_err(|_| invalid());
    }
    if d.len() >= 2 && (d[0] == 0xFE && d[1] == 0xFF || d[0] == 0 && d[1] == 0x3C) {
        return utf16(&d[if d[0] == 0xFE { 2 } else { 0 }..], true);
    }
    if d.len() >= 2 && (d[0] == 0xFF && d[1] == 0xFE || d[0] == 0x3C && d[1] == 0) {
        return utf16(&d[if d[0] == 0xFF { 2 } else { 0 }..], false);
    }
    std::str::from_utf8(d)
        .map(str::to_string)
        .map_err(|_| invalid())
}

#[cfg(test)]
pub fn parse(data: &[u8], limits: &XmlLimits) -> Result<Arc<Element>> {
    parse_counted(data, limits).map(|(root, _)| root)
}

/// Also returns the estimated size of the tree.
pub fn parse_counted(data: &[u8], limits: &XmlLimits) -> Result<(Arc<Element>, u64)> {
    let text = decode(data)?;
    Parser::new(&text, limits).run()
}

struct Frame {
    element: Element,
    qname: String,
    declared: Vec<String>,
}

struct Parser<'a> {
    s: &'a [u8],
    src: &'a str,
    i: usize,
    elements: usize,
    bytes: u64,
    empty: Arc<str>,
    stack: Vec<Frame>,
    bound: HashMap<String, Vec<Arc<str>>>,
    text: String,
    root: Option<Arc<Element>>,
    limits: &'a XmlLimits,
}

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r')
}

fn is_name_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c == b':' || c >= 0x80
}

fn is_name_char(c: u8) -> bool {
    is_name_start(c) || c.is_ascii_digit() || c == b'-' || c == b'.'
}

fn is_local_name(n: &str) -> bool {
    let b = n.as_bytes();
    !b.is_empty() && is_name_start(b[0]) && b[0] != b':' && !n.contains(':')
}

fn digit(c: u8, hex: bool) -> Option<u32> {
    match c {
        b'0'..=b'9' => Some(u32::from(c - b'0')),
        b'a'..=b'f' if hex => Some(u32::from(c - b'a') + 10),
        b'A'..=b'F' if hex => Some(u32::from(c - b'A') + 10),
        _ => None,
    }
}

impl<'a> Parser<'a> {
    fn new(src: &'a str, limits: &'a XmlLimits) -> Parser<'a> {
        let mut bound = HashMap::new();
        bound.insert("xml".to_string(), vec![Arc::from(XML_URI)]);
        Parser {
            s: src.as_bytes(),
            src,
            i: 0,
            elements: 0,
            bytes: 0,
            empty: Arc::from(""),
            stack: Vec::new(),
            bound,
            text: String::new(),
            root: None,
            limits,
        }
    }

    fn starts(&self, t: &str) -> bool {
        self.s[self.i..].starts_with(t.as_bytes())
    }

    fn find(&self, t: &str, from: usize) -> Option<usize> {
        self.src.get(from..)?.find(t).map(|p| p + from)
    }

    fn run(mut self) -> Result<(Arc<Element>, u64)> {
        while self.i < self.s.len() {
            if self.s[self.i] != b'<' {
                self.char_data()?;
            } else if self.starts("<?") {
                self.instruction()?;
            } else if self.starts("<!--") {
                self.comment()?;
            } else if self.starts("<![CDATA[") {
                self.cdata()?;
            } else if self.starts("<!DOCTYPE") {
                return Err(refused("a document type is not allowed"));
            } else if self.starts("<!") {
                return Err(bad("unknown markup declaration."));
            } else if self.starts("</") {
                self.end_tag()?;
            } else {
                self.start_tag()?;
            }
        }
        if !self.stack.is_empty() {
            return Err(bad("an element is not closed."));
        }
        let bytes = self.bytes;
        self.root
            .map(|root| (root, bytes))
            .ok_or_else(|| bad("there is no root element."))
    }

    fn skip_space(&mut self) {
        while self.i < self.s.len() && is_space(self.s[self.i]) {
            self.i += 1;
        }
    }

    fn name(&mut self) -> Result<String> {
        let start = self.i;
        if self.i >= self.s.len() || !is_name_start(self.s[self.i]) {
            return Err(bad("a name was expected."));
        }
        while self.i < self.s.len() && is_name_char(self.s[self.i]) {
            self.i += 1;
        }
        Ok(self.src[start..self.i].to_string())
    }

    fn char_data(&mut self) -> Result<()> {
        let inside = !self.stack.is_empty();
        while self.i < self.s.len() && self.s[self.i] != b'<' {
            let c = self.s[self.i];
            if !inside {
                if !is_space(c) {
                    return Err(bad("text outside the root element."));
                }
                self.i += 1;
            } else if c == b'&' {
                self.i += 1;
                let mut into = std::mem::take(&mut self.text);
                let r = self.reference(&mut into);
                self.text = into;
                r?;
            } else if c == b'\r' {
                self.i += 1;
                if self.i < self.s.len() && self.s[self.i] == b'\n' {
                    self.i += 1;
                }
                self.text.push('\n');
            } else {
                // A run of ordinary bytes goes in whole; the stops are ASCII, so the cut is on a character edge.
                let start = self.i;
                while self.i < self.s.len() && !matches!(self.s[self.i], b'<' | b'&' | b'\r') {
                    self.i += 1;
                }
                self.text.push_str(&self.src[start..self.i]);
            }
        }
        Ok(())
    }

    fn reference(&mut self, into: &mut String) -> Result<()> {
        if self.i < self.s.len() && self.s[self.i] == b'#' {
            self.i += 1;
            let hex = self.i < self.s.len() && self.s[self.i] == b'x';
            if hex {
                self.i += 1;
            }
            let start = self.i;
            let mut value = 0u32;
            while self.i < self.s.len() && self.s[self.i] != b';' {
                let d = digit(self.s[self.i], hex);
                match d {
                    Some(d) if self.i - start < 8 => {
                        value = value * if hex { 16 } else { 10 } + d;
                    }
                    _ => return Err(bad("a character reference is not a number.")),
                }
                self.i += 1;
            }
            if self.i >= self.s.len() || self.i == start {
                return Err(bad("a character reference is not closed."));
            }
            self.i += 1;
            let ok =
                matches!(value, 9 | 10 | 13 | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF);
            if !ok {
                return Err(bad("a character reference is not a legal character."));
            }
            into.push(
                char::from_u32(value)
                    .ok_or_else(|| bad("a character reference is not a legal character."))?,
            );
            return Ok(());
        }
        let window = &self.s[self.i..(self.i + 5).min(self.s.len())];
        let end = window
            .iter()
            .position(|&b| b == b';')
            .ok_or_else(|| bad("an entity is not closed or not known."))?;
        let name = &self.s[self.i..self.i + end];
        let c = match name {
            b"lt" => '<',
            b"gt" => '>',
            b"amp" => '&',
            b"quot" => '"',
            b"apos" => '\'',
            _ => {
                return Err(bad(&format!(
                    "the entity &{}; is not defined.",
                    String::from_utf8_lossy(name)
                )));
            }
        };
        into.push(c);
        self.i += end + 1;
        Ok(())
    }

    fn comment(&mut self) -> Result<()> {
        let end = self
            .find("-->", self.i + 4)
            .ok_or_else(|| bad("a comment is not closed."))?;
        self.i = end + 3;
        Ok(())
    }

    fn cdata(&mut self) -> Result<()> {
        if self.stack.is_empty() {
            return Err(bad("CDATA outside the root element."));
        }
        let end = self
            .find("]]>", self.i + 9)
            .ok_or_else(|| bad("a CDATA section is not closed."))?;
        let body = &self.src[self.i + 9..end];
        let mut chars = body.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\r' {
                if chars.peek() == Some(&'\n') {
                    continue;
                }
                self.text.push('\n');
            } else {
                self.text.push(c);
            }
        }
        self.i = end + 3;
        Ok(())
    }

    fn instruction(&mut self) -> Result<()> {
        let first = self.i == 0;
        self.i += 2;
        let target = self.name()?;
        let end = self
            .find("?>", self.i)
            .ok_or_else(|| bad("a processing instruction is not closed."))?;
        if target.eq_ignore_ascii_case("xml") {
            if !first || target != "xml" {
                return Err(bad("the XML declaration is not at the start."));
            }
            check_encoding(&self.src[self.i..end])?;
        }
        self.i = end + 2;
        Ok(())
    }

    // The tree costs more than the text it came from: an element is an allocation, a name and a slot in its parent.
    fn charge(&mut self, bytes: usize) -> Result<()> {
        self.bytes += bytes as u64;
        if self.bytes > self.limits.max_bytes {
            return Err(refused("the part is too large to hold"));
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        if self.text.is_empty() {
            return Ok(());
        }
        let text = std::mem::take(&mut self.text);
        self.charge(48 + text.len())?;
        if let Some(top) = self.stack.last_mut() {
            top.element.children.push(Node::Text(text));
        }
        Ok(())
    }

    fn start_tag(&mut self) -> Result<()> {
        self.i += 1;
        let qname = self.name()?;
        let mut raw: Vec<(String, String)> = Vec::new();
        let mut empty = false;
        loop {
            let before = self.i;
            self.skip_space();
            if self.i >= self.s.len() {
                return Err(bad("a tag is not closed."));
            }
            if self.s[self.i] == b'>' {
                self.i += 1;
                break;
            }
            if self.s[self.i] == b'/' {
                if self.i + 1 >= self.s.len() || self.s[self.i + 1] != b'>' {
                    return Err(bad("a tag is not closed."));
                }
                self.i += 2;
                empty = true;
                break;
            }
            if self.i == before {
                return Err(bad("attributes need a space before them."));
            }
            let name = self.name()?;
            self.skip_space();
            if self.i >= self.s.len() || self.s[self.i] != b'=' {
                return Err(bad("an attribute has no value."));
            }
            self.i += 1;
            self.skip_space();
            if self.i >= self.s.len() || !matches!(self.s[self.i], b'"' | b'\'') {
                return Err(bad("an attribute value is not quoted."));
            }
            if raw.iter().any(|r| r.0 == name) {
                return Err(bad(&format!("the attribute {name} is given twice.")));
            }
            let value = self.attribute_value()?;
            raw.push((name, value));
            if raw.len() > self.limits.max_attributes {
                return Err(refused("an element has too many attributes"));
            }
        }
        if self.root.is_some() && self.stack.is_empty() {
            return Err(bad("there is more than one root element."));
        }
        self.elements += 1 + raw.len();
        let attributes: usize = raw.iter().map(|(n, v)| 96 + n.len() + v.len()).sum();
        self.charge(224 + qname.len() + attributes)?;
        if self.elements > self.limits.max_elements {
            return Err(refused("the part has too many elements"));
        }
        if self.stack.len() >= self.limits.max_depth {
            return Err(refused("the elements are nested too deep"));
        }
        if !self.stack.is_empty() {
            self.flush()?;
        }

        let mut declared = Vec::new();
        for (name, value) in &raw {
            let prefix = if name == "xmlns" {
                Some("")
            } else {
                name.strip_prefix("xmlns:")
            };
            let Some(prefix) = prefix else { continue };
            if prefix == "xmlns"
                || prefix == "xml" && value != XML_URI
                || !prefix.is_empty() && value.is_empty()
            {
                return Err(bad("a namespace declaration is not allowed."));
            }
            if prefix != "xml" {
                self.bind(prefix, value, &mut declared)?;
            }
        }
        let (uri, local) = self.resolve(&qname, true)?;
        let mut attributes: Vec<Attribute> = Vec::new();
        for (name, value) in raw {
            if name == "xmlns" || name.starts_with("xmlns:") {
                continue;
            }
            let (auri, alocal) = self.resolve(&name, false)?;
            if attributes.iter().any(|a| a.uri == auri && a.name == alocal) {
                return Err(bad(&format!("the attribute {name} is given twice.")));
            }
            attributes.push(Attribute {
                uri: auri,
                name: alocal,
                value,
            });
        }
        let element = Element {
            uri,
            name: local,
            attributes,
            children: Vec::new(),
        };
        if empty {
            self.unbind(&declared);
            self.attach(element);
        } else {
            self.stack.push(Frame {
                element,
                qname,
                declared,
            });
        }
        Ok(())
    }

    fn attach(&mut self, element: Element) {
        let element = Arc::new(element);
        match self.stack.last_mut() {
            Some(top) => top.element.children.push(Node::Element(element)),
            None => self.root = Some(element),
        }
    }

    fn bind(&mut self, prefix: &str, uri: &str, declared: &mut Vec<String>) -> Result<()> {
        if !prefix.is_empty() && !is_local_name(prefix) {
            return Err(bad("a namespace prefix is not a name."));
        }
        self.bound
            .entry(prefix.to_string())
            .or_default()
            .push(Arc::from(uri));
        declared.push(prefix.to_string());
        Ok(())
    }

    fn unbind(&mut self, declared: &[String]) {
        for prefix in declared {
            if let Some(list) = self.bound.get_mut(prefix) {
                list.pop();
            }
        }
    }

    fn resolve(&self, qname: &str, is_element: bool) -> Result<(Arc<str>, String)> {
        let Some(colon) = qname.find(':') else {
            let uri = if is_element {
                self.bound
                    .get("")
                    .and_then(|d| d.last())
                    .cloned()
                    .unwrap_or_else(|| self.empty.clone())
            } else {
                self.empty.clone()
            };
            return Ok((uri, qname.to_string()));
        };
        let (prefix, local) = (&qname[..colon], &qname[colon + 1..]);
        if !is_local_name(local) || !is_local_name(prefix) {
            return Err(bad(&format!("the name {qname} is not a qualified name.")));
        }
        match self.bound.get(prefix).and_then(|u| u.last()) {
            Some(uri) => Ok((uri.clone(), local.to_string())),
            None => Err(bad(&format!("the prefix {prefix} is not declared."))),
        }
    }

    fn attribute_value(&mut self) -> Result<String> {
        let quote = self.s[self.i];
        self.i += 1;
        let mut sb = String::new();
        loop {
            if self.i >= self.s.len() {
                return Err(bad("an attribute value is not closed."));
            }
            let c = self.s[self.i];
            if c == quote {
                self.i += 1;
                return Ok(sb);
            }
            if c == b'<' {
                return Err(bad("an attribute value has a <."));
            }
            if c == b'&' {
                self.i += 1;
                self.reference(&mut sb)?;
            } else if c == b'\r' {
                self.i += 1;
                if self.i < self.s.len() && self.s[self.i] == b'\n' {
                    self.i += 1;
                }
                sb.push(' ');
            } else if matches!(c, b'\n' | b'\t') {
                self.i += 1;
                sb.push(' ');
            } else {
                let start = self.i;
                while self.i < self.s.len()
                    && !matches!(self.s[self.i], b'<' | b'&' | b'\r' | b'\n' | b'\t')
                    && self.s[self.i] != quote
                {
                    self.i += 1;
                }
                sb.push_str(&self.src[start..self.i]);
            }
        }
    }

    fn end_tag(&mut self) -> Result<()> {
        self.i += 2;
        let qname = self.name()?;
        self.skip_space();
        if self.i >= self.s.len() || self.s[self.i] != b'>' {
            return Err(bad("an end tag is not closed."));
        }
        self.i += 1;
        match self.stack.last() {
            Some(top) if top.qname == qname => {}
            _ => return Err(bad(&format!("the end tag {qname} does not match."))),
        }
        self.flush()?;
        let frame = self
            .stack
            .pop()
            .ok_or_else(|| bad("an end tag has no start."))?;
        self.unbind(&frame.declared);
        self.attach(frame.element);
        Ok(())
    }
}

fn check_encoding(declaration: &str) -> Result<()> {
    let Some(at) = declaration.find("encoding") else {
        return Ok(());
    };
    let rest = &declaration[at..];
    let q = rest
        .find(['"', '\''])
        .ok_or_else(|| bad("the encoding in the declaration is not quoted."))?;
    let quote = rest.as_bytes()[q] as char;
    let close = rest[q + 1..]
        .find(quote)
        .ok_or_else(|| bad("the encoding in the declaration is not quoted."))?;
    let name = rest[q + 1..q + 1 + close].to_lowercase();
    if !matches!(name.as_str(), "utf-8" | "utf-16" | "us-ascii") {
        return Err(refused(&format!("the encoding {name} is not supported")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_str(s: &str) -> Result<Arc<Element>> {
        parse(s.as_bytes(), &XmlLimits::default())
    }

    #[test]
    fn reads_namespaces_text_and_entities() {
        let root = parse_str(
            "<?xml version=\"1.0\"?><a:r xmlns:a=\"urn:a\" xmlns=\"urn:d\" a:x=\"1\" y='&lt;&#65;&#x42;'>t&amp;\r\n<!-- c -->u<![CDATA[<v>]]><b/></a:r>",
        )
        .unwrap();
        assert!(root.is("urn:a", "r"));
        assert_eq!(root.attr_ns("urn:a", "x"), Some("1"));
        assert_eq!(root.attr("y"), Some("<AB"));
        assert_eq!(root.text(), "t&\nu<v>");
        assert!(root.child("urn:d", "b").is_some());
    }

    #[test]
    fn refuses_what_it_should() {
        assert!(parse_str("<!DOCTYPE a><a/>").is_err());
        assert!(parse_str("<a><b></a>").is_err());
        assert!(parse_str("<a>&nope;</a>").is_err());
        assert!(parse_str("<a/><b/>").is_err());
        assert!(parse_str("<a x=\"1\" x=\"2\"/>").is_err());
        assert!(parse_str("<p:a/>").is_err());
        assert!(parse_str("text<a/>").is_err());
    }

    #[test]
    fn bounds_depth_and_count() {
        let deep = "<a>".repeat(200) + &"</a>".repeat(200);
        assert!(parse_str(&deep).is_err());
        let limits = XmlLimits {
            max_elements: 10,
            ..XmlLimits::default()
        };
        let wide = format!("<a>{}</a>", "<b/>".repeat(20));
        assert!(parse(wide.as_bytes(), &limits).is_err());
    }

    #[test]
    fn reads_utf16() {
        let mut bytes = vec![0xFF, 0xFE];
        for u in "<a>h\u{e9}</a>".encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(
            parse(&bytes, &XmlLimits::default()).unwrap().text(),
            "h\u{e9}"
        );
        assert!(
            parse(
                &[b'<', b'a', b'>', 0xFF, b'<', b'/', b'a', b'>'],
                &XmlLimits::default()
            )
            .is_err()
        );
    }
}
