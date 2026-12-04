//! The lists of word/numbering.xml. Counters run in document order: a w:num that restarts a level counts for itself,
//! every other one counts with the nums of its w:abstractNum, as in Word.

use std::collections::HashMap;
use std::sync::Arc;

use super::{W, number, on};
use crate::xml::Element;

const LEVELS: usize = 9;
const MAX_DEFINITIONS: usize = 10_000;
const MAX_VALUE: i32 = 32767;
const MAX_LABEL: usize = 64;

/// What a list paragraph gets in front of its text, and the level's own paragraph and run formatting.
pub struct NumberLabel {
    pub text: String,
    pub suffix: String,
    pub p_pr: Option<Arc<Element>>,
    pub r_pr: Option<Arc<Element>>,
    pub symbol_font: Option<String>,
    pub tab_stop: Option<f64>,
}

#[derive(Clone)]
struct Level {
    format: String,
    text: String,
    start: i32,
    restart: Option<i32>,
    legal: bool,
    suffix: String,
    style: Option<String>,
    p_pr: Option<Arc<Element>>,
    r_pr: Option<Arc<Element>>,
}

struct Num {
    abstract_id: i32,
    replaced: [Option<Level>; LEVELS],
    starts: [Option<i32>; LEVELS],
    restarts: bool,
}

#[derive(Default)]
struct Counters {
    value: [i32; LEVELS],
    seen: [bool; LEVELS],
}

#[derive(Default)]
pub struct DocxNumbering {
    abstracts: HashMap<i32, Vec<Option<Level>>>,
    nums: HashMap<i32, Num>,
    counters: HashMap<(bool, i32), Counters>,
}

fn id(e: &Element, name: &str) -> Option<i32> {
    number(e.attr_ns(W, name)).map(|v| v.clamp(i32::MIN as f64, i32::MAX as f64) as i32)
}

fn clamp(v: f64) -> i32 {
    v.clamp(0.0, MAX_VALUE as f64) as i32
}

// A label never shows more than MAX_LABEL characters, so what a level's text or names add past a short bound is never
// read; keeping only that much stops a huge value from being copied for every list paragraph.
fn bounded(s: &str, chars: usize) -> String {
    s.chars().take(chars).collect()
}

fn val<'a>(l: &'a Element, name: &str) -> Option<&'a str> {
    l.child(W, name).and_then(|c| c.attr_ns(W, "val"))
}

fn read_level(l: &Element) -> Option<(usize, Level)> {
    let at = number(l.attr_ns(W, "ilvl"))?;
    if at < 0.0 || at >= LEVELS as f64 {
        return None;
    }
    let level = Level {
        format: bounded(val(l, "numFmt").unwrap_or("decimal"), 32),
        text: bounded(val(l, "lvlText").unwrap_or(""), 1024),
        start: number(val(l, "start")).map_or(1, clamp),
        restart: number(val(l, "lvlRestart")).map(clamp),
        legal: l.child(W, "isLgl").is_some_and(|e| on(e)),
        suffix: bounded(val(l, "suff").unwrap_or("tab"), 32),
        style: val(l, "pStyle").map(|s| bounded(s, 256)),
        p_pr: l.child(W, "pPr").cloned(),
        r_pr: l.child(W, "rPr").cloned(),
    };
    Some((at as usize, level))
}

impl DocxNumbering {
    pub fn read(root: Option<&Arc<Element>>) -> DocxNumbering {
        let mut numbering = DocxNumbering::default();
        let Some(root) = root else { return numbering };
        for a in root.named(W, "abstractNum") {
            if numbering.abstracts.len() >= MAX_DEFINITIONS {
                break;
            }
            let Some(abstract_id) = id(a, "abstractNumId") else {
                continue;
            };
            if numbering.abstracts.contains_key(&abstract_id) {
                continue;
            }
            let mut levels: Vec<Option<Level>> = vec![None; LEVELS];
            for l in a.named(W, "lvl") {
                if let Some((index, level)) = read_level(l) {
                    levels[index] = Some(level);
                }
            }
            numbering.abstracts.insert(abstract_id, levels);
        }
        for n in root.named(W, "num") {
            if numbering.nums.len() >= MAX_DEFINITIONS {
                break;
            }
            let Some(num_id) = id(n, "numId") else {
                continue;
            };
            if numbering.nums.contains_key(&num_id) {
                continue;
            }
            let holder = n.child(W, "abstractNumId").map_or(&**n, |c| &**c);
            let Some(target) = id(holder, "val") else {
                continue;
            };
            let mut num = Num {
                abstract_id: target,
                replaced: Default::default(),
                starts: Default::default(),
                restarts: false,
            };
            for o in n.named(W, "lvlOverride") {
                let Some(at) = number(o.attr_ns(W, "ilvl")) else {
                    continue;
                };
                if at < 0.0 || at >= LEVELS as f64 {
                    continue;
                }
                let index = at as usize;
                if let Some(start) = number(val(o, "startOverride")) {
                    num.starts[index] = Some(clamp(start));
                    num.restarts = true;
                }
                if let Some(replacement) = o.child(W, "lvl")
                    && let Some((_, level)) = read_level(replacement)
                {
                    num.replaced[index] = Some(level);
                }
            }
            numbering.nums.insert(num_id, num);
        }
        numbering
    }

    fn find<'a>(&'a self, num: &'a Num, index: usize) -> Option<&'a Level> {
        num.replaced[index].as_ref().or_else(|| {
            self.abstracts
                .get(&num.abstract_id)
                .and_then(|l| l[index].as_ref())
        })
    }

    /// The label of the next item of list `num_id`, or none when there is no such list or level, so the paragraph
    /// stays plain. Without `level` the level linked to the paragraph's style is used, else the first.
    pub fn next(
        &mut self,
        num_id: i32,
        level: Option<i32>,
        style_id: Option<&str>,
    ) -> Option<NumberLabel> {
        let num = self.nums.get(&num_id)?;
        if !self.abstracts.contains_key(&num.abstract_id) {
            return None;
        }
        let at = match level {
            Some(l) => l.clamp(0, LEVELS as i32 - 1) as usize,
            None => self.linked(num, style_id),
        };
        let current = self.find(num, at)?.clone();
        let key = (
            num.restarts,
            if num.restarts {
                num_id
            } else {
                num.abstract_id
            },
        );
        let mut resets = Vec::new();
        for k in at + 1..LEVELS {
            // A level starts over after a higher one, or after the level lvlRestart names (1 based); 0 means never.
            let after = self
                .find(num, k)
                .and_then(|l| l.restart)
                .unwrap_or(k as i32);
            if after > at as i32 {
                resets.push(k);
            }
        }
        let start_at = start_of(num, Some(&current), at);
        // Values the pattern refers to that have not been counted yet fall back to their start.
        let others: Vec<(i32, String)> = (0..LEVELS)
            .map(|k| {
                let other = self.find(num, k);
                (
                    start_of(num, other, k),
                    other.map_or("decimal".to_string(), |o| o.format.clone()),
                )
            })
            .collect();

        let counters = self.counters.entry(key).or_default();
        for k in resets {
            counters.seen[k] = false;
        }
        counters.value[at] = if counters.seen[at] {
            (counters.value[at] + 1).min(MAX_VALUE)
        } else {
            start_at
        };
        counters.seen[at] = true;

        let mut text = String::new();
        let mut count = 0usize;
        let pattern: Vec<char> = current.text.chars().collect();
        let mut i = 0;
        while i < pattern.len() && count < MAX_LABEL {
            if pattern[i] == '%' && i + 1 < pattern.len() && ('1'..='9').contains(&pattern[i + 1]) {
                i += 1;
                let referenced = pattern[i] as usize - '1' as usize;
                let value = if counters.seen[referenced] {
                    counters.value[referenced]
                } else {
                    others[referenced].0
                };
                let format = if current.legal && referenced != at {
                    "decimal"
                } else {
                    others[referenced].1.as_str()
                };
                let piece = format_number(value, format);
                count += piece.chars().count();
                text.push_str(&piece);
            } else {
                text.push(pattern[i]);
                count += 1;
            }
            i += 1;
        }
        let mut result: String = text.chars().take(MAX_LABEL).collect();
        let mut symbol = None;
        if current.format == "bullet" {
            symbol = symbol_font(current.r_pr.as_ref());
            result = if result.is_empty() {
                "\u{2022}".to_string()
            } else {
                bullet(&result, symbol.as_deref())
            };
        }
        let tab_stop = tab_stop(current.p_pr.as_ref());
        Some(NumberLabel {
            text: result,
            suffix: current.suffix,
            p_pr: current.p_pr,
            r_pr: current.r_pr,
            symbol_font: symbol,
            tab_stop,
        })
    }

    fn linked(&self, num: &Num, style_id: Option<&str>) -> usize {
        let Some(style) = style_id else { return 0 };
        (0..LEVELS)
            .find(|&k| self.find(num, k).and_then(|l| l.style.as_deref()) == Some(style))
            .unwrap_or(0)
    }
}

fn start_of(num: &Num, level: Option<&Level>, at: usize) -> i32 {
    num.starts[at].or(level.map(|l| l.start)).unwrap_or(1)
}

// The first explicit stop of the level, in points; "clear" stops do not count.
fn tab_stop(p_pr: Option<&Arc<Element>>) -> Option<f64> {
    for tab in p_pr?.child(W, "tabs")?.named(W, "tab") {
        if matches!(tab.attr_ns(W, "val"), Some("clear" | "bar" | "num")) {
            continue;
        }
        if let Some(pos) = number(tab.attr_ns(W, "pos")) {
            return Some((pos / 20.0).clamp(0.0, 1584.0));
        }
    }
    None
}

fn symbol_font(r_pr: Option<&Arc<Element>>) -> Option<String> {
    let name = r_pr?.child(W, "rFonts")?.attr_ns(W, "ascii")?;
    let lower = name.to_ascii_lowercase();
    matches!(lower.as_str(), "symbol" | "wingdings" | "webdings").then(|| name.to_string())
}

// Symbol fonts keep their bullets in the private use area, which no text font draws.
fn bullet(text: &str, symbol_font: Option<&str>) -> String {
    if symbol_font.is_none() {
        return text.to_string();
    }
    text.chars()
        .map(|c| {
            if (c as u32) & 0xFFFF_FF00 != 0xF000 {
                c
            } else {
                symbol_bullet(c as u32 & 0xFF)
            }
        })
        .collect()
}

/// The character a Wingdings or Symbol bullet at this code stands for; the ones Office uses, else a plain bullet.
pub fn symbol_bullet(code: u32) -> char {
    match code {
        0xA7 => '\u{25AA}',
        0xD8 => '\u{27A2}',
        0xFC => '\u{2713}',
        0x76 => '\u{2756}',
        _ => '\u{2022}',
    }
}

pub fn format_number(value: i32, format: &str) -> String {
    match format {
        "lowerLetter" => letters(value, false),
        "upperLetter" => letters(value, true),
        "lowerRoman" => roman(value, false),
        "upperRoman" => roman(value, true),
        "decimalZero" if (0..10).contains(&value) => format!("0{value}"),
        "none" => String::new(),
        _ => value.to_string(),
    }
}

// a to z, then aa, bb, cc: the letter repeats, as in Word.
fn letters(value: i32, upper: bool) -> String {
    if value < 1 {
        return value.to_string();
    }
    let letter = ((if upper { b'A' } else { b'a' }) + ((value - 1) % 26) as u8) as char;
    std::iter::repeat_n(letter, ((value - 1) / 26 + 1) as usize).collect()
}

fn roman(mut value: i32, upper: bool) -> String {
    if !(1..=3999).contains(&value) {
        return value.to_string();
    }
    const VALUES: [i32; 13] = [1000, 900, 500, 400, 100, 90, 50, 40, 10, 9, 5, 4, 1];
    const SYMBOLS: [&str; 13] = [
        "M", "CM", "D", "CD", "C", "XC", "L", "XL", "X", "IX", "V", "IV", "I",
    ];
    let mut out = String::new();
    for (v, s) in VALUES.iter().zip(SYMBOLS) {
        while value >= *v {
            out.push_str(s);
            value -= v;
        }
    }
    if upper { out } else { out.to_ascii_lowercase() }
}

#[cfg(test)]
mod tests {
    use super::format_number;

    #[test]
    fn number_formats() {
        for (value, format, expected) in [
            (1, "lowerLetter", "a"),
            (27, "lowerLetter", "aa"),
            (4, "upperRoman", "IV"),
            (1994, "lowerRoman", "mcmxciv"),
            (4000, "upperRoman", "4000"),
            (7, "decimalZero", "07"),
            (12, "decimalZero", "12"),
            (5, "unknownFormat", "5"),
        ] {
            assert_eq!(format_number(value, format), expected, "{value} {format}");
        }
    }
}
