//! Signatures made by hand with something wrong in the CMS, over the real digest of a signed file, so that only the wrong
//! thing is wrong.

use lazy_pdf_sign::alg::{Hash, HashSigner, oids};
use lazy_pdf_sign::asn1;
use lazy_pdf_sign::keys::Identity;

pub struct Forge {
    pub econtent_type: &'static str,
    pub attribute_content_type: &'static str,
    pub ess_values: usize,
    pub signers: usize,
}

impl Default for Forge {
    fn default() -> Self {
        Forge {
            econtent_type: oids::DATA,
            attribute_content_type: oids::DATA,
            ess_values: 1,
            signers: 1,
        }
    }
}

fn attribute(oid: &str, values: Vec<Vec<u8>>) -> Vec<u8> {
    asn1::seq(&[&asn1::oid(oid), &asn1::tlv(asn1::SET, &values.concat())])
}

/// The first signature of the file, replaced by a CMS of the id's making with the faults asked for.
pub fn forge(file: &[u8], id: &Identity, forge: &Forge) -> Vec<u8> {
    let at = file.windows(11).position(|w| w == b"/ByteRange ").unwrap() + 11;
    let end = at + file[at..].iter().position(|b| *b == b']').unwrap();
    let numbers: Vec<usize> = std::str::from_utf8(&file[at + 1..end])
        .unwrap()
        .split_whitespace()
        .map(|n| n.parse().unwrap())
        .collect();
    let (gap_start, gap_end) = (numbers[1], numbers[2]);
    let mut hasher = lazy_pdf_sign::alg::Hasher::new(Hash::Sha256);
    hasher.update(&file[..gap_start]);
    hasher.update(&file[gap_end..]);
    let digest = hasher.finish();

    let cert_hash = Hash::Sha256.digest(&id.certificate.der);
    let issuer_serial = asn1::seq(&[
        &asn1::seq(&[&asn1::tlv(0xA4, id.certificate.issuer_der())]),
        &asn1::tlv(asn1::INTEGER, id.certificate.serial()),
    ]);
    let ess = asn1::seq(&[&asn1::seq(&[&asn1::seq(&[
        &asn1::octet_string(&cert_hash),
        &issuer_serial,
    ])])]);
    let attrs = asn1::set_of(vec![
        attribute(
            oids::CONTENT_TYPE,
            vec![asn1::oid(forge.attribute_content_type)],
        ),
        attribute(oids::MESSAGE_DIGEST, vec![asn1::octet_string(&digest)]),
        attribute(oids::SIGNING_CERTIFICATE_V2, vec![ess; forge.ess_values]),
    ]);
    let raw = id
        .key
        .sign_hash(&Hash::Sha256.digest(&attrs), Hash::Sha256)
        .unwrap();
    let mut implicit = attrs.clone();
    implicit[0] = 0xA0;
    let digest_alg = asn1::seq(&[&asn1::oid(oids::SHA256), &asn1::null()]);
    let signer_info = asn1::seq(&[
        &asn1::int(1),
        &asn1::seq(&[
            id.certificate.issuer_der(),
            &asn1::tlv(asn1::INTEGER, id.certificate.serial()),
        ]),
        &digest_alg,
        &implicit,
        &asn1::seq(&[&asn1::oid(oids::RSA_ENCRYPTION), &asn1::null()]),
        &asn1::octet_string(&raw),
    ]);
    let mut certs = asn1::set_of(vec![id.certificate.der.to_vec()]);
    certs[0] = 0xA0;
    let data = asn1::seq(&[
        &asn1::int(1),
        &asn1::set_of(vec![digest_alg]),
        &asn1::seq(&[&asn1::oid(forge.econtent_type)]),
        &certs,
        &asn1::tlv(asn1::SET, &vec![signer_info; forge.signers].concat()),
    ]);
    let cms = asn1::seq(&[&asn1::oid(oids::SIGNED_DATA), &asn1::explicit(0, &data)]);
    let room = (gap_end - gap_start - 2) / 2;
    assert!(
        cms.len() <= room,
        "the room kept for the signature is too small for the forgery"
    );
    let mut out = file.to_vec();
    let hex: String = cms.iter().map(|b| format!("{b:02X}")).collect();
    out[gap_start + 1..gap_start + 1 + hex.len()].copy_from_slice(hex.as_bytes());
    out
}
