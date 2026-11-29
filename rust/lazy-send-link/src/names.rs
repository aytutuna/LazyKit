//! File names that are safe on every platform, and the dates the link carries.
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};

pub const MAX_NAME_BYTES: usize = 240;

const RESERVED: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];

fn is_reserved(stem_and_extension: &str) -> bool {
    // Windows reads everything before the first dot as the device name, so NUL.tar.gz is as reserved as NUL.
    let first = stem_and_extension
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ');
    let upper = first.to_uppercase();
    if RESERVED.contains(&upper.as_str()) {
        return true;
    }
    let mut chars = upper.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    (prefix == "COM" || prefix == "LPT")
        && matches!(chars.next(), Some(d) if d.is_ascii_digit() || "\u{b9}\u{b2}\u{b3}".contains(d))
        && chars.next().is_none()
}

// A right-to-left override makes "invoice\u{202e}fdp.exe" read as "invoiceexe.pdf".
fn is_bidi_control(c: char) -> bool {
    matches!(c as u32, 0x061C | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069)
}

fn cut(stem: &str, budget: usize) -> String {
    let mut bytes = 0;
    let mut out = String::new();
    for c in stem.chars() {
        if bytes + c.len_utf8() > budget {
            break;
        }
        bytes += c.len_utf8();
        out.push(c);
    }
    out.trim_end_matches(['.', ' ']).to_string()
}

fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i + 1 < name.len() => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// A file name from a guest made safe for a receive folder on any platform: separators, characters
/// Windows refuses, control and bidi characters become `_`, trailing dots and spaces go, a device
/// name gets `_` in front and the name is cut to 240 UTF-8 bytes keeping the extension.
pub fn clean_file_name(name: &str, fallback: &str) -> String {
    let replaced: String = name
        .chars()
        .map(|c| {
            let v = c as u32;
            if v < 0x20
                || (0x7F..=0x9F).contains(&v)
                || is_bidi_control(c)
                || "<>:\"/\\|?*".contains(c)
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    let mut cleaned = replaced.trim().trim_end_matches(['.', ' ']).to_string();
    if cleaned.is_empty() {
        cleaned = fallback.to_string();
    }
    let (stem, extension) = split_extension(&cleaned);
    let (stem, extension) = if stem.is_empty() {
        (cleaned.as_str(), "")
    } else {
        (stem, extension)
    };
    let extension = if extension.len() > 32 { "" } else { extension };
    let budget = MAX_NAME_BYTES - extension.len();
    let mut stem = cut(stem, budget);
    if is_reserved(&format!("{stem}{extension}")) {
        stem = cut(&format!("_{stem}"), budget);
    }
    format!(
        "{}{extension}",
        if stem.is_empty() { fallback } else { &stem }
    )
}

/// Whether anything is at `path`, a dangling symbolic link included.
fn taken(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// How many numbered names are tried before a random one is used.
const MAX_NUMBERED: u32 = 10_000;

/// The first of `name`, `name (2)`, `name (3)` that does not exist in `directory`.
pub fn unique(directory: &Path, name: &str) -> String {
    let (stem, extension) = split_extension(name);
    let mut candidate = name.to_string();
    let mut n = 2;
    while taken(&directory.join(&candidate)) {
        if n > MAX_NUMBERED {
            return format!("{stem} ({}){extension}", &crate::proto::new_id()[..8]);
        }
        candidate = format!("{stem} ({n}){extension}");
        n += 1;
    }
    candidate
}

/// Moves `from` to `to` unless `to` exists; then it fails with `AlreadyExists` and leaves it alone.
/// A plain rename replaces the target on Windows and on Unix, and the name picked by `unique` can be
/// taken by another transfer before the move.
pub fn move_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    // A hard link fails when the target exists and is atomic where the file system has them.
    match std::fs::hard_link(from, to) {
        Ok(()) => match std::fs::remove_file(from) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            // The part is held open (a scanner, on Windows): taking the new name back leaves one
            // file, and the caller tries again, instead of two names for a file that a retry would empty.
            Err(e) => {
                return Err(match std::fs::remove_file(to) {
                    Ok(()) => e,
                    Err(undo) => std::io::Error::other(format!(
                        "{e}; and the new name could not be taken back: {undo}"
                    )),
                });
            }
        },
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::NotFound
            ) =>
        {
            return Err(e);
        }
        // FAT and exFAT have no hard links.
        Err(_) => {}
    }
    // The name is claimed first, atomically; the rename then only replaces our own empty placeholder.
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)?;
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) => Err(match std::fs::remove_file(to) {
            Ok(()) => e,
            // An empty file would be left at the name: say so.
            Err(undo) => std::io::Error::other(format!(
                "{e}; and the empty placeholder could not be removed: {undo}"
            )),
        }),
    }
}

/// Moves `from` into `directory` under `name`, or `name (2)` and so on when the name is taken, even
/// when it is taken while this runs. Returns where it went.
pub fn move_into(directory: &Path, name: &str, from: &Path) -> std::io::Result<PathBuf> {
    for _ in 0..100 {
        let path = directory.join(unique(directory, name));
        match move_no_replace(from, &path) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            done => return done.map(|()| path),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

/// `move_into` on a blocking thread, tried again up to 20 times 100 ms apart: a virus scanner may
/// hold the file for a moment.
pub async fn move_into_retrying(
    directory: &Path,
    name: &str,
    from: &Path,
) -> std::io::Result<PathBuf> {
    let mut attempt = 0;
    loop {
        let (dir, file, source) = (
            directory.to_path_buf(),
            name.to_string(),
            from.to_path_buf(),
        );
        let moved = tokio::task::spawn_blocking(move || move_into(&dir, &file, &source))
            .await
            .map_err(std::io::Error::other)?;
        match moved {
            Err(_) if attempt < 20 => {
                attempt += 1;
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            done => return done,
        }
    }
}

/// Tags a file that came from another device as coming from the internet zone, as a browser does,
/// so SmartScreen and Office checks apply to it (an `.exe`, `.lnk`, `.url`). Windows only.
pub fn mark_downloaded(path: &Path) {
    #[cfg(windows)]
    {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        // A file system without alternate streams just keeps the file as it is.
        let _ = std::fs::write(PathBuf::from(stream), "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    #[cfg(not(windows))]
    let _ = path;
}

/// Whether `directory` holds a file that is `name` (or one of its numbered copies) with this size
/// and, when given, this SHA-256.
pub fn has_copy(directory: &Path, name: &str, size: u64, sha256: Option<&str>) -> bool {
    let (stem, extension) = split_extension(name);
    let mut candidate = name.to_string();
    let mut n = 2;
    while taken(&directory.join(&candidate)) && n <= MAX_NUMBERED {
        let path = directory.join(&candidate);
        if std::fs::metadata(&path).is_ok_and(|m| m.len() == size) {
            match sha256 {
                None => return true,
                Some(want) => {
                    if hash_file(&path).is_some_and(|h| h == want) {
                        return true;
                    }
                }
            }
        }
        candidate = format!("{stem} ({n}){extension}");
        n += 1;
    }
    false
}

pub fn hash_file(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buffer).ok()?;
        if n == 0 {
            return Some(crate::proto::hex(&hash.finalize()));
        }
        hash.update(&buffer[..n]);
    }
}

// Dates. The link carries ISO 8601 text; the core keeps milliseconds since the epoch.

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `2026-03-15T10:20:30.123+01:00` or `...Z` (no offset counts as UTC) as milliseconds since the epoch.
pub fn parse_iso(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    let num = |from: usize, len: usize| -> Option<i64> {
        let part = b.get(from..from + len)?;
        part.iter()
            .all(u8::is_ascii_digit)
            .then(|| part.iter().fold(0i64, |n, d| n * 10 + i64::from(d - b'0')))
    };
    if b.len() < 19
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't' | b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let (y, mo, d, h, mi, s) = (
        num(0, 4)?,
        num(5, 2)?,
        num(8, 2)?,
        num(11, 2)?,
        num(14, 2)?,
        num(17, 2)?,
    );
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    let mut i = 19;
    let mut millis = 0;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            if i - start < 3 {
                millis = millis * 10 + i64::from(b[i] - b'0');
            }
            i += 1;
        }
        if i == start {
            return None;
        }
        for _ in (i - start)..3 {
            millis *= 10;
        }
    }
    let offset = match b.get(i) {
        None | Some(b'Z' | b'z') if i + 1 >= b.len() => 0,
        Some(sign @ (b'+' | b'-')) => {
            let (oh, om) = if b.len() == i + 6 && b[i + 3] == b':' {
                (num(i + 1, 2)?, num(i + 4, 2)?)
            } else if b.len() == i + 5 {
                (num(i + 1, 2)?, num(i + 3, 2)?)
            } else {
                return None;
            };
            let secs = oh * 3600 + om * 60;
            if *sign == b'-' { -secs } else { secs }
        }
        _ => return None,
    };
    let days = days_from_civil(y, mo, d);
    Some(((days * 86400 + h * 3600 + mi * 60 + s - offset) * 1000) + millis)
}

/// `2026-03-15T10:20:30.123Z`.
pub fn format_iso(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (y, m, d) = civil_from_days(secs.div_euclid(86400));
    let t = secs.rem_euclid(86400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        t / 3600,
        t % 3600 / 60,
        t % 60,
        ms.rem_euclid(1000)
    )
}

pub fn year_of(ms: i64) -> i64 {
    civil_from_days(ms.div_euclid(1000).div_euclid(86400)).0
}

/// `YYYY-MM` of a moment in the zone whose offset from UTC is `offset_secs`.
pub fn month_folder(ms: i64, offset_secs: i32) -> String {
    let (y, m, _) =
        civil_from_days((ms.div_euclid(1000) + i64::from(offset_secs)).div_euclid(86400));
    format!("{y:04}-{m:02}")
}

/// A file time the system can set and a guest may send: 1980 to 2100.
pub fn is_plausible_year(ms: i64) -> bool {
    (1980..=2100).contains(&year_of(ms))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_lose_what_a_platform_refuses() {
        assert_eq!(clean_file_name("a/b\\c:d.txt", "file"), "a_b_c_d.txt");
        assert_eq!(clean_file_name("nul.txt", "file"), "_nul.txt");
        assert_eq!(clean_file_name("COM1", "file"), "_COM1");
        assert_eq!(clean_file_name("COM10", "file"), "COM10");
        assert_eq!(clean_file_name("report. ", "file"), "report");
        assert_eq!(clean_file_name("", "file"), "file");
        assert_eq!(
            clean_file_name("invoice\u{202e}fdp.exe", "file"),
            "invoice_fdp.exe"
        );
        assert_eq!(clean_file_name(".gitignore", "file"), ".gitignore");
    }

    #[test]
    fn a_move_never_replaces_a_file_and_takes_the_next_free_name() {
        let dir = std::env::temp_dir().join(format!("lazy-names-{}", crate::proto::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"first").unwrap();
        std::fs::write(dir.join("part"), b"second").unwrap();
        let taken = move_no_replace(&dir.join("part"), &dir.join("a.txt")).unwrap_err();
        assert_eq!(taken.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"first");
        assert!(dir.join("part").exists());
        let moved = move_into(&dir, "a.txt", &dir.join("part")).unwrap();
        assert_eq!(moved, dir.join("a (2).txt"));
        assert_eq!(std::fs::read(&moved).unwrap(), b"second");
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"first");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A link that points nowhere is a name in use, and it never makes the search spin.
    #[cfg(unix)]
    #[test]
    fn a_dangling_link_counts_as_a_taken_name() {
        let dir = std::env::temp_dir().join(format!("lazy-names-{}", crate::proto::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink(dir.join("nowhere"), dir.join("a.txt")).unwrap();
        assert_eq!(unique(&dir, "a.txt"), "a (2).txt");
        std::fs::write(dir.join("part"), b"x").unwrap();
        let moved = move_into(&dir, "a.txt", &dir.join("part")).unwrap();
        assert_eq!(moved, dir.join("a (2).txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_retrying_move_gives_up_with_an_error_when_the_source_is_gone() {
        let dir = std::env::temp_dir().join(format!("lazy-names-{}", crate::proto::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        tokio::time::pause();
        let moved = move_into_retrying(&dir, "a.txt", &dir.join("missing")).await;
        assert!(moved.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A part that something holds open without FILE_SHARE_DELETE cannot be removed on Windows. The
    // move must then fail and leave one file, or a retry would open the part and empty the delivered one.
    #[cfg(windows)]
    #[test]
    fn a_part_that_is_held_open_is_not_left_behind_as_a_second_name() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("lazy-names-{}", crate::proto::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let part = dir.join("x.part");
        std::fs::write(&part, b"content").unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&part)
            .unwrap();
        assert!(move_no_replace(&part, &dir.join("x.bin")).is_err());
        assert!(!dir.join("x.bin").exists());
        assert_eq!(std::fs::read(&part).unwrap(), b"content");
        drop(held);
        move_no_replace(&part, &dir.join("x.bin")).unwrap();
        assert!(!part.exists());
        assert_eq!(std::fs::read(dir.join("x.bin")).unwrap(), b"content");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transfers_finishing_together_keep_every_file() {
        let dir = std::env::temp_dir().join(format!("lazy-names-{}", crate::proto::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    let part = dir.join(format!("{i}.part"));
                    std::fs::write(&part, [i as u8]).unwrap();
                    move_into(&dir, "same.bin", &part).unwrap();
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let mut contents: Vec<u8> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| std::fs::read(e.unwrap().path()).unwrap()[0])
            .collect();
        contents.sort_unstable();
        assert_eq!(contents, (0..8).collect::<Vec<u8>>());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_long_name_keeps_its_extension() {
        let name = format!("{}.pdf", "\u{e9}".repeat(300));
        let cleaned = clean_file_name(&name, "file");
        assert!(cleaned.len() <= MAX_NAME_BYTES);
        assert!(cleaned.ends_with(".pdf"));
    }

    #[test]
    fn dates_round_trip() {
        let ms = parse_iso("2026-03-15T10:20:30.123Z").unwrap();
        assert_eq!(format_iso(ms), "2026-03-15T10:20:30.123Z");
        assert_eq!(parse_iso("2026-03-15T11:20:30.123+01:00"), Some(ms));
        assert_eq!(parse_iso("2026-03-15T10:20:30Z"), Some(ms - 123));
        assert_eq!(parse_iso("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso("nonsense"), None);
        assert_eq!(parse_iso("2026-13-15T10:20:30Z"), None);
        assert_eq!(month_folder(ms, 0), "2026-03");
        assert_eq!(
            month_folder(parse_iso("2026-03-31T23:30:00Z").unwrap(), 3600),
            "2026-04"
        );
        assert!(is_plausible_year(ms));
        assert!(!is_plausible_year(
            parse_iso("1975-01-01T00:00:00Z").unwrap()
        ));
    }
}
