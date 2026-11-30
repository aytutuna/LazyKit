//! Times as seconds since 1970-01-01 UTC: the caller's clock is passed in, never read here.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// (year, month, day, hour, minute, second) of a time.
pub fn broken_down(t: i64) -> (i64, i64, i64, i64, i64, i64) {
    let days = t.div_euclid(86_400);
    let rem = t.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    (y, m, d, rem / 3600, rem % 3600 / 60, rem % 60)
}

pub fn from_parts(y: i64, m: i64, d: i64, hh: i64, mm: i64, ss: i64) -> Option<i64> {
    if !(1..=12).contains(&m)
        || !(1..=31).contains(&d)
        || !(0..24).contains(&hh)
        || !(0..60).contains(&mm)
        || !(0..61).contains(&ss)
    {
        return None;
    }
    if d > days_in_month(y, m) {
        return None;
    }
    Some(days_from_civil(y, m, d) * 86_400 + hh * 3600 + mm * 60 + ss)
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn digits(text: &[u8], at: usize, n: usize) -> Option<i64> {
    let part = text.get(at..at + n)?;
    if !part.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(part.iter().fold(0i64, |v, d| v * 10 + i64::from(d - b'0')))
}

/// UTCTime (YYMMDDHHMM[SS]Z) or GeneralizedTime (YYYYMMDDHHMMSS[.f]Z), in the form DER and BER allow.
pub fn parse_asn1(text: &[u8], generalized: bool) -> Option<i64> {
    let (year, mut at) = if generalized {
        (digits(text, 0, 4)?, 4)
    } else {
        let yy = digits(text, 0, 2)?;
        (if yy >= 50 { 1900 + yy } else { 2000 + yy }, 2)
    };
    let month = digits(text, at, 2)?;
    let day = digits(text, at + 2, 2)?;
    let hour = digits(text, at + 4, 2)?;
    let minute = digits(text, at + 6, 2)?;
    at += 8;
    let mut second = 0;
    if text.get(at).is_some_and(u8::is_ascii_digit) {
        second = digits(text, at, 2)?;
        at += 2;
    }
    if generalized && text.get(at) == Some(&b'.') {
        at += 1;
        while text.get(at).is_some_and(u8::is_ascii_digit) {
            at += 1;
        }
    }
    let mut offset = 0;
    match text.get(at)? {
        b'Z' => at += 1,
        sign @ (b'+' | b'-') => {
            let h = digits(text, at + 1, 2)?;
            let m = digits(text, at + 3, 2)?;
            offset = (h * 3600 + m * 60) * if *sign == b'+' { 1 } else { -1 };
            at += 5;
        }
        _ => return None,
    }
    if at != text.len() {
        return None;
    }
    Some(from_parts(year, month, day, hour, minute, second)? - offset)
}

/// A PDF date string ("D:YYYYMMDDHHmmSSOHH'mm'"), after the optional "D:". Missing parts take their defaults.
pub fn parse_pdf_date(text: &str) -> Option<i64> {
    let b = text.trim().as_bytes();
    let b = b.strip_prefix(b"D:").unwrap_or(b);
    let year = digits(b, 0, 4)?;
    let part = |at: usize, default: i64| digits(b, at, 2).unwrap_or(default);
    let month = part(4, 1);
    let day = part(6, 1);
    let (hour, minute, second) = (part(8, 0), part(10, 0), part(12, 0));
    let mut offset = 0;
    if let Some(&sign) = b.get(14).filter(|c| matches!(**c, b'+' | b'-')) {
        let h = digits(b, 15, 2).unwrap_or(0);
        let m = digits(b, 18, 2).unwrap_or(0);
        offset = (h * 3600 + m * 60) * if sign == b'+' { 1 } else { -1 };
    }
    Some(from_parts(year, month, day, hour, minute, second)? - offset)
}

/// "D:YYYYMMDDHHmmSS+HH'mm'" for a time in a zone `offset_minutes` east of UTC.
pub fn format_pdf_date(t: i64, offset_minutes: i32) -> String {
    let (y, mo, d, h, mi, s) = broken_down(t + i64::from(offset_minutes) * 60);
    let sign = if offset_minutes < 0 { '-' } else { '+' };
    let o = offset_minutes.abs();
    if offset_minutes == 0 {
        return format!("D:{y:04}{mo:02}{d:02}{h:02}{mi:02}{s:02}Z");
    }
    format!(
        "D:{y:04}{mo:02}{d:02}{h:02}{mi:02}{s:02}{sign}{:02}'{:02}'",
        o / 60,
        o % 60
    )
}

/// UTCTime up to 2049, GeneralizedTime after, as DER writes them.
pub fn asn1_time(t: i64) -> Vec<u8> {
    let (y, mo, d, h, mi, s) = broken_down(t);
    if (1950..2050).contains(&y) {
        crate::asn1::utc_time(&format!("{:02}{mo:02}{d:02}{h:02}{mi:02}{s:02}Z", y % 100))
    } else {
        crate::asn1::generalized_time(&format!("{y:04}{mo:02}{d:02}{h:02}{mi:02}{s:02}Z"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_round_trip() {
        for t in [0i64, 951_782_400, 1_772_323_200, -86_400, 4_102_444_800] {
            let (y, m, d, h, mi, s) = broken_down(t);
            assert_eq!(from_parts(y, m, d, h, mi, s), Some(t));
        }
    }

    #[test]
    fn asn1_and_pdf_dates() {
        assert_eq!(parse_asn1(b"260301000000Z", false), Some(1_772_323_200));
        assert_eq!(parse_asn1(b"20260301000000Z", true), Some(1_772_323_200));
        assert_eq!(
            parse_asn1(b"20260301020000+0200", true),
            Some(1_772_323_200)
        );
        assert_eq!(parse_asn1(b"2026030100", true), None);
        assert_eq!(
            parse_pdf_date("D:20260301020000+02'00'"),
            Some(1_772_323_200)
        );
        assert_eq!(parse_pdf_date("D:20260301"), Some(1_772_323_200));
        assert_eq!(format_pdf_date(1_772_323_200, 0), "D:20260301000000Z");
        assert_eq!(
            format_pdf_date(1_772_323_200, 90),
            "D:20260301013000+01'30'"
        );
    }
}
