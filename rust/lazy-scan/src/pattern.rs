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
    groups: Vec<Option<String>>,
}

impl Match {
    pub fn group(&self, n: usize) -> Option<String> {
        self.groups.get(n).cloned().flatten()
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
            '.' | '*' | '+' | '^' | '$' | '?' | '{' | '}' | ']' => {
                panic!("unsupported {c:?} in a pattern")
            }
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
                assert!(
                    self.chars.get(self.at) == Some(&')'),
                    "a group is not closed"
                );
                self.at += 1;
                match kind {
                    '<' => {
                        let fixed = alts.len() == 1
                            && alts[0]
                                .iter()
                                .all(|n| matches!(n, Node::Char(_) | Node::Class(_)));
                        assert!(fixed, "a lookbehind must be one run of single characters");
                        Node::NotBehind(alts.remove(0))
                    }
                    '!' => Node::NotAhead(alts.remove(0)),
                    _ => Node::Group(capture, alts),
                }
            }
            '[' => {
                let mut ranges = Vec::new();
                assert!(
                    self.chars[self.at] != '^',
                    "a negated class is not supported"
                );
                while self.chars[self.at] != ']' {
                    let lo = self.chars[self.at];
                    assert!(lo != '\\', "a backslash inside a class is not supported");
                    if self.chars.get(self.at + 1) == Some(&'-') && self.chars[self.at + 2] != ']' {
                        ranges.push((lo, self.chars[self.at + 2]));
                        self.at += 3;
                    } else {
                        ranges.push((lo, lo));
                        self.at += 1;
                    }
                }
                assert!(!ranges.is_empty(), "an empty class");
                self.at += 1;
                Node::Class(ranges)
            }
            '\\' => {
                let e = self.chars[self.at];
                self.at += 1;
                match e.to_digit(10) {
                    Some(n) => {
                        assert!(
                            n >= 1 && n as usize <= self.groups,
                            "a backreference to no group"
                        );
                        Node::Backref(n as usize)
                    }
                    None => {
                        assert!(!e.is_alphanumeric(), "unsupported escape \\{e}");
                        Node::Char(e)
                    }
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
        let run = Run {
            text: &text,
            caps: RefCell::new(vec![None; self.groups + 1]),
        };
        while start <= text.len() {
            run.caps.borrow_mut().fill(None);
            let end = std::cell::Cell::new(0);
            if run.seq(&self.nodes, start, &|p| {
                end.set(p);
                true
            }) {
                let end = end.get();
                let groups = run
                    .caps
                    .borrow()
                    .iter()
                    .map(|g| g.map(|(a, b)| text[a..b].iter().collect()))
                    .collect();
                found.push(Match { start, groups });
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

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(source: &str) -> bool {
        std::panic::catch_unwind(|| Pattern::new(source)).is_err()
    }

    #[test]
    // wasm builds abort on a panic, so catch_unwind cannot see the refusal there.
    #[cfg_attr(target_family = "wasm", ignore)]
    fn what_the_matcher_does_not_know_is_refused_when_the_pattern_is_read() {
        for bad in [
            r"\d",
            r"\s+",
            r"\bword",
            r"[\d]",
            r"a.b",
            r"a*",
            r"a+",
            r"^a",
            r"a$",
            r"a??",
            r"(?<!a+)b",
            r"(?<!(a|b))c",
            r"(?<!a|b)c",
            r"\1",
            r"(a)\2",
            r"[^a]",
            r"[]",
            r"(a",
            r"a{2",
            r"(?=a)",
        ] {
            assert!(refused(bad), "{bad} was accepted");
        }
    }

    #[test]
    fn what_it_knows_is_matched_as_a_regex_would() {
        let p = Pattern::new(r"(?<![0-9])([0-9]{1,2})([-./]) ?([0-9]{1,2})\2 ?([0-9]{4})(?![0-9])");
        let m = p.matches("on 12/03/2026 and 5.6.2027, not 112/03/2026");
        assert_eq!(m.len(), 2);
        assert_eq!(
            (m[0].start, m[0].group(1).unwrap(), m[0].group(4).unwrap()),
            (3, "12".to_string(), "2026".to_string())
        );
        assert_eq!(m[1].group(2).as_deref(), Some("."));
        assert!(
            Pattern::new(r"(a|ab)(c|bcd)").matches("abcd")[0]
                .group(2)
                .as_deref()
                == Some("bcd")
        );
    }

    #[test]
    fn a_long_line_costs_the_line_and_a_little_more() {
        let line = "1/1/26 ".repeat(200_000);
        let p = Pattern::new(r"([0-9]{1,2})([-./])([0-9]{1,2})\2([0-9]{2})");
        let started = std::time::Instant::now();
        let found = p.matches(&line);
        assert_eq!(found.len(), 200_000);
        assert!(started.elapsed().as_secs() < 5);
    }
}
