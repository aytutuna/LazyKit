//! The custom date formats of {date:...} in the invariant culture: yyyy yy MMMM MMM MM M dddd ddd dd d HH H hh h mm m
//! ss s tt, the separators : and /, 'quoted text' and a backslash for one literal character. A format with any other
//! letter, or a single-letter standard format, is not one this reads (None), and the token stays as typed.

use lazy_pdf_annots::pdf_date::PdfDate;

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

// 0 is Sunday.
fn weekday(year: i32, month: u32, day: u32) -> usize {
    let t = [0i64, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let month = month.clamp(1, 12);
    let y = i64::from(year) - i64::from(month < 3);
    (y + y / 4 - y / 100 + y / 400 + t[month as usize - 1] + i64::from(day)).rem_euclid(7) as usize
}

pub fn format(date: &PdfDate, pattern: &str) -> Option<String> {
    let chars: Vec<char> = pattern.chars().collect();
    if chars.len() < 2 {
        return None;
    }
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let run = chars[i..].iter().take_while(|&&x| x == c).count();
        match c {
            'y' => {
                let year = date.year.rem_euclid(10_000) as u32;
                match run {
                    1 => out.push_str(&(year % 100).to_string()),
                    2 => out.push_str(&format!("{:02}", year % 100)),
                    3 => out.push_str(&format!("{year:03}")),
                    _ => out.push_str(&format!("{year:0width$}", width = run.min(5))),
                }
            }
            'M' => match run {
                1 => out.push_str(&date.month.to_string()),
                2 => out.push_str(&format!("{:02}", date.month)),
                3 => out.push_str(&MONTHS[(date.month as usize).clamp(1, 12) - 1][..3]),
                _ => out.push_str(MONTHS[(date.month as usize).clamp(1, 12) - 1]),
            },
            'd' => match run {
                1 => out.push_str(&date.day.to_string()),
                2 => out.push_str(&format!("{:02}", date.day)),
                3 => out.push_str(&DAYS[weekday(date.year, date.month, date.day)][..3]),
                _ => out.push_str(DAYS[weekday(date.year, date.month, date.day)]),
            },
            'H' | 'h' | 'm' | 's' if run <= 2 => {
                let value = match c {
                    'H' => date.hour,
                    'h' => match date.hour % 12 {
                        0 => 12,
                        h => h,
                    },
                    'm' => date.minute,
                    _ => date.second,
                };
                if run == 2 {
                    out.push_str(&format!("{value:02}"));
                } else {
                    out.push_str(&value.to_string());
                }
            }
            't' if run <= 2 => {
                let text = if date.hour < 12 { "AM" } else { "PM" };
                if run == 1 {
                    out.push_str(&text[..1]);
                } else {
                    out.push_str(text);
                }
            }
            ':' | '/' => out.extend(std::iter::repeat_n(c, run)),
            '\'' | '"' => {
                let start = i + 1;
                let end = chars[start..].iter().position(|&x| x == c)? + start;
                out.extend(&chars[start..end]);
                i = end + 1;
                continue;
            }
            '\\' => {
                out.push(*chars.get(i + 1)?);
                i += 2;
                continue;
            }
            c if c.is_ascii_alphabetic() || c == '%' => return None,
            _ => out.extend(std::iter::repeat_n(c, run)),
        }
        i += run;
    }
    Some(out)
}
