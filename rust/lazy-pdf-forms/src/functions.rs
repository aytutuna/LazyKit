//! The AF functions Acrobat writes into form actions (the AForm.js of its JavaScript library): number, percent, date,
//! time and special formats, the matching keystroke checks, ranges and the simple calculations. Month and day names
//! are English.

use lazy_pdf_annots::numfmt::{parse_float, round_away, round_even, shortest};

use crate::dates;
use crate::script::{Arg, FormCall};
use crate::text;

#[derive(Debug, Clone, PartialEq)]
pub struct Formatted {
    pub text: String,
    pub color: Option<Vec<f64>>,
}

const DATE_FORMATS: [&str; 14] = [
    "m/d",
    "m/d/yy",
    "mm/dd/yy",
    "mm/yy",
    "d-mmm",
    "d-mmm-yy",
    "dd-mmm-yy",
    "yy-mm-dd",
    "mmm-yy",
    "mmmm-yy",
    "mmm d, yyyy",
    "mmmm d, yyyy",
    "m/d/yy h:MM tt",
    "m/d/yy HH:MM",
];

const TIME_FORMATS: [&str; 4] = ["HH:MM", "h:MM tt", "HH:MM:ss", "h:MM:ss tt"];

pub fn is_format(call: &FormCall) -> bool {
    call.name.ends_with("_Format") || call.name.ends_with("_FormatEx")
}

fn int(value: f64) -> i32 {
    value as i32
}

/// The value as the format function shows it; none when the call is not a format or the value does not fit it (the
/// raw value is shown then).
pub fn format(call: &FormCall, value: &str) -> Option<Formatted> {
    if value.is_empty() {
        return None;
    }
    match call.name.as_str() {
        "AFNumber_Format" => {
            let n = parse_number_with(value, int(call.number(1, 0.0)))?;
            Some(number(
                n,
                int(call.number(0, 0.0)),
                int(call.number(1, 0.0)),
                int(call.number(2, 0.0)),
                call.text(4),
                call.flag(5, true),
                false,
            ))
        }
        "AFPercent_Format" => {
            let p = parse_number(value)?;
            if !(p * 100.0).is_finite() {
                return None;
            }
            Some(number(
                p * 100.0,
                int(call.number(0, 0.0)),
                int(call.number(1, 0.0)),
                0,
                "",
                true,
                true,
            ))
        }
        "AFDate_Format" | "AFDate_FormatEx" | "AFTime_Format" | "AFTime_FormatEx" => {
            let pattern = date_format(call);
            let date = dates::parse_with(value, &pattern)?;
            Some(Formatted {
                text: dates::print(&date, &pattern),
                color: None,
            })
        }
        "AFSpecial_Format" => {
            special(int(call.number(0, 0.0)), value).map(|text| Formatted { text, color: None })
        }
        _ => None,
    }
}

/// The keystroke or range check of a call: none when the value passes, else what to tell the user.
pub fn check(call: &FormCall, value: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    match call.name.as_str() {
        "AFNumber_Keystroke" | "AFPercent_Keystroke" => parse_number(value)
            .is_none()
            .then(|| text::BAD_NUMBER.into()),
        "AFDate_Keystroke" | "AFDate_KeystrokeEx" | "AFTime_Keystroke" | "AFTime_KeystrokeEx" => {
            dates::parse(value).is_none().then(|| text::BAD_DATE.into())
        }
        "AFSpecial_Keystroke" => special(int(call.number(0, 0.0)), value)
            .is_none()
            .then(|| text::BAD_FORMAT.into()),
        "AFSpecial_KeystrokeEx" => {
            (!matches_mask(call.text(0), value)).then(|| text::BAD_FORMAT.into())
        }
        "AFRange_Validate" => range(call, value),
        _ => None,
    }
}

/// AFSimple_Calculate over the values of the fields; text that is not a number is skipped.
pub fn calculate(
    call: &FormCall,
    values_of: impl Fn(&str) -> Vec<Option<String>>,
) -> Option<String> {
    if call.name != "AFSimple_Calculate" {
        return None;
    }
    let function = call.text(0);
    let names: Vec<String> = match call.args.get(1) {
        None => Vec::new(),
        Some(Arg::List(list)) => list
            .iter()
            .filter_map(|a| match a {
                Arg::Text(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        Some(Arg::Text(one)) => one.split(',').map(|s| s.trim().to_string()).collect(),
        Some(_) => Vec::new(),
    };
    let numbers: Vec<f64> = names
        .iter()
        .flat_map(|n| values_of(n))
        .filter_map(|v| v.and_then(|v| parse_number(&v)))
        .collect();
    let result = match function {
        "SUM" => numbers.iter().fold(0.0, |a, b| a + b),
        "AVG" => {
            if numbers.is_empty() {
                0.0
            } else {
                numbers.iter().sum::<f64>() / numbers.len() as f64
            }
        }
        "PRD" => {
            if numbers.is_empty() {
                0.0
            } else {
                numbers.iter().fold(1.0, |a, b| a * b)
            }
        }
        "MIN" => numbers.iter().copied().reduce(f64::min).unwrap_or(0.0),
        "MAX" => numbers.iter().copied().reduce(f64::max).unwrap_or(0.0),
        _ => f64::NAN,
    };
    result.is_finite().then(|| number_text(result))
}

/// The round trip text of a number, the value first taken to ten decimals (a large whole number is left as it is,
/// since scaling it would move it).
pub fn number_text(value: f64) -> String {
    shortest(if value.abs() < 1e13 {
        round_even(value, 10)
    } else {
        value
    })
}

// Under a style with a comma as the decimal mark a lone dot followed by three digits is a group mark.
fn parse_number_with(text: &str, separator_style: i32) -> Option<f64> {
    let mut t = text.trim().to_string();
    if separator_style == 2 && !t.contains(',') && t.contains('.') {
        let all_groups = t
            .split('.')
            .skip(1)
            .all(|x| x.chars().count() == 3 && x.chars().all(|c| c.is_ascii_digit()));
        if all_groups {
            t = t.replace('.', "");
        }
    }
    parse_number(&t)
}

/// A number from the text a person or an export wrote: either decimal mark, any grouping, a currency sign, a minus
/// or parentheses.
pub fn parse_number(text: &str) -> Option<f64> {
    let text = text.trim();
    let chars: Vec<char> = text.chars().collect();
    let is_num = |c: char| c.is_ascii_digit() || c == '.' || c == ',';
    let first = chars.iter().position(|&c| is_num(c))?;
    let last = chars.iter().rposition(|&c| is_num(c))?;
    if first > 0 && chars[first - 1].is_alphabetic()
        || last + 1 < chars.len() && chars[last + 1].is_alphabetic()
    {
        return None;
    }
    let inner: String = chars[first..=last].iter().collect();
    if inner
        .chars()
        .any(|c| !(c.is_ascii_digit() || matches!(c, '.' | ',' | '\'' | ' ')))
    {
        return None;
    }
    let negative = text.contains('-') || (text.starts_with('(') && text.ends_with(')'));
    let mut s = inner.replace(['\'', ' '], "");
    let dot = s.rfind('.');
    let comma = s.rfind(',');
    match (dot, comma) {
        (Some(d), Some(c)) => {
            s = if d > c {
                s.replace(',', "")
            } else {
                s.replace('.', "").replace(',', ".")
            }
        }
        (None, Some(c)) => {
            let commas = s.matches(',').count();
            s = if commas == 1 && s.len() - c - 1 != 3 {
                s.replace(',', ".")
            } else {
                s.replace(',', "")
            };
        }
        (Some(_), None) => {
            if s.matches('.').count() > 1 {
                s = s.replace('.', "");
            }
        }
        (None, None) => {}
    }
    let value = parse_float(&s)?;
    Some(if negative { -value.abs() } else { value })
}

fn number(
    value: f64,
    decimals: i32,
    separators: i32,
    negative: i32,
    currency: &str,
    prepend: bool,
    percent: bool,
) -> Formatted {
    let decimals = decimals.clamp(0, 15) as u32;
    let rounded = round_away(value.abs(), decimals);
    let is_negative = value < 0.0 && rounded != 0.0;
    let text = format!("{:.*}", decimals as usize, rounded);
    let (mut whole, fraction) = match text.split_once('.') {
        Some((w, f)) => (w.to_string(), f.to_string()),
        None => (text.clone(), String::new()),
    };
    let (group, mark) = match separators {
        0 => (",", "."),
        1 => ("", "."),
        2 => (".", ","),
        3 => ("", ","),
        _ => ("'", "."),
    };
    if !group.is_empty() {
        let digits: Vec<char> = whole.chars().collect();
        let mut grouped = String::new();
        for (i, c) in digits.iter().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                grouped.push_str(group);
            }
            grouped.push(*c);
        }
        whole = grouped;
    }
    let mut body = if decimals > 0 {
        format!("{whole}{mark}{fraction}")
    } else {
        whole
    };
    if percent {
        body.push('%');
    } else if !currency.is_empty() {
        body = if prepend {
            format!("{currency}{body}")
        } else {
            format!("{body}{currency}")
        };
    }
    if is_negative {
        body = if negative >= 2 {
            format!("({body})")
        } else {
            format!("-{body}")
        };
    }
    Formatted {
        text: body,
        color: (is_negative && (negative == 1 || negative == 3)).then(|| vec![1.0, 0.0, 0.0]),
    }
}

fn range(call: &FormCall, value: &str) -> Option<String> {
    let Some(n) = parse_number(value) else {
        return Some(text::BAD_NUMBER.into());
    };
    let has_min = call.flag(0, false);
    let has_max = call.flag(2, false);
    let min = call.number(1, 0.0);
    let max = call.number(3, 0.0);
    if has_min && n < min || has_max && n > max {
        let low = number_text(min);
        let high = number_text(max);
        return Some(if has_min && has_max {
            text::out_of_range(&low, &high)
        } else if has_min {
            text::at_least(&low)
        } else {
            text::at_most(&high)
        });
    }
    None
}

fn date_format(call: &FormCall) -> String {
    match call.name.as_str() {
        "AFDate_Format" => DATE_FORMATS
            [(int(call.number(0, 0.0)).clamp(0, DATE_FORMATS.len() as i32 - 1)) as usize]
            .to_string(),
        "AFTime_Format" => TIME_FORMATS
            [(int(call.number(0, 0.0)).clamp(0, TIME_FORMATS.len() as i32 - 1)) as usize]
            .to_string(),
        _ => call.text(0).to_string(),
    }
}

fn special(kind: i32, value: &str) -> Option<String> {
    let digits: String = value.chars().filter(char::is_ascii_digit).collect();
    let n = digits.len();
    match kind {
        0 if n == 5 => Some(digits),
        1 if n == 9 => Some(format!("{}-{}", &digits[..5], &digits[5..])),
        2 if n == 10 => Some(format!(
            "({}) {}-{}",
            &digits[..3],
            &digits[3..6],
            &digits[6..10]
        )),
        2 if n == 7 => Some(format!("{}-{}", &digits[..3], &digits[3..])),
        3 if n == 9 => Some(format!(
            "{}-{}-{}",
            &digits[..3],
            &digits[3..5],
            &digits[5..]
        )),
        _ => None,
    }
}

fn matches_mask(mask: &str, value: &str) -> bool {
    let mask: Vec<char> = mask.chars().collect();
    let value: Vec<char> = value.chars().collect();
    if mask.len() != value.len() {
        return false;
    }
    mask.iter().zip(&value).all(|(m, v)| match m {
        '9' => v.is_ascii_digit(),
        'A' => v.is_alphabetic(),
        'O' => v.is_alphanumeric(),
        'X' => true,
        m => v == m,
    })
}
