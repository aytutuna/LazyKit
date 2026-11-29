//! Comma-separated values as RFC 4180 describes them, read with the delimiter a spreadsheet chose (comma, semicolon
//! or tab).

const MAX_ROWS: usize = 100_000;
const MAX_COLUMNS: usize = 10_000;

pub fn read(text: &str) -> Vec<Vec<String>> {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let chars: Vec<char> = text.chars().collect();
    let delimiter = delimiter(&chars);
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut was_quoted = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if quoted {
            if c != '"' {
                cell.push(c);
            } else if chars.get(i + 1) == Some(&'"') {
                cell.push('"');
                i += 1;
            } else {
                quoted = false;
            }
        } else if c == '"' && cell.is_empty() {
            quoted = true;
            was_quoted = true;
        } else if c == delimiter {
            end_cell(&mut row, &mut cell);
            was_quoted = false;
        } else if c == '\r' || c == '\n' {
            if c == '\r' && chars.get(i + 1) == Some(&'\n') {
                i += 1;
            }
            end_cell(&mut row, &mut cell);
            if row.len() > 1 || !row[0].is_empty() || was_quoted {
                rows.push(std::mem::take(&mut row));
            } else {
                row.clear();
            }
            was_quoted = false;
            if rows.len() >= MAX_ROWS {
                return rows;
            }
        } else {
            cell.push(c);
        }
        i += 1;
    }
    if !cell.is_empty() || !row.is_empty() || was_quoted {
        end_cell(&mut row, &mut cell);
        rows.push(row);
    }
    rows
}

pub fn write<R: AsRef<[String]>>(rows: &[R]) -> String {
    let mut out = String::new();
    for row in rows {
        let cells: Vec<String> = row.as_ref().iter().map(|c| quote(c)).collect();
        out.push_str(&cells.join(","));
        out.push_str("\r\n");
    }
    out
}

fn end_cell(row: &mut Vec<String>, cell: &mut String) {
    if row.len() < MAX_COLUMNS {
        row.push(cell.clone());
    }
    cell.clear();
}

fn quote(value: &str) -> String {
    if value.contains([',', '"', '\r', '\n']) || value.starts_with(' ') || value.ends_with(' ') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

// The first line decides: whichever of the three it has most of outside quotes.
fn delimiter(text: &[char]) -> char {
    let (mut comma, mut semicolon, mut tab) = (0, 0, 0);
    let mut quoted = false;
    for &c in text {
        if c == '"' {
            quoted = !quoted;
        } else if !quoted && (c == '\r' || c == '\n') {
            break;
        } else if !quoted {
            match c {
                ',' => comma += 1,
                ';' => semicolon += 1,
                '\t' => tab += 1,
                _ => {}
            }
        }
    }
    if semicolon > comma && semicolon >= tab {
        ';'
    } else if tab > comma {
        '\t'
    } else {
        ','
    }
}
