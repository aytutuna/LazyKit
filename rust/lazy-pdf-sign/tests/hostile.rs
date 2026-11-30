//! Files and structures that lie: byte ranges that overlap, leave gaps or point outside the file, signatures that are not
//! what they say, and bytes changed at random. Nothing here may panic, and nothing may come out valid that is not.

mod common;

use common::{DAY, SIGNING, form, pki, plain, sign};
use lazy_pdf_sign::cert::Certificate;
use lazy_pdf_sign::cms::CmsSignature;
use lazy_pdf_sign::keys::Identity;
use lazy_pdf_sign::revocation::{Crl, OcspResponse};
use lazy_pdf_sign::sign::SignRequest;
use lazy_pdf_sign::types::{Problem, SignatureReport, Verdict, VerifyOptions};
use lazy_pdf_sign::verify::verify;

fn check(file: &[u8]) -> Result<Vec<SignatureReport>, lazy_pdf_syntax::ReadError> {
    verify(file, &VerifyOptions::new(SIGNING + DAY))
}

fn signed() -> Vec<u8> {
    let id = pki::self_signed("Ada Lovelace", pki::rsa_key(3));
    sign(
        plain(),
        &SignRequest::new(&id.certificate, &id.key, SIGNING),
    )
}

/// The four numbers of the first /ByteRange and where they are written.
fn byte_range(file: &[u8]) -> (usize, [usize; 4]) {
    let at = file.windows(11).position(|w| w == b"/ByteRange ").unwrap() + 11;
    let end = at + file[at..].iter().position(|b| *b == b']').unwrap();
    let text = std::str::from_utf8(&file[at + 1..end]).unwrap();
    let numbers: Vec<usize> = text
        .split_whitespace()
        .map(|n| n.parse().unwrap())
        .collect();
    (at, [numbers[0], numbers[1], numbers[2], numbers[3]])
}

fn with_range(file: &[u8], numbers: [usize; 4]) -> Vec<u8> {
    let (at, _) = byte_range(file);
    let mut out = file.to_vec();
    let text = format!(
        "[{} {:010} {:010} {:010}]",
        numbers[0], numbers[1], numbers[2], numbers[3]
    );
    out[at..at + text.len()].copy_from_slice(text.as_bytes());
    out
}

fn only_broken_by_range(file: &[u8]) {
    let reports = check(file).unwrap();
    // A number too wide for its place breaks the dictionary, and then there is no signature to find.
    let (at, _) = byte_range(file);
    let intact = file[at..at + 40].contains(&b']');
    assert_eq!(
        reports.len(),
        usize::from(intact),
        "{}",
        String::from_utf8_lossy(&file[at..at + 40])
    );
    if reports.is_empty() {
        return;
    }
    assert_eq!(reports[0].verdict, Verdict::Broken);
    assert_eq!(reports[0].problems, vec![Problem::BadByteRange]);
}

#[test]
fn byte_ranges_that_overlap_leave_gaps_or_leave_the_file_are_refused() {
    let file = signed();
    let (_, [zero, a, b, c]) = byte_range(&file);
    assert_eq!(zero, 0);
    assert_eq!(b + c, file.len(), "the ranges cover the file");
    // The first range starts after the beginning.
    only_broken_by_range(&with_range(&file, [1, a, b, c]));
    // The gap starts earlier or later than the hex string of /Contents.
    only_broken_by_range(&with_range(&file, [0, a - 1, b, c]));
    only_broken_by_range(&with_range(&file, [0, a + 1, b, c]));
    only_broken_by_range(&with_range(&file, [0, a, b - 1, c]));
    only_broken_by_range(&with_range(&file, [0, a, b + 1, c]));
    // The second range overlaps the gap, stops short of the revision's end or runs past the file.
    only_broken_by_range(&with_range(&file, [0, a, a + 4, c]));
    only_broken_by_range(&with_range(&file, [0, a, b, c / 2]));
    only_broken_by_range(&with_range(&file, [0, a, b, c + 1]));
    only_broken_by_range(&with_range(&file, [0, a, b, c + 100_000]));
    only_broken_by_range(&with_range(&file, [0, a, b, usize::MAX / 4]));
    // The gap lies outside the file or starts before the signature object.
    only_broken_by_range(&with_range(&file, [0, 5, b, c]));
    only_broken_by_range(&with_range(&file, [0, file.len() + 1, file.len() + 3, 0]));
    only_broken_by_range(&with_range(&file, [0, 0, 0, 0]));
    // Two ranges swapped.
    only_broken_by_range(&with_range(&file, [0, b, a, c]));
}

#[test]
fn a_byte_range_with_other_than_four_numbers_is_refused() {
    let file = signed();
    let (at, [_, a, b, c]) = byte_range(&file);
    let mut five = file.clone();
    let text = format!("[0 {a:010} {b:010} {c:010} 0]");
    // One more number does not fit in place: make the entry longer and let the file shift, so the range is wrong anyway.
    five.splice(at..at + text.len() - 2, text.bytes());
    let reports = check(&five).unwrap_or_default();
    assert!(
        reports
            .iter()
            .all(|r| r.verdict != Verdict::Valid && r.verdict != Verdict::ValidButUntrusted)
    );
}

#[test]
fn a_signature_value_that_is_cut_damaged_or_followed_by_data_does_not_check() {
    let file = signed();
    let (_, [_, a, _, _]) = byte_range(&file);
    let hex_at = a + 1;
    let mutate = |change: &dyn Fn(&mut Vec<u8>)| {
        let mut f = file.clone();
        change(&mut f);
        check(&f).unwrap()
    };
    // The first bytes of the CMS: not a SignedData any more.
    let r = mutate(&|f| f[hex_at..hex_at + 8].copy_from_slice(b"00000000"));
    assert_eq!(r[0].verdict, Verdict::Broken);
    // A bit of the signature itself.
    let r = mutate(&|f| {
        let tail = f[a..].windows(2).rposition(|w| w == b"00").unwrap();
        let _ = tail;
        let at = hex_at + 700;
        f[at] = if f[at] == b'A' { b'B' } else { b'A' };
    });
    assert_eq!(r[0].verdict, Verdict::Broken);
    // A byte after the CMS in the room kept for it.
    let r = mutate(&|f| {
        let (_, [_, a, b, _]) = byte_range(f);
        f[b - 2] = b'1';
        let _ = a;
    });
    assert_eq!(r[0].verdict, Verdict::Broken);
}

#[test]
fn a_hundred_and_fifty_changed_bytes_never_panic_and_never_pass() {
    let file = form();
    let id = pki::self_signed("Ada Lovelace", pki::rsa_key(3));
    let mut request = SignRequest::new(&id.certificate, &id.key, SIGNING);
    request.field_name = Some("Approval".into());
    let signed = sign(file, &request);
    let mut seed: u64 = 0x2545F4914F6CDD1D;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..150 {
        let mut f = signed.clone();
        let at = (next() as usize) % f.len();
        f[at] ^= 1 << (next() % 8);
        if let Ok(reports) = check(&f) {
            // A change inside the signed bytes or the signature breaks it; one in the padding of /Contents or in blank
            // bytes may leave it intact. Nothing may call a changed file unchanged and valid and trusted.
            for r in reports {
                assert_ne!(
                    r.verdict,
                    Verdict::Valid,
                    "a change at {at} passed as valid"
                );
            }
        }
    }
}

#[test]
fn damaged_structures_read_as_nothing_and_never_panic() {
    let id = pki::self_signed("Ada Lovelace", pki::rsa_key(3));
    let sig_file = signed();
    let (_, [_, a, b, _]) = byte_range(&sig_file);
    let hex = &sig_file[a + 1..b - 1];
    let der: Vec<u8> = hex
        .chunks(2)
        .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
        .collect();
    let der_len = lazy_pdf_sign::asn1::parse_one(&der).unwrap().raw.len();
    let der = &der[..der_len];
    assert!(CmsSignature::parse(der).is_some());

    let cert = id.certificate.der.to_vec();
    let mut seed: u64 = 0x9E3779B97F4A7C15;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for sample in [
        der.to_vec(),
        cert.clone(),
        common::golden_bytes("signatures/swift-export.pfx"),
    ] {
        for _ in 0..400 {
            let mut m = sample.clone();
            for _ in 0..1 + next() % 4 {
                let at = (next() as usize) % m.len();
                match next() % 3 {
                    0 => m[at] ^= 1 << (next() % 8),
                    1 => m[at] = next() as u8,
                    _ => m.truncate(at.max(1)),
                }
                if m.is_empty() {
                    break;
                }
            }
            let _ = CmsSignature::parse(&m);
            let _ = Certificate::from_der(&m);
            let _ = Crl::parse(&m);
            let _ = OcspResponse::parse(&m);
            let _ = lazy_pdf_sign::tsa::check(&m, &[]);
            let _ = Identity::from_pkcs12(&m, "pass word");
        }
    }
    // Lengths that run past the data and nesting without end.
    for junk in [
        vec![0x30, 0x84, 0xFF, 0xFF, 0xFF, 0xFF],
        vec![0x30; 4096],
        [0x30u8, 0x80].repeat(5001),
        vec![0xA0, 0x80, 0x04, 0x80],
    ] {
        assert!(CmsSignature::parse(&junk).is_none());
        assert!(Certificate::from_der(&junk).is_none());
        assert!(Crl::parse(&junk).is_none());
        assert!(OcspResponse::parse(&junk).is_none());
        assert!(Identity::from_pkcs12(&junk, "").is_err());
    }
}

#[test]
fn files_that_are_not_pdfs_or_have_no_signatures_give_empty_or_clean_errors() {
    assert!(check(b"").is_err());
    assert!(
        check(b"%PDF-1.4\n garbage").is_err() || check(b"%PDF-1.4\n garbage").unwrap().is_empty()
    );
    assert!(check(&plain()).unwrap().is_empty());
    // A /ByteRange in text that is no signature.
    let mut fake = plain();
    fake.extend_from_slice(b"\n% /ByteRange [0 1 2 3] /Contents <00>\n");
    assert!(check(&fake).map(|r| r.is_empty()).unwrap_or(true));
}
