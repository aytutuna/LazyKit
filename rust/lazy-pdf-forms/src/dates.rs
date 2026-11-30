//! The dates of the AF date and time functions: reading them the way .NET's exact and loose parsers do for the
//! patterns the forms use, and printing them with the letters of Acrobat's util.printd.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Date {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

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

const LOOSE: [&str; 21] = [
    "M/d/yyyy",
    "M/d/yy",
    "M/d",
    "d-MMM-yy",
    "d-MMM-yyyy",
    "yyyy-MM-dd",
    "yy-MM-dd",
    "MMM-yy",
    "MMMM-yy",
    "MMM d, yyyy",
    "MMMM d, yyyy",
    "M/d/yy h:mm tt",
    "M/d/yy H:mm",
    "M/d/yyyy h:mm tt",
    "M/d/yyyy H:mm",
    "H:mm",
    "h:mm tt",
    "H:mm:ss",
    "h:mm:ss tt",
    "d.M.yyyy",
    "dd.MM.yyyy",
];

// What the general parser accepts besides the patterns above.
const GENERAL: [&str; 14] = [
    "yyyy-M-d",
    "yyyy/M/d",
    "yyyy-MM-ddTHH:mm:ss",
    "yyyy-MM-dd HH:mm:ss",
    "yyyy-MM-dd H:mm",
    "M/d/yyyy H:mm:ss",
    "M/d/yyyy h:mm:ss tt",
    "d MMMM yyyy",
    "d MMM yyyy",
    "MMMM d yyyy",
    "MMM d yyyy",
    "dddd, MMMM d, yyyy",
    "dddd, MMMM dd, yyyy",
    "ddd, MMM d, yyyy",
];

fn leap(year: i32) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in(year: i32, month: u32) -> u32 {
    match month {
        2 => {
            if leap(year) {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

// Days since 0001-01-01, which was a Monday.
fn day_of_week(date: &Date) -> usize {
    let y = date.year - 1;
    let mut days = y * 365 + y / 4 - y / 100 + y / 400;
    for m in 1..date.month {
        days += days_in(date.year, m) as i32;
    }
    days += date.day as i32 - 1;
    (days + 1).rem_euclid(7) as usize
}

/// A date or time as the person wrote it, read by the field's own format first.
pub fn parse_with(text: &str, format: &str) -> Option<Date> {
    parse_exact(text.trim(), &net_pattern(format)).or_else(|| parse(text))
}

pub fn parse(text: &str) -> Option<Date> {
    let text = text.trim();
    LOOSE
        .iter()
        .chain(GENERAL.iter())
        .find_map(|p| parse_exact(text, p))
}

// Acrobat's letters as .NET writes them: m is the month and M the minute in Acrobat, the other way round in .NET.
fn net_pattern(format: &str) -> String {
    let chars: Vec<char> = format.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let mut run = 1;
        while i + run < chars.len() && chars[i + run] == c {
            run += 1;
        }
        let same = |c: char| c.to_string().repeat(run);
        match c {
            'd' | 'H' | 'h' | 's' => out.push_str(&same(c)),
            'm' => out.push_str(&"M".repeat(run)),
            'M' => out.push_str(&"m".repeat(run)),
            'y' => out.push_str(if run >= 4 { "yyyy" } else { "yy" }),
            't' => out.push_str("tt"),
            '/' | ':' | '-' | ' ' | ',' | '.' => out.push_str(&same(c)),
            _ => {
                out.push('\'');
                out.push_str(&same(c));
                out.push('\'');
            }
        }
        i += run;
    }
    out
}

struct Reader<'a> {
    text: &'a [char],
    at: usize,
}

impl Reader<'_> {
    fn digits(&mut self, min: usize, max: usize) -> Option<u32> {
        let mut n = 0u32;
        let mut count = 0;
        while count < max && self.at < self.text.len() && self.text[self.at].is_ascii_digit() {
            n = n * 10 + self.text[self.at].to_digit(10)?;
            self.at += 1;
            count += 1;
        }
        (count >= min).then_some(n)
    }

    // The longest month or day name, full or short, that the text starts with.
    fn word(&mut self, names: &[&str]) -> Option<usize> {
        let rest: String = self.text[self.at..]
            .iter()
            .collect::<String>()
            .to_lowercase();
        let mut best: Option<(usize, usize)> = None;
        for (i, name) in names.iter().enumerate() {
            for candidate in [&name[..], &name[..3]] {
                if rest.starts_with(&candidate.to_lowercase())
                    && best.is_none_or(|(_, l)| candidate.len() > l)
                {
                    best = Some((i, candidate.len()));
                }
            }
        }
        let (i, len) = best?;
        self.at += len;
        Some(i)
    }
}

fn parse_exact(text: &str, pattern: &str) -> Option<Date> {
    let input: Vec<char> = text.chars().collect();
    let p: Vec<char> = pattern.chars().collect();
    let mut reader = Reader {
        text: &input,
        at: 0,
    };
    let mut year: Option<i32> = None;
    let mut month: Option<u32> = None;
    let mut day: Option<u32> = None;
    let mut hour: Option<u32> = None;
    let mut minute = 0;
    let mut second = 0;
    let mut twelve = false;
    let mut pm: Option<bool> = None;
    let mut i = 0;
    while i < p.len() {
        let c = p[i];
        if c == '\'' {
            let end = p[i + 1..]
                .iter()
                .position(|&q| q == '\'')
                .map_or(p.len(), |e| i + 1 + e);
            for &literal in &p[i + 1..end] {
                if reader.text.get(reader.at) != Some(&literal) {
                    return None;
                }
                reader.at += 1;
            }
            i = end + 1;
            continue;
        }
        let mut run = 1;
        while i + run < p.len() && p[i + run] == c {
            run += 1;
        }
        i += run;
        // White space in the text is allowed wherever the pattern has some, and around the tokens.
        match c {
            ' ' => {
                let before = reader.at;
                while reader.at < input.len() && input[reader.at].is_whitespace() {
                    reader.at += 1;
                }
                if reader.at == before {
                    return None;
                }
            }
            'd' => {
                if run >= 3 {
                    reader.word(&DAYS)?;
                } else {
                    day = Some(reader.digits(run, 2)?);
                }
            }
            'M' => {
                if run >= 3 {
                    month = Some(reader.word(&MONTHS)? as u32 + 1);
                } else {
                    month = Some(reader.digits(run, 2)?);
                }
            }
            'y' => {
                if run <= 2 {
                    let two = reader.digits(run, 2)? as i32;
                    year = Some(if two <= 29 { 2000 + two } else { 1900 + two });
                } else {
                    year = Some(reader.digits(4, 4)? as i32);
                }
            }
            'H' => hour = Some(reader.digits(run, 2)?),
            'h' => {
                hour = Some(reader.digits(run, 2)?);
                twelve = true;
            }
            'm' => minute = reader.digits(run, 2)?,
            's' => second = reader.digits(run, 2)?,
            't' => {
                let rest: String = input[reader.at..]
                    .iter()
                    .take(2)
                    .collect::<String>()
                    .to_lowercase();
                pm = Some(match rest.as_str() {
                    "am" => false,
                    "pm" => true,
                    _ => return None,
                });
                reader.at += 2;
            }
            c => {
                for _ in 0..run {
                    if reader.text.get(reader.at) == Some(&c) {
                        reader.at += 1;
                    } else {
                        return None;
                    }
                }
            }
        }
    }
    while reader.at < input.len() && input[reader.at].is_whitespace() {
        reader.at += 1;
    }
    if reader.at != input.len() {
        return None;
    }
    let year_value = year.unwrap_or(2000);
    // .NET dates start in year 1.
    if year_value < 1 {
        return None;
    }
    let month_value = month.unwrap_or(1);
    if !(1..=12).contains(&month_value) {
        return None;
    }
    let day_value = day.unwrap_or(1);
    if day_value < 1 || day_value > days_in(year_value, month_value) {
        return None;
    }
    let mut hour_value = hour.unwrap_or(0);
    if twelve {
        if let Some(pm) = pm {
            if !(1..=12).contains(&hour_value) {
                return None;
            }
            hour_value %= 12;
            if pm {
                hour_value += 12;
            }
        } else if hour_value > 12 {
            return None;
        }
    } else if let Some(pm) = pm {
        // A designator with a 24-hour clock must agree with it.
        if (hour_value >= 12) != pm {
            return None;
        }
    }
    if hour_value > 23 || minute > 59 || second > 59 {
        return None;
    }
    Some(Date {
        year: year_value,
        month: month_value,
        day: day_value,
        hour: hour_value,
        minute,
        second,
    })
}

/// The letters of util.printd: d day, m month, y year, H 24-hour, h 12-hour, M minute, s second, t am/pm.
pub fn print(date: &Date, format: &str) -> String {
    let chars: Vec<char> = format.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let two = |v: u32| format!("{v:02}");
    while i < chars.len() {
        let c = chars[i];
        let mut run = 1;
        while i + run < chars.len() && chars[i + run] == c {
            run += 1;
        }
        let day_name = DAYS[day_of_week(date)];
        let month_name = MONTHS[date.month as usize - 1];
        let twelve = if date.hour.is_multiple_of(12) {
            12
        } else {
            date.hour % 12
        };
        let part = match c {
            'd' => {
                if run >= 4 {
                    day_name.to_string()
                } else if run == 3 {
                    day_name[..3].to_string()
                } else if run == 2 {
                    two(date.day)
                } else {
                    date.day.to_string()
                }
            }
            'm' => {
                if run >= 4 {
                    month_name.to_string()
                } else if run == 3 {
                    month_name[..3].to_string()
                } else if run == 2 {
                    two(date.month)
                } else {
                    date.month.to_string()
                }
            }
            'y' => {
                if run >= 4 {
                    format!("{:04}", date.year)
                } else {
                    two(date.year.rem_euclid(100) as u32)
                }
            }
            'H' => {
                if run >= 2 {
                    two(date.hour)
                } else {
                    date.hour.to_string()
                }
            }
            'h' => {
                if run >= 2 {
                    two(twelve)
                } else {
                    twelve.to_string()
                }
            }
            'M' => {
                if run >= 2 {
                    two(date.minute)
                } else {
                    date.minute.to_string()
                }
            }
            's' => {
                if run >= 2 {
                    two(date.second)
                } else {
                    date.second.to_string()
                }
            }
            't' => (if date.hour < 12 { "am" } else { "pm" }).to_string(),
            c => c.to_string().repeat(run),
        };
        out.push_str(&part);
        i += run;
    }
    out
}
