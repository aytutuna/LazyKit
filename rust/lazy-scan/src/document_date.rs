use std::fmt;

/// A calendar day with no time and no time zone: the date printed on a document (Lazy Scan's DocumentDate).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DocumentDate {
    pub year: i32,
    pub month: i32,
    pub day: i32,
}

impl DocumentDate {
    pub fn new(year: i32, month: i32, day: i32) -> Self {
        DocumentDate { year, month, day }
    }

    /// The day when it exists in the Gregorian calendar (years 1 to 9999).
    pub fn try_create(year: i32, month: i32, day: i32) -> Option<Self> {
        Self::is_valid(year, month, day).then(|| Self::new(year, month, day))
    }

    /// Whether the day exists: a month of 1 to 12 and a day up to its last, leap years included.
    pub fn is_valid(year: i32, month: i32, day: i32) -> bool {
        (1..=9999).contains(&year)
            && (1..=12).contains(&month)
            && day >= 1
            && day <= Self::days_in_month(year, month)
    }

    pub fn days_in_month(year: i32, month: i32) -> i32 {
        match month {
            2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        }
    }

    /// Days since 1970-01-01 (negative before it), for counting days between dates.
    pub fn day_number(&self) -> i32 {
        let y = if self.month <= 2 {
            self.year - 1
        } else {
            self.year
        };
        let era = (if y >= 0 { y } else { y - 399 }) / 400;
        let yoe = y - era * 400;
        let mp = (self.month + 9) % 12;
        let doy = (153 * mp + 2) / 5 + self.day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146097 + doe - 719468
    }

    /// The same day `years` years later (earlier when negative); 29 February becomes the 28th in a common year.
    pub fn adding_years(&self, years: i32) -> Self {
        let year = self.year + years;
        Self::new(
            year,
            self.month,
            self.day.min(Self::days_in_month(year, self.month)),
        )
    }
}

/// "2026-03-12": the form file names use.
impl fmt::Display for DocumentDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

/// A date typed as year-month-day ("2026-03-12"); `None` when it is empty or not a real day.
pub fn parse_date(text: &str) -> Option<DocumentDate> {
    let parts: Vec<&str> = text.trim_matches([' ', '\t']).split('-').collect();
    if parts.len() != 3
        || parts[0].len() != 4
        || parts[1].len() != 2
        || parts[2].len() != 2
        || !parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    DocumentDate::try_create(
        parts[0].parse().ok()?,
        parts[1].parse().ok()?,
        parts[2].parse().ok()?,
    )
}

/// The date one PDF of several receipts is named by: the earliest found; `None` when none was.
pub fn combined_date(dates: &[Option<DocumentDate>]) -> Option<DocumentDate> {
    dates.iter().flatten().min().copied()
}
