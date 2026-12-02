// Swift turns a panic into an error only for a call that declares one, and aborts the app for any other, so every exported
// function returns Result. A constructor that only wraps a value in an Arc cannot panic and is let through.

use std::fs;

fn signature(lines: &[&str], from: usize) -> String {
    let mut text = String::new();
    for line in &lines[from..] {
        text.push_str(line.trim());
        text.push(' ');
        if line.contains('{') || line.trim_end().ends_with(';') {
            break;
        }
    }
    text
}

#[test]
fn every_export_returns_result() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
    let mut bad = Vec::new();
    let mut checked = 0;
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let mut exported = false;
        let mut constructor = false;
        let mut in_export = false;
        for (i, line) in lines.iter().enumerate() {
            let t = line.trim();
            if t.starts_with("#[cfg(test)]") {
                break;
            }
            if t.starts_with("#[uniffi::export") {
                exported = true;
                continue;
            }
            if t.starts_with("#[uniffi::constructor") {
                constructor = true;
                continue;
            }
            let item =
                t.starts_with("impl ") || t.starts_with("pub trait ") || t.starts_with("trait ");
            if exported && item {
                in_export = true;
                exported = false;
                continue;
            }
            let is_fn =
                t.starts_with("pub fn ") || t.starts_with("fn ") || t.starts_with("async fn ");
            if is_fn && (exported || in_export) {
                let sig = signature(&lines, i);
                checked += 1;
                let wraps_self = constructor && sig.contains("-> Arc<Self>");
                if !sig.contains("-> Result<") && !wraps_self {
                    bad.push(format!(
                        "{}: {}",
                        path.file_name().unwrap().to_string_lossy(),
                        sig.trim()
                    ));
                }
                exported = false;
                constructor = false;
                continue;
            }
            if !t.starts_with('#') && !t.starts_with("///") && !t.is_empty() && !is_fn && !item {
                exported = false;
            }
            if line.starts_with('}') {
                in_export = false;
            }
        }
    }
    assert!(checked > 10, "found only {checked} exported functions");
    assert!(
        bad.is_empty(),
        "exports that do not return Result:\n{}",
        bad.join("\n")
    );
}
