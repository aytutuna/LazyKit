//! The number formats of the reference engine's runtime that the annotation and form code leans on.

/// `Math.Round(value, digits, MidpointRounding.AwayFromZero)`: the value is scaled, the fraction looked at, and the
/// result scaled back, so 0.35 to one digit is 0.4 although the double is a little below it.
pub fn round_away(value: f64, digits: u32) -> f64 {
    if value.abs() >= 1e16 {
        return value;
    }
    let power = 10f64.powi(digits as i32);
    let scaled = value * power;
    let whole = scaled.trunc();
    let fraction = scaled - whole;
    let rounded = if fraction.abs() >= 0.5 {
        whole + fraction.signum()
    } else {
        whole
    };
    rounded / power
}

/// `Math.Round(value, digits)`: ties to even.
pub fn round_even(value: f64, digits: u32) -> f64 {
    if value.abs() >= 1e16 {
        return value;
    }
    let power = 10f64.powi(digits as i32);
    (value * power).round_ties_even() / power
}

/// `value.ToString("R")`: the shortest text that reads back, in scientific form from 1E+15 up and below 1E-04.
pub fn shortest(value: f64) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value < 0.0 { "-Infinity" } else { "Infinity" }.into();
    }
    if value == 0.0 {
        return if value.is_sign_negative() { "-0" } else { "0" }.into();
    }
    let sci = format!("{:e}", value.abs());
    let (mantissa, exponent) = sci.split_once('e').unwrap();
    let exponent: i32 = exponent.parse().unwrap();
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let sign = if value < 0.0 { "-" } else { "" };
    if !(-4..15).contains(&exponent) {
        let mut text = String::from(sign);
        text.push_str(&digits[..1]);
        if digits.len() > 1 {
            text.push('.');
            text.push_str(&digits[1..]);
        }
        text.push('E');
        text.push(if exponent < 0 { '-' } else { '+' });
        text.push_str(&format!("{:02}", exponent.abs()));
        return text;
    }
    let point = exponent + 1;
    let mut text = String::from(sign);
    if point <= 0 {
        text.push_str("0.");
        text.push_str(&"0".repeat((-point) as usize));
        text.push_str(&digits);
    } else if digits.len() as i32 <= point {
        text.push_str(&digits);
        text.push_str(&"0".repeat((point - digits.len() as i32) as usize));
    } else {
        text.push_str(&digits[..point as usize]);
        text.push('.');
        text.push_str(&digits[point as usize..]);
    }
    text
}

/// `value.ToString("0.##")` with `places` hash marks: 15 significant digits, then rounded half away from zero.
pub fn custom(value: f64, places: usize) -> String {
    if !value.is_finite() {
        return "0".into();
    }
    let sign_negative = value.is_sign_negative();
    let scientific = format!("{:.14e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap();
    let exponent: i32 = exponent.parse().unwrap();
    let mut digits: Vec<u8> = mantissa
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b - b'0')
        .collect();
    let mut point = exponent + 1;
    let keep = point + places as i32;
    let mut carry = false;
    if keep < 0 {
        digits.clear();
    } else if (keep as usize) < digits.len() {
        carry = digits[keep as usize] >= 5;
        digits.truncate(keep as usize);
    }
    if carry {
        let mut i = digits.len();
        loop {
            if i == 0 {
                digits.insert(0, 1);
                point += 1;
                break;
            }
            i -= 1;
            if digits[i] == 9 {
                digits[i] = 0;
            } else {
                digits[i] += 1;
                break;
            }
        }
    }
    let digit = |index: i32| {
        usize::try_from(index)
            .ok()
            .and_then(|i| digits.get(i).copied())
            .unwrap_or(0)
    };
    let mut integer: String = (0..point.max(0))
        .map(|i| (b'0' + digit(i)) as char)
        .collect();
    let fraction: String = (0..places as i32)
        .map(|k| (b'0' + digit(point + k)) as char)
        .collect();
    let fraction = fraction.trim_end_matches('0');
    if integer.is_empty() {
        integer.push('0');
    }
    let negative = sign_negative && (integer.bytes().any(|b| b != b'0') || !fraction.is_empty());
    let mut text = String::new();
    if negative {
        text.push('-');
    }
    text.push_str(&integer);
    if !fraction.is_empty() {
        text.push('.');
        text.push_str(fraction);
    }
    text
}

/// `double.TryParse(text, NumberStyles.Float, InvariantCulture)`.
pub fn parse_float(text: &str) -> Option<f64> {
    let t = text.trim_matches(|c: char| c.is_whitespace());
    if t.is_empty() {
        return None;
    }
    let body = t.strip_prefix(['+', '-']).unwrap_or(t);
    let mut chars = body.chars().peekable();
    let mut seen_digit = false;
    let mut seen_point = false;
    while let Some(&c) = chars.peek() {
        if c.is_ascii_digit() {
            seen_digit = true;
        } else if c == '.' && !seen_point {
            seen_point = true;
        } else {
            break;
        }
        chars.next();
    }
    if !seen_digit {
        return None;
    }
    if let Some(&c) = chars.peek() {
        if c != 'e' && c != 'E' {
            return None;
        }
        chars.next();
        if matches!(chars.peek(), Some('+' | '-')) {
            chars.next();
        }
        let mut exponent_digits = false;
        for c in chars.by_ref() {
            if !c.is_ascii_digit() {
                return None;
            }
            exponent_digits = true;
        }
        if !exponent_digits {
            return None;
        }
    }
    let value: f64 = t.parse().ok()?;
    value.is_finite().then_some(value)
}
