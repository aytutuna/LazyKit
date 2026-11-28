//! Reads the text of an action's JavaScript when it is nothing but calls of the AF functions Acrobat writes for the
//! standard formats, calculations and ranges. Anything else is not understood and not run.

use lazy_pdf_annots::numfmt::parse_float;

/// An argument: a number, a string, a boolean, null or a list of those.
#[derive(Debug, Clone, PartialEq)]
pub enum Arg {
    Null,
    Number(f64),
    Text(String),
    Flag(bool),
    List(Vec<Arg>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct FormCall {
    pub name: String,
    pub args: Vec<Arg>,
}

impl FormCall {
    pub fn number(&self, index: usize, fallback: f64) -> f64 {
        match self.args.get(index) {
            Some(Arg::Number(n)) => *n,
            _ => fallback,
        }
    }

    pub fn text(&self, index: usize) -> &str {
        match self.args.get(index) {
            Some(Arg::Text(s)) => s,
            _ => "",
        }
    }

    pub fn flag(&self, index: usize, fallback: bool) -> bool {
        match self.args.get(index) {
            Some(Arg::Flag(b)) => *b,
            _ => fallback,
        }
    }
}

const MAX_LENGTH: usize = 4096;
const MAX_CALLS: usize = 64;
const MAX_ARGS: usize = 256;
const MAX_DEPTH: usize = 8;

const KNOWN: [&str; 17] = [
    "AFNumber_Format",
    "AFNumber_Keystroke",
    "AFPercent_Format",
    "AFPercent_Keystroke",
    "AFDate_Format",
    "AFDate_FormatEx",
    "AFDate_Keystroke",
    "AFDate_KeystrokeEx",
    "AFTime_Format",
    "AFTime_FormatEx",
    "AFTime_Keystroke",
    "AFTime_KeystrokeEx",
    "AFSpecial_Format",
    "AFSpecial_Keystroke",
    "AFSpecial_KeystrokeEx",
    "AFSimple_Calculate",
    "AFRange_Validate",
];

struct Parser {
    text: Vec<char>,
    at: usize,
}

/// The calls in the text, or none when it holds anything else.
pub fn parse(source: &str) -> Option<Vec<FormCall>> {
    let text: Vec<char> = source.chars().collect();
    if text.len() > MAX_LENGTH {
        return None;
    }
    let mut parser = Parser { text, at: 0 };
    let mut calls = Vec::new();
    loop {
        parser.skip();
        if parser.at >= parser.text.len() {
            return if calls.is_empty() { None } else { Some(calls) };
        }
        if calls.len() >= MAX_CALLS {
            return None;
        }
        calls.push(parser.call()?);
        parser.skip();
        if parser.peek() == ';' {
            parser.at += 1;
        }
    }
}

impl Parser {
    fn peek(&self) -> char {
        self.text.get(self.at).copied().unwrap_or('\0')
    }

    fn starts_with(&self, what: &str) -> bool {
        what.chars()
            .enumerate()
            .all(|(i, c)| self.text.get(self.at + i) == Some(&c))
    }

    fn call(&mut self) -> Option<FormCall> {
        let name = self.identifier();
        self.skip();
        if !KNOWN.contains(&name.as_str()) || self.peek() != '(' {
            return None;
        }
        self.at += 1;
        let args = self.arguments(')', 0)?;
        Some(FormCall { name, args })
    }

    fn arguments(&mut self, close: char, depth: usize) -> Option<Vec<Arg>> {
        let mut args = Vec::new();
        self.skip();
        if self.peek() == close {
            self.at += 1;
            return Some(args);
        }
        while args.len() < MAX_ARGS {
            if depth > MAX_DEPTH {
                return None;
            }
            args.push(self.value(depth)?);
            self.skip();
            let c = self.peek();
            self.at += 1;
            if c == close {
                return Some(args);
            }
            if c != ',' {
                return None;
            }
        }
        None
    }

    fn value(&mut self, depth: usize) -> Option<Arg> {
        self.skip();
        let c = self.peek();
        if c == '"' || c == '\'' {
            return self.quoted(c);
        }
        if c == '[' {
            self.at += 1;
            return self.arguments(']', depth + 1).map(Arg::List);
        }
        if matches!(c, '-' | '+' | '.') || c.is_ascii_digit() {
            let start = self.at;
            self.at += 1;
            while self.at < self.text.len()
                && (self.text[self.at].is_ascii_digit()
                    || matches!(self.text[self.at], '.' | 'e' | 'E'))
            {
                self.at += 1;
            }
            let token: String = self.text[start..self.at].iter().collect();
            return parse_float(&token).map(Arg::Number);
        }
        let word = self.identifier();
        match word.as_str() {
            "true" => Some(Arg::Flag(true)),
            "false" => Some(Arg::Flag(false)),
            "null" => Some(Arg::Null),
            "new" | "Array" => {
                if word == "new" {
                    self.skip();
                    if self.identifier() != "Array" {
                        return None;
                    }
                }
                self.skip();
                if self.peek() != '(' {
                    return None;
                }
                self.at += 1;
                self.arguments(')', depth + 1).map(Arg::List)
            }
            _ => None,
        }
    }

    fn quoted(&mut self, quote: char) -> Option<Arg> {
        let mut out = String::new();
        self.at += 1;
        while self.at < self.text.len() {
            let c = self.text[self.at];
            self.at += 1;
            if c == quote {
                return Some(Arg::Text(out));
            }
            if c != '\\' {
                out.push(c);
                continue;
            }
            let e = *self.text.get(self.at)?;
            self.at += 1;
            let hex: String = self.text.iter().skip(self.at).take(4).collect();
            if e == 'u' && hex.chars().count() == 4 && hex.chars().all(|h| h.is_ascii_hexdigit()) {
                let code = u32::from_str_radix(&hex, 16).unwrap();
                out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                self.at += 4;
            } else {
                out.push(match e {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    other => other,
                });
            }
        }
        None
    }

    fn identifier(&mut self) -> String {
        let start = self.at;
        while self.at < self.text.len()
            && (self.text[self.at].is_ascii_alphanumeric()
                || matches!(self.text[self.at], '_' | '$'))
        {
            self.at += 1;
        }
        self.text[start..self.at].iter().collect()
    }

    fn skip(&mut self) {
        while self.at < self.text.len() {
            if self.text[self.at].is_whitespace() {
                self.at += 1;
            } else if self.starts_with("//") {
                self.at = (self.at..self.text.len())
                    .find(|&i| self.text[i] == '\n')
                    .unwrap_or(self.text.len());
            } else if self.starts_with("/*") {
                let mut i = self.at + 2;
                let mut end = self.text.len();
                while i + 1 < self.text.len() {
                    if self.text[i] == '*' && self.text[i + 1] == '/' {
                        end = i + 2;
                        break;
                    }
                    i += 1;
                }
                self.at = end;
            } else {
                break;
            }
        }
    }
}
