use crate::document_date::DocumentDate;
use crate::pattern::Pattern;
use std::collections::HashMap;
use std::sync::LazyLock;

// The date a receipt was issued, read from its text (the OCR lines in reading order): Lazy Scan's ReceiptDateExtractor. Numeric
// dates (ISO 2026-03-12, 12/03/2026, 03/12/2026, 12.03.2026, 12-03-26), dates with month names in English, Turkish, German,
// French, Spanish, Italian, Portuguese and Dutch (12 Mar 2026, Mar 12, 2026, 12-MAR-26, 12 Mart 2026, 12 de marzo de 2026), and
// Chinese, Japanese and Korean dates. A date must exist and lie between ten years before today and tomorrow, which rules out
// times, phone numbers, amounts and card expiry dates. The first date on a line that says "date" (Date, Datum, Tarih, Fecha...)
// wins; else the first date in reading order, leaving out lines about validity (Exp, Valid until, Son kullanma...).

/// A date at most this many years before today counts.
pub const MAX_AGE_YEARS: i32 = 10;
/// A line longer than this many characters is not a line of a receipt, and is left unread...
pub const MAX_LINE_CHARS: usize = 1024;
/// ...and the lines after this many are left unread: OCR of a real receipt gives a few dozen.
pub const MAX_LINES: usize = 1000;

/// Words of a line that gives the receipt's date (folded).
pub const DATE_WORDS: [&str; 8] = [
    "date", "datum", "tarih", "tarihi", "fecha", "data", "dated", "issued",
];

/// Words of a line about something else's date: expiry, validity, returns (folded).
pub const OTHER_DATE_WORDS: [&str; 15] = [
    "exp",
    "expiry",
    "expires",
    "expiration",
    "valid",
    "until",
    "gultig",
    "gecerli",
    "gecerlilik",
    "son kullanma",
    "skt",
    "best before",
    "use by",
    "return by",
    "retour",
];

const MONTHS: [&[&str]; 12] = [
    &[
        "jan", "january", "januar", "janvier", "janv", "enero", "ene", "gennaio", "gen", "janeiro",
        "januari", "ocak", "oca",
    ],
    &[
        "feb",
        "february",
        "februar",
        "fevrier",
        "fev",
        "fevr",
        "febrero",
        "febbraio",
        "fevereiro",
        "februari",
        "subat",
        "sub",
    ],
    &[
        "mar", "march", "marz", "maerz", "mars", "marzo", "marco", "maart", "mrt", "mart",
    ],
    &[
        "apr", "april", "avril", "avr", "abril", "abr", "aprile", "nisan", "nis",
    ],
    &[
        "may", "mai", "mayo", "maggio", "mag", "maio", "mei", "mayis",
    ],
    &[
        "jun", "june", "juni", "juin", "junio", "giugno", "giu", "junho", "haziran", "haz",
    ],
    &[
        "jul", "july", "juli", "juillet", "juil", "julio", "luglio", "lug", "julho", "temmuz",
        "tem",
    ],
    &[
        "aug", "august", "aout", "agosto", "ago", "augustus", "agustos", "agu",
    ],
    &[
        "sep",
        "sept",
        "september",
        "septembre",
        "septiembre",
        "settembre",
        "set",
        "setembro",
        "eylul",
        "eyl",
    ],
    &[
        "oct", "october", "oktober", "okt", "octobre", "octubre", "ottobre", "ott", "outubro",
        "out", "ekim", "eki",
    ],
    &[
        "nov",
        "november",
        "novembre",
        "noviembre",
        "novembro",
        "kasim",
        "kas",
    ],
    &[
        "dec",
        "december",
        "dezember",
        "dez",
        "decembre",
        "diciembre",
        "dicembre",
        "dezembro",
        "aralik",
        "ara",
    ],
];

/// Month names and their usual abbreviations, folded (lower case, no accents), with their month.
pub fn month_names() -> &'static HashMap<&'static str, i32> {
    static NAMES: LazyLock<HashMap<&'static str, i32>> = LazyLock::new(|| {
        let mut names = HashMap::new();
        for (m, list) in MONTHS.iter().enumerate() {
            for name in *list {
                names.insert(*name, m as i32 + 1);
            }
        }
        names
    });
    &NAMES
}

/// The month names as a pattern's alternatives, longest first: the patterns that read a month name take only these, so a word that
/// is not a month ("4 sat 18 apr 2026") never makes a match that hides the date after it.
pub fn month_alternation() -> &'static str {
    static ALTERNATION: LazyLock<String> = LazyLock::new(|| {
        let mut names: Vec<&str> = month_names().keys().copied().collect();
        names.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
        names.join("|")
    });
    &ALTERNATION
}

struct Patterns {
    iso: Pattern,
    numeric: Pattern,
    day_name: Pattern,
    name_day: Pattern,
    cjk: Pattern,
    era: Pattern,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: LazyLock<Patterns> = LazyLock::new(|| {
        let months = month_alternation();
        Patterns {
            // ISO: 2026-03-12, 2026/3/5, 2026.03.12 (the same separator twice).
            iso: Pattern::new(
                r"(?<![0-9])((?:19|20|25)[0-9]{2})([-./]) ?([0-9]{1,2})\2 ?([0-9]{1,2})(?![0-9])(?![.,][0-9])",
            ),
            // Day and month as numbers: 12/03/2026, 12.03.26, 1-5-2026, 12/03/2569 (Buddhist year).
            numeric: Pattern::new(
                r"(?<![0-9])(?<![0-9][-./])([0-9]{1,2})([-./]) ?([0-9]{1,2})\2 ?([0-9]{4}|[0-9]{2})(?![0-9])(?![.,][0-9])",
            ),
            // Day, month name, year: 12 Mar 2026, 12-MAR-26, 12. marz 2026, 1st january 2026, 12 de marzo de 2026.
            day_name: Pattern::new(&format!(
                r"(?<![0-9])([0-9]{{1,2}})(?:st|nd|rd|th)?\.?[-./ ]{{0,2}}(?:de )?({months})\.?,?[-./ ]{{0,2}}(?:de )?((?:19|20)?[0-9]{{2}})(?![0-9])(?![.,][0-9])"
            )),
            // Month name, day, year: Mar 12, 2026, march 12th 2026, dec. 3 2025 (four-digit year only).
            name_day: Pattern::new(&format!(
                r"(?<![a-z])({months})\.? ?([0-9]{{1,2}})(?:st|nd|rd|th)?,? ?((?:19|20)[0-9]{{2}})(?![0-9])(?![.,][0-9])"
            )),
            // Chinese, Japanese, Korean: 2026年3月12日, 2026년 3월 12일.
            cjk: Pattern::new(
                r"((?:19|20)[0-9]{2}) ?[年년] ?([0-9]{1,2}) ?[月월] ?([0-9]{1,2})(?![0-9])",
            ),
            // Japanese era years: 令和8年3月12日, 平成30年1月5日, 令和元年5月1日.
            era: Pattern::new(
                r"(令和|平成) ?(元|[0-9]{1,2}) ?年 ?([0-9]{1,2}) ?月 ?([0-9]{1,2})(?![0-9])",
            ),
        }
    });
    &PATTERNS
}

/// The receipt's date in `lines` (its text in reading order); `None` when none is found. `today` bounds the dates that count;
/// `prefer_day_first` reads 03/04/2026 as 3 April (else as 4 March) when nothing else tells: a part above 12 is the day, and dots
/// (03.04.2026) always put the day first. `year_first` reads a date with three short parts (26/03/20) as year, month, day when that
/// is a date in range nearer today than the day-and-month reading; the C# code takes it from the user's region when it is not given,
/// which here is the caller's to say.
pub fn find_date(
    lines: &[String],
    today: DocumentDate,
    prefer_day_first: bool,
    year_first: bool,
) -> Option<DocumentDate> {
    let earliest = today.adding_years(-MAX_AGE_YEARS);
    let latest = today.day_number() + 1;
    let mut first = None;
    for line in lines.iter().take(MAX_LINES) {
        if line.chars().nth(MAX_LINE_CHARS).is_some() {
            continue;
        }
        let folded = fold(line);
        let other = OTHER_DATE_WORDS.iter().any(|w| contains_word(&folded, w));
        let found = dates_in(
            &folded,
            prefer_day_first,
            year_first,
            earliest.day_number(),
            latest,
        )
        .into_iter()
        .find(|d| !(*d < earliest || d.day_number() > latest));
        let Some(candidate) = found else { continue };
        if DATE_WORDS.iter().any(|w| contains_word(&folded, w)) && !other {
            return Some(candidate);
        }
        if !other && first.is_none() {
            first = Some(candidate);
        }
    }
    first
}

/// The dates written on one folded line (`fold`), in the order they appear; the calendar check is done, the range check is not.
pub fn dates_in(
    folded: &str,
    prefer_day_first: bool,
    year_first: bool,
    earliest_day: i32,
    latest_day: i32,
) -> Vec<DocumentDate> {
    let mut found: Vec<(usize, DocumentDate)> = Vec::new();
    let p = patterns();
    for m in p.iso.matches(folded) {
        add(
            &mut found,
            m.start,
            year(&g(&m, 1)),
            number(&g(&m, 3)),
            number(&g(&m, 4)),
        );
    }
    for m in p.cjk.matches(folded) {
        add(
            &mut found,
            m.start,
            number(&g(&m, 1)),
            number(&g(&m, 2)),
            number(&g(&m, 3)),
        );
    }
    for m in p.era.matches(folded) {
        let first = if g(&m, 1) == "令和" { 2018 } else { 1988 };
        let n = if g(&m, 2) == "元" {
            1
        } else {
            number(&g(&m, 2))
        };
        add(
            &mut found,
            m.start,
            first + n,
            number(&g(&m, 3)),
            number(&g(&m, 4)),
        );
    }
    for m in p.numeric.matches(folded) {
        let (a, b) = (number(&g(&m, 1)), number(&g(&m, 3)));
        let last = g(&m, 4);
        let y = year(&last);
        let day_first = if a > 12 {
            true
        } else if b > 12 {
            false
        } else {
            g(&m, 2) == "." || prefer_day_first
        };
        let ordered = if year_first && last.len() == 2 {
            DocumentDate::try_create(2000 + a, b, number(&last))
                .filter(|o| o.day_number() >= earliest_day && o.day_number() <= latest_day)
        } else {
            None
        };
        if let Some(ordered) = ordered {
            let usual = DocumentDate::try_create(
                y,
                if day_first { b } else { a },
                if day_first { a } else { b },
            );
            let takes_ordered = usual.is_none_or(|u| {
                u.day_number() < earliest_day
                    || u.day_number() > latest_day
                    || u.day_number() < ordered.day_number()
            });
            if takes_ordered {
                found.push((m.start, ordered));
                continue;
            }
        }
        add(
            &mut found,
            m.start,
            y,
            if day_first { b } else { a },
            if day_first { a } else { b },
        );
    }
    for m in p.day_name.matches(folded) {
        if let Some(&month) = month_names().get(g(&m, 2).as_str()) {
            add(
                &mut found,
                m.start,
                year(&g(&m, 3)),
                month,
                number(&g(&m, 1)),
            );
        }
    }
    for m in p.name_day.matches(folded) {
        if let Some(&month) = month_names().get(g(&m, 1).as_str()) {
            add(
                &mut found,
                m.start,
                number(&g(&m, 3)),
                month,
                number(&g(&m, 2)),
            );
        }
    }
    // In the order they appear; at one place, the patterns' order.
    let mut ordered: Vec<(usize, usize, DocumentDate)> = found
        .into_iter()
        .enumerate()
        .map(|(order, (index, date))| (index, order, date))
        .collect();
    ordered.sort_by_key(|&(index, order, _)| (index, order));
    ordered.into_iter().map(|(_, _, date)| date).collect()
}

fn add(found: &mut Vec<(usize, DocumentDate)>, index: usize, year: i32, month: i32, day: i32) {
    if let Some(date) = DocumentDate::try_create(year, month, day) {
        found.push((index, date));
    }
}

fn g(m: &crate::pattern::Match, n: usize) -> String {
    m.group(n).unwrap_or_default()
}

fn number(digits: &str) -> i32 {
    digits.parse().unwrap_or(0)
}

/// A four-digit year as written, a Buddhist-era one (2569) as Gregorian; a two-digit one in this century.
fn year(digits: &str) -> i32 {
    let n = number(digits);
    if digits.len() == 2 {
        return 2000 + n;
    }
    if n >= 2400 { n - 543 } else { n }
}

/// Whether `word` stands in `folded` with no letter right before or after it.
fn contains_word(folded: &str, word: &str) -> bool {
    let chars: Vec<char> = folded.chars().collect();
    let target: Vec<char> = word.chars().collect();
    if target.len() > chars.len() {
        return false;
    }
    (0..=chars.len() - target.len()).any(|at| {
        let end = at + target.len();
        chars[at..end] == target[..]
            && (at == 0 || !chars[at - 1].is_ascii_lowercase())
            && (end == chars.len() || !chars[end].is_ascii_lowercase())
    })
}

/// The line as the patterns read it: A-Z in lower case, the letters with accents and the Turkish letters without them, combining
/// accents dropped, every kind of space a plain space, full-width and Arabic-Indic digits as 0-9, full-width / . - as plain ones;
/// everything else as it is.
pub fn fold(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for c in line.chars() {
        match c {
            'A'..='Z' => out.push(c.to_ascii_lowercase()),
            '\u{300}'..='\u{36f}' => {}
            '\t' | ' ' | '\u{a0}' | '\u{2007}' | '\u{202f}' | '\u{3000}' => out.push(' '),
            _ => out.push_str(&folded_char(c)),
        }
    }
    out
}

fn folded_char(c: char) -> String {
    let ascii_digit = |base: u32| char::from_digit(c as u32 - base, 10).unwrap().to_string();
    match c {
        '\u{ff10}'..='\u{ff19}' => ascii_digit(0xff10),
        '\u{660}'..='\u{669}' => ascii_digit(0x660),
        '\u{6f0}'..='\u{6f9}' => ascii_digit(0x6f0),
        '\u{ff0f}' => "/".into(),
        '\u{ff0e}' => ".".into(),
        '\u{ff0d}' => "-".into(),
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'Á' | 'À' | 'Â' | 'Ä' | 'Ã' | 'Å' => {
            "a".into()
        }
        'ç' | 'Ç' => "c".into(),
        'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => "e".into(),
        'ğ' | 'Ğ' => "g".into(),
        'í' | 'ì' | 'î' | 'ï' | 'ı' | 'Í' | 'Ì' | 'Î' | 'Ï' | 'İ' => "i".into(),
        'ñ' | 'Ñ' => "n".into(),
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'Ó' | 'Ò' | 'Ô' | 'Ö' | 'Õ' => "o".into(),
        'ş' | 'Ş' => "s".into(),
        'ú' | 'ù' | 'û' | 'ü' | 'Ú' | 'Ù' | 'Û' | 'Ü' => "u".into(),
        _ => c.to_string(),
    }
}

/// Whether a short date pattern (.NET's ShortDatePattern, or the pattern the Mac's formatter gives for day, month and year) puts
/// the day before the month: "dd.MM.yyyy" and "d/M/yyyy" do, "M/d/yyyy" and "yyyy-MM-dd" do not.
pub fn prefers_day_first(short_date_pattern: &str) -> bool {
    let day = short_date_pattern.find('d');
    let month = short_date_pattern.find('M');
    day.is_some_and(|d| month.is_none_or(|m| d < m))
}

/// Whether a short date pattern puts the year first: "yy/MM/dd", "yyyy-MM-dd".
pub fn prefers_year_first(short_date_pattern: &str) -> bool {
    let year = short_date_pattern.find('y');
    let day = short_date_pattern.find('d');
    matches!(year, Some(y) if day.is_none_or(|d| y < d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shipped_pattern_is_read() {
        let p = patterns();
        assert_eq!(p.iso.matches("2026-03-12").len(), 1);
        assert_eq!(p.numeric.matches("12/03/2026").len(), 1);
        assert_eq!(p.day_name.matches("12 mar 2026").len(), 1);
        assert_eq!(p.name_day.matches("mar 12, 2026").len(), 1);
        assert_eq!(p.cjk.matches("2026年3月12日").len(), 1);
        assert_eq!(p.era.matches("令和8年3月12日").len(), 1);
    }

    #[test]
    fn hostile_text_is_skipped_and_cheap() {
        let today = DocumentDate::new(2026, 10, 19);
        let huge = vec!["1/1/26 ".repeat(200_000)];
        let started = std::time::Instant::now();
        assert_eq!(find_date(&huge, today, false, false), None);
        // many lines just under the limit, then a real date past the line limit
        let many: Vec<String> = (0..5000).map(|_| "1/1/26 ".repeat(140)).collect();
        let found = find_date(&many, today, false, false);
        assert_eq!(found, Some(DocumentDate::new(2026, 1, 1)));
        let mut late = vec!["no date".to_string(); MAX_LINES];
        late.push("12/03/2026".to_string());
        assert_eq!(find_date(&late, today, true, false), None);
        // about 8 s unoptimized on a fast PC and over 11 s on CI runners, under 2 s in release
        let limit = if cfg!(debug_assertions) { 60 } else { 10 };
        assert!(
            started.elapsed().as_secs() < limit,
            "{:?}",
            started.elapsed()
        );
    }
}
