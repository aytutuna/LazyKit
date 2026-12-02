use std::cell::RefCell;

// A small backtracking matcher for the date patterns of receipt_date.rs, so they read as they do in the C# and Swift copies and
// match the same text (leftmost, alternatives in order, greedy repeats), without a regex crate. It knows what those patterns
// use: literals, [..] classes, groups (capturing, (?:..), (?!..) and a fixed-width (?<!..)), |, ?, {m} and {m,n}, and \N.

#[derive(Debug)]
enum Node {
    Char(char),
    Class(Vec<(char, char)>),
    Group(Option<usize>, Vec<Vec<Node>>),
    Repeat(Box<Node>, usize, usize),
    Backref(usize),
    NotBehind(Vec<Node>),
    NotAhead(Vec<Node>),
}

#[derive(Debug)]
pub struct Pattern {
    nodes: Vec<Node>,
    groups: usize,
}

/// One match: where it starts and the text of each capture group (1-based; `None` when the group took no part).
pub struct Match {
    pub start: usize,
    groups: Vec<Option<(usize, usize)>>,
    text: Vec<char>,
}

impl Match {
    pub fn group(&self, n: usize) -> Option<String> {
        self.groups
            .get(n)
            .copied()
            .flatten()
            .map(|(a, b)| self.text[a..b].iter().collect())
    }
}

struct Parser<'a> {
    chars: &'a [char],
    at: usize,
    groups: usize,
}

impl Parser<'_> {
    fn alternatives(&mut self) -> Vec<Vec<Node>> {
        let mut alts = vec![Vec::new()];
        while let Some(&c) = self.chars.get(self.at) {
            match c {
                ')' => break,
                '|' => {
                    self.at += 1;
                    alts.push(Vec::new());
                }
                _ => {
                    let atom = self.atom();
                    let atom = self.quantified(atom);
                    alts.last_mut().unwrap().push(atom);
                }
            }
        }
        alts
    }

    fn atom(&mut self) -> Node {
        let c = self.chars[self.at];
        self.at += 1;
        match c {
            '(' => {
                let rest: String = self.chars[self.at..].iter().take(3).collect();
                let kind = if rest.starts_with("?:") {
                    self.at += 2;
                    'n'
                } else if rest.starts_with("?<!") {
                    self.at += 3;
                    '<'
                } else if rest.starts_with("?!") {
                    self.at += 2;
                    '!'
                } else {
                    self.groups += 1;
                    'c'
                };
                let capture = (kind == 'c').then_some(self.groups);
                let mut alts = self.alternatives();
                self.at += 1; // the closing parenthesis
                match kind {
                    '<' => Node::NotBehind(alts.remove(0)),
                    '!' => Node::NotAhead(alts.remove(0)),
                    _ => Node::Group(capture, alts),
                }
            }
            '[' => {
                let mut ranges = Vec::new();
                while self.chars[self.at] != ']' {
                    let lo = self.chars[self.at];
                    if self.chars.get(self.at + 1) == Some(&'-') && self.chars[self.at + 2] != ']' {
                        ranges.push((lo, self.chars[self.at + 2]));
                        self.at += 3;
                    } else {
                        ranges.push((lo, lo));
                        self.at += 1;
                    }
                }
                self.at += 1;
                Node::Class(ranges)
            }
            '\\' => {
                let e = self.chars[self.at];
                self.at += 1;
                match e.to_digit(10) {
                    Some(n) => Node::Backref(n as usize),
                    None => Node::Char(e),
                }
            }
            other => Node::Char(other),
        }
    }

    fn quantified(&mut self, atom: Node) -> Node {
        let (min, max) = match self.chars.get(self.at) {
            Some('?') => {
                self.at += 1;
                (0, 1)
            }
            Some('{') => {
                let close = self.chars[self.at..]
                    .iter()
                    .position(|&c| c == '}')
                    .unwrap()
                    + self.at;
                let body: String = self.chars[self.at + 1..close].iter().collect();
                self.at = close + 1;
                match body.split_once(',') {
                    Some((a, b)) => (a.parse().unwrap(), b.parse().unwrap()),
                    None => (body.parse().unwrap(), body.parse().unwrap()),
                }
            }
            _ => return atom,
        };
        Node::Repeat(Box::new(atom), min, max)
    }
}

impl Pattern {
    /// Reads `source`; it is one of this crate's own patterns, so a mistake in it is a bug and panics.
    pub fn new(source: &str) -> Pattern {
        let chars: Vec<char> = source.chars().collect();
        let mut parser = Parser {
            chars: &chars,
            at: 0,
            groups: 0,
        };
        let mut alts = parser.alternatives();
        assert!(
            parser.at == chars.len() && alts.len() == 1,
            "bad pattern {source}"
        );
        Pattern {
            nodes: alts.remove(0),
            groups: parser.groups,
        }
    }

    /// Every match in `text`, each starting where the one before ended or later.
    pub fn matches(&self, text: &str) -> Vec<Match> {
        let text: Vec<char> = text.chars().collect();
        let mut found = Vec::new();
        let mut start = 0;
        while start <= text.len() {
            let run = Run {
                text: &text,
                caps: RefCell::new(vec![None; self.groups + 1]),
            };
            let end = std::cell::Cell::new(0);
            if run.seq(&self.nodes, start, &|p| {
                end.set(p);
                true
            }) {
                let end = end.get();
                found.push(Match {
                    start,
                    groups: run.caps.into_inner(),
                    text: text.clone(),
                });
                start = if end > start { end } else { start + 1 };
            } else {
                start += 1;
            }
        }
        found
    }
}

struct Run<'a> {
    text: &'a [char],
    caps: RefCell<Vec<Option<(usize, usize)>>>,
}

impl Run<'_> {
    fn seq(&self, nodes: &[Node], pos: usize, k: &dyn Fn(usize) -> bool) -> bool {
        match nodes.split_first() {
            None => k(pos),
            Some((first, rest)) => self.node(first, pos, &|p| self.seq(rest, p, k)),
        }
    }

    fn node(&self, node: &Node, pos: usize, k: &dyn Fn(usize) -> bool) -> bool {
        match node {
            Node::Char(c) => self.text.get(pos) == Some(c) && k(pos + 1),
            Node::Class(ranges) => {
                self.text
                    .get(pos)
                    .is_some_and(|c| ranges.iter().any(|&(lo, hi)| (lo..=hi).contains(c)))
                    && k(pos + 1)
            }
            Node::Group(index, alts) => alts.iter().any(|alt| {
                self.seq(alt, pos, &|p| {
                    let Some(i) = *index else { return k(p) };
                    let before = self.caps.borrow()[i];
                    self.caps.borrow_mut()[i] = Some((pos, p));
                    if k(p) {
                        return true;
                    }
                    self.caps.borrow_mut()[i] = before;
                    false
                })
            }),
            Node::Repeat(inner, min, max) => self.repeat(inner, *min, *max, 0, pos, k),
            Node::Backref(i) => {
                let Some((a, b)) = self.caps.borrow()[*i] else {
                    return false;
                };
                let len = b - a;
                pos + len <= self.text.len()
                    && self.text[a..b] == self.text[pos..pos + len]
                    && k(pos + len)
            }
            Node::NotBehind(nodes) => {
                let behind =
                    pos >= nodes.len() && self.seq(nodes, pos - nodes.len(), &|p| p == pos);
                !behind && k(pos)
            }
            Node::NotAhead(nodes) => !self.seq(nodes, pos, &|_| true) && k(pos),
        }
    }

    fn repeat(
        &self,
        inner: &Node,
        min: usize,
        max: usize,
        count: usize,
        pos: usize,
        k: &dyn Fn(usize) -> bool,
    ) -> bool {
        if count < max
            && self.node(inner, pos, &|p| {
                (p != pos || count < min) && self.repeat(inner, min, max, count + 1, p, k)
            })
        {
            return true;
        }
        count >= min && k(pos)
    }
}
