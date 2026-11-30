#![no_main]
//! The structures a signature carries, each read from the same bytes: CMS, certificates, time stamp tokens, OCSP responses,
//! revocation lists and PKCS#12 files.

use libfuzzer_sys::fuzz_target;
use lazy_pdf_sign::cert::Certificate;
use lazy_pdf_sign::cms::CmsSignature;
use lazy_pdf_sign::keys::Identity;
use lazy_pdf_sign::revocation::{Crl, OcspResponse};

fuzz_target!(|data: &[u8]| {
    if data.len() > 1 << 20 {
        return;
    }
    let _ = CmsSignature::parse(data);
    let _ = Certificate::from_der(data);
    let _ = lazy_pdf_sign::tsa::check(data, &[]);
    let _ = lazy_pdf_sign::tsa::token_of_response(data);
    let _ = OcspResponse::parse(data);
    let _ = Crl::parse(data);
    // A few thousand rounds of key derivation make a file with a large count a long job; the reader caps it.
    let _ = Identity::from_pkcs12(data, "pass word");
});
