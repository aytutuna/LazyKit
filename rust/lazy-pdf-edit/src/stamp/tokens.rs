use super::{HeaderFooterSpec, date};

pub struct Values<'a> {
    pub page: i64,
    pub pages: i64,
    pub bates: String,
    pub spec: &'a HeaderFooterSpec,
}

/// Replaces the known {tokens} of a slot's text; an unknown one is left as typed.
pub fn expand(template: &str, values: &Values) -> String {
    if !template.contains('{') {
        return template.to_string();
    }
    let chars: Vec<char> = template.chars().collect();
    let mut result = String::new();
    let mut i = 0;
    while i < chars.len() {
        let end = if chars[i] == '{' {
            chars[i..].iter().position(|&c| c == '}').map(|p| p + i)
        } else {
            None
        };
        if let Some(end) = end
            && let Some(text) = value(&chars[i + 1..end].iter().collect::<String>(), values)
        {
            result.push_str(&text);
            i = end + 1;
        } else {
            result.push(chars[i]);
            i += 1;
        }
    }
    result
}

fn value(token: &str, v: &Values) -> Option<String> {
    let (name, argument) = match token.split_once(':') {
        Some((n, a)) => (n, Some(a)),
        None => (token, None),
    };
    match name {
        "page" => Some(v.page.to_string()),
        "pages" => Some(v.pages.to_string()),
        "file" => Some(v.spec.file_name.clone()),
        "bates" => v.spec.bates.as_ref().map(|_| v.bates.clone()),
        "date" => {
            let format = argument
                .filter(|a| !a.is_empty())
                .unwrap_or(&v.spec.date_format);
            date::format(v.spec.date.as_ref()?, format)
        }
        _ => None,
    }
}
