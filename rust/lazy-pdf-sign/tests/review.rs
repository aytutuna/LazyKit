//! Attacks found in review: each test fails without the fix it names.

mod common;

use common::pdf::TestPdf;
use common::{DAY, SIGNING, open, pki, sign};
use lazy_pdf_sign::sign::SignRequest;
use lazy_pdf_sign::types::{CertificationLevel, SignatureKind, Verdict, VerifyOptions};
use lazy_pdf_sign::verify::verify;
use lazy_pdf_syntax::Rect;

// A document an attacker prepares: a /Perms /DocMDP that points at a plain dictionary, no signature at all.
fn prepared() -> Vec<u8> {
    let mut pdf = TestPdf::new();
    pdf.obj(
        1,
        "<</Type /Catalog /Pages 2 0 R /Perms <</DocMDP 4 0 R>>>>",
    );
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R>>");
    pdf.obj(
        4,
        "<</Type /Sig /Reference [<</TransformMethod /DocMDP /TransformParams <</P 3>>>>]>>",
    );
    pdf.finish()
}

#[test]
fn a_certification_nobody_signed_does_not_widen_an_approval_signature() {
    let id = pki::self_signed("Victim", pki::rsa_key(1));
    let signed = sign(
        prepared(),
        &SignRequest::new(&id.certificate, &id.key, SIGNING),
    );
    let mut doc = open(signed.clone());
    let pages = doc.pages();
    lazy_pdf_annots::writer::add_square(
        &mut doc,
        &pages[0],
        Rect::new(0.0, 0.0, 600.0, 800.0),
        None,
        None,
    )
    .unwrap();
    let annotated = doc.save_incremental().unwrap();
    let mut options = VerifyOptions::new(SIGNING + DAY);
    options.trust_anchors = vec![id.certificate.clone()];
    let r = &verify(&annotated, &options).unwrap()[0];
    assert_eq!(r.kind, SignatureKind::Approval);
    assert_eq!(r.certification, CertificationLevel::None);
    assert_eq!(r.verdict, Verdict::ChangedAfterSigning);
}

#[test]
fn a_file_with_a_made_up_certification_is_not_closed_to_signing() {
    // /DocMDP level 1 would forbid every later signature; with no real signature behind it nothing is closed.
    let mut pdf = TestPdf::new();
    pdf.obj(
        1,
        "<</Type /Catalog /Pages 2 0 R /Perms <</DocMDP 4 0 R>>>>",
    );
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R>>");
    pdf.obj(
        4,
        "<</Type /Sig /Reference [<</TransformMethod /DocMDP /TransformParams <</P 1>>>>]>>",
    );
    let mut doc = open(pdf.finish());
    assert!(!lazy_pdf_sign::perms::is_closed_by_certification(&mut doc));
}

fn options_for(root: &lazy_pdf_sign::cert::Certificate) -> VerifyOptions<'static> {
    let mut options = VerifyOptions::new(SIGNING + DAY);
    options.trust_anchors = vec![root.clone()];
    options
}

#[test]
fn authorities_that_look_alike_cost_a_bounded_number_of_checks() {
    use lazy_pdf_sign::asn1;
    use lazy_pdf_sign::cert::name_of;
    use lazy_pdf_sign::trust::{self, Purpose};
    let ca_key = pki::rsa_key(0);
    let ca_name = name_of("Loop CA", None);
    let k = 12;
    let cas: Vec<_> = (0..k)
        .map(|i| {
            pki::raw_cert(
                &ca_name,
                &ca_key,
                "Loop CA",
                &ca_key.public_spki(),
                pki::authority_exts(),
                100 + i,
            )
        })
        .collect();
    let leaf_key = pki::rsa_key(2);
    let leaf = pki::raw_cert(
        &ca_name,
        &ca_key,
        "Leaf",
        &leaf_key.public_spki(),
        pki::leaf_exts(),
        7,
    );
    let _ = asn1::null();
    // No anchor at the end of the path: the search has to try everything the pool offers, and gives up.
    let mut fetched = std::collections::HashMap::new();
    let mut budget = trust::MAX_TOTAL_CHECKS;
    let started = std::time::Instant::now();
    let result = trust::evaluate(
        &leaf,
        &cas,
        SIGNING,
        &[],
        Purpose::Signing,
        None,
        &mut fetched,
        &mut budget,
    );
    assert!(!result.trusted);
    assert!(result.checks <= 1000, "{} checks", result.checks);
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn a_critical_extension_nobody_reads_makes_a_signer_untrusted() {
    let root_key = pki::rsa_key(0);
    let root = pki::issue(None, pki::rsa_key(0), &pki::Spec::authority("Probe Root"));
    let leaf_key = pki::rsa_key(2);
    let mut exts = pki::leaf_exts();
    exts.push(pki::ext(
        "1.2.3.4.5.6.7",
        true,
        &lazy_pdf_sign::asn1::null(),
    ));
    let leaf = pki::raw_cert(
        root.certificate.subject_der(),
        &root_key,
        "Leaf Crit",
        &leaf_key.public_spki(),
        exts,
        9,
    );
    let file = sign(
        common::plain(),
        &SignRequest::new(&leaf, &leaf_key, SIGNING),
    );
    let r = &verify(&file, &options_for(&root.certificate)).unwrap()[0];
    assert_eq!(r.verdict, Verdict::ValidButUntrusted);
    assert!(
        r.problems
            .contains(&lazy_pdf_sign::types::Problem::UntrustedSigner)
    );
}

#[test]
fn constraints_that_are_not_applied_fail_closed() {
    use lazy_pdf_sign::asn1;
    use lazy_pdf_sign::cert::name_of;
    let root_key = pki::rsa_key(0);
    let root = pki::issue(None, pki::rsa_key(0), &pki::Spec::authority("Probe Root"));
    let ca_key = pki::rsa_key(1);
    let permitted = asn1::seq(&[&asn1::tlv(
        0xA0,
        &asn1::seq(&[&asn1::tlv(0xA4, &name_of("Only This Name", None))]),
    )]);
    let mut exts = pki::authority_exts();
    exts.push(pki::ext("2.5.29.30", true, &permitted));
    let ca = pki::raw_cert(
        root.certificate.subject_der(),
        &root_key,
        "Constrained CA",
        &ca_key.public_spki(),
        exts,
        10,
    );
    let mallory_key = pki::rsa_key(3);
    let mallory = pki::raw_cert(
        ca.subject_der(),
        &ca_key,
        "Mallory",
        &mallory_key.public_spki(),
        pki::leaf_exts(),
        11,
    );
    let chain = [ca];
    let mut request = SignRequest::new(&mallory, &mallory_key, SIGNING);
    request.chain = &chain;
    let file = sign(common::plain(), &request);
    let r = &verify(&file, &options_for(&root.certificate)).unwrap()[0];
    assert!(
        r.problems
            .contains(&lazy_pdf_sign::types::Problem::UntrustedSigner),
        "{:?}",
        r.problems
    );
}

#[test]
fn only_an_anchor_may_be_a_root_without_extensions() {
    use lazy_pdf_sign::cert::name_of;
    // X has the root's own name, as issuer and as subject, but another key and the root's signature: a cross-certificate with
    // no extensions, carried in the file's chain.
    let root_key = pki::rsa_key(0);
    let root = pki::issue(None, pki::rsa_key(0), &pki::Spec::authority("Probe Root"));
    let x_key = pki::rsa_key(1);
    let x_name = name_of("Probe Root", None);
    let x = pki::raw_cert(
        &x_name,
        &root_key,
        "Probe Root",
        &x_key.public_spki(),
        vec![],
        20,
    );
    let leaf_key = pki::rsa_key(2);
    let leaf = pki::raw_cert(
        &x_name,
        &x_key,
        "Leaf",
        &leaf_key.public_spki(),
        pki::leaf_exts(),
        21,
    );
    let chain = [x];
    let mut request = SignRequest::new(&leaf, &leaf_key, SIGNING);
    request.chain = &chain;
    let file = sign(common::plain(), &request);
    let r = &verify(&file, &options_for(&root.certificate)).unwrap()[0];
    assert!(
        r.problems
            .contains(&lazy_pdf_sign::types::Problem::UntrustedSigner)
    );
}

mod lta {
    use super::*;
    use common::services::{Authority, Network, ocsp_response};
    use lazy_pdf_sign::alg::Hash;
    use lazy_pdf_sign::dss;
    use lazy_pdf_sign::sign::add_document_timestamp;
    use lazy_pdf_sign::types::{PadesLevel, TimestampSettings};
    use std::rc::Rc;

    struct World {
        pki: pki::Pki,
        net: Network,
    }

    fn world() -> World {
        let mut pki = pki::chain();
        pki.intermediate = pki::issue(
            Some(&pki.root),
            pki::rsa_key(1),
            &pki::Spec {
                serial: 2,
                ocsp: Some("http://ocsp.test/root"),
                ..pki::Spec::authority("Test Intermediate")
            },
        );
        pki.leaf = pki::issue(
            Some(&pki.intermediate),
            pki::rsa_key(2),
            &pki::Spec {
                ocsp: Some("http://ocsp.test/inter"),
                ..pki::Spec::leaf("Ada Lovelace")
            },
        );
        let trusted = Rc::new(Authority::under(&pki.root, SIGNING + 5));
        let stranger = Rc::new(Authority::new(SIGNING + 100));
        let leaf_ocsp = ocsp_response(
            &pki.leaf.certificate,
            &pki.intermediate,
            None,
            SIGNING + 10,
            SIGNING + 10,
            Some(SIGNING + 7 * DAY),
        );
        let inter_ocsp = ocsp_response(
            &pki.intermediate.certificate,
            &pki.root,
            None,
            SIGNING + 10,
            SIGNING + 10,
            Some(SIGNING + 7 * DAY),
        );
        let net = Network::default()
            .on_post("http://tsa.test/ts", move |b| Some(trusted.respond(b)))
            .on_post("http://tsa.test/stranger", move |b| {
                Some(stranger.respond(b))
            })
            .on_post("http://ocsp.test/inter", move |_| Some(leaf_ocsp.clone()))
            .on_post("http://ocsp.test/root", move |_| Some(inter_ocsp.clone()));
        World { pki, net }
    }

    fn settings<'a>(w: &'a World, url: &str) -> TimestampSettings<'a> {
        TimestampSettings {
            transport: &w.net,
            url: url.into(),
            hash: Hash::Sha256,
        }
    }

    fn request<'a>(w: &'a World, level: PadesLevel) -> SignRequest<'a> {
        let mut r = SignRequest::new(&w.pki.leaf.certificate, &w.pki.leaf.key, SIGNING);
        r.chain = std::slice::from_ref(&w.pki.intermediate.certificate);
        r.timestamp = Some(settings(w, "http://tsa.test/ts"));
        r.anchors = std::slice::from_ref(&w.pki.root.certificate);
        r.level = level;
        r
    }

    fn options(w: &World) -> VerifyOptions<'static> {
        let mut o = VerifyOptions::new(SIGNING + 3 * DAY);
        o.trust_anchors = vec![w.pki.root.certificate.clone()];
        o
    }

    #[test]
    fn a_document_time_stamp_nobody_trusts_does_not_make_level_lta() {
        let w = world();
        let lt = sign(common::plain(), &request(&w, PadesLevel::LT));
        let mut doc = open(lt);
        let stamped =
            add_document_timestamp(&mut doc, &settings(&w, "http://tsa.test/stranger")).unwrap();
        let reports = verify(&stamped, &options(&w)).unwrap();
        assert_eq!(reports[1].verdict, Verdict::ValidButUntrusted);
        assert_eq!(reports[0].level, PadesLevel::LT);
    }

    #[test]
    fn a_document_time_stamp_older_than_the_validation_data_does_not_make_level_lta() {
        let w = world();
        let t = sign(common::plain(), &request(&w, PadesLevel::T));
        let mut doc = open(t);
        let stamped =
            add_document_timestamp(&mut doc, &settings(&w, "http://tsa.test/ts")).unwrap();
        let mut doc = open(stamped);
        let numbers = dss::signature_numbers(&mut doc);
        let with_data = dss::add_validation_data(
            &mut doc,
            &w.net,
            SIGNING + 20,
            std::slice::from_ref(&w.pki.root.certificate),
            &numbers[..1],
        )
        .unwrap();
        let reports = verify(&with_data, &options(&w)).unwrap();
        assert_eq!(reports[1].verdict, Verdict::Valid);
        assert_eq!(reports[0].level, PadesLevel::LT);
        // The same stamp after the data is what level LTA means.
        let lt = sign(common::plain(), &request(&w, PadesLevel::LT));
        let mut doc = open(lt);
        let stamped =
            add_document_timestamp(&mut doc, &settings(&w, "http://tsa.test/ts")).unwrap();
        assert_eq!(
            verify(&stamped, &options(&w)).unwrap()[0].level,
            PadesLevel::LTA
        );
    }
}

mod cms_shape {
    use super::*;
    use common::forge::{Forge, forge};
    use lazy_pdf_sign::alg::oids;
    use lazy_pdf_sign::types::Problem;

    fn signed() -> (Vec<u8>, lazy_pdf_sign::keys::Identity) {
        let id = pki::self_signed("Forger", pki::rsa_key(3));
        (
            sign(
                common::plain(),
                &SignRequest::new(&id.certificate, &id.key, SIGNING),
            ),
            id,
        )
    }

    fn verdict(file: &[u8], id: &lazy_pdf_sign::keys::Identity) -> (Verdict, Vec<Problem>) {
        let r = &verify(file, &options_for(&id.certificate)).unwrap()[0];
        (r.verdict, r.problems.clone())
    }

    #[test]
    fn a_forgery_with_nothing_wrong_checks_so_the_others_prove_something() {
        let (file, id) = signed();
        assert_eq!(
            verdict(&forge(&file, &id, &Forge::default()), &id).0,
            Verdict::Valid
        );
    }

    #[test]
    fn the_content_must_be_data_in_both_places() {
        let (file, id) = signed();
        let attribute = forge(
            &file,
            &id,
            &Forge {
                attribute_content_type: oids::SIGNED_DATA,
                ..Forge::default()
            },
        );
        assert_eq!(verdict(&attribute, &id).0, Verdict::Broken);
        let encapsulated = forge(
            &file,
            &id,
            &Forge {
                econtent_type: oids::TST_INFO,
                ..Forge::default()
            },
        );
        assert_eq!(verdict(&encapsulated, &id).0, Verdict::Broken);
    }

    #[test]
    fn a_signature_naming_its_certificate_twice_binds_to_none() {
        let (file, id) = signed();
        assert_eq!(
            verdict(
                &forge(
                    &file,
                    &id,
                    &Forge {
                        ess_values: 2,
                        ..Forge::default()
                    }
                ),
                &id
            )
            .0,
            Verdict::Broken
        );
    }

    #[test]
    fn several_signers_are_refused_not_read_as_the_first() {
        let (file, id) = signed();
        assert_eq!(
            verdict(
                &forge(
                    &file,
                    &id,
                    &Forge {
                        signers: 2,
                        ..Forge::default()
                    }
                ),
                &id
            )
            .0,
            Verdict::Broken
        );
    }
}

#[test]
fn a_time_stamp_answer_without_the_nonce_that_was_sent_is_refused() {
    use common::services::{Authority, Network};
    use lazy_pdf_sign::alg::Hash;
    use lazy_pdf_sign::sign::add_document_timestamp;
    use lazy_pdf_sign::types::TimestampSettings;
    use std::rc::Rc;
    let pki = pki::chain();
    let mut authority = Authority::under(&pki.root, SIGNING);
    authority.omit_nonce = true;
    let authority = Rc::new(authority);
    let net = Network::default().on_post("http://tsa.test/ts", move |b| Some(authority.respond(b)));
    let settings = TimestampSettings {
        transport: &net,
        url: "http://tsa.test/ts".into(),
        hash: Hash::Sha256,
    };
    let mut doc = open(common::plain());
    assert!(add_document_timestamp(&mut doc, &settings).is_err());
}

#[test]
fn text_that_looks_like_the_placeholders_in_another_object_does_not_take_their_place() {
    use lazy_pdf_sign::asn1;
    let _ = asn1::null();
    let decoy = format!(
        "<</Type /Page /Parent 2 0 R /Decoy ({}) /Decoy2 <{}>>>",
        "[0 0000000000 0000000000 0000000000]",
        "0".repeat(2 * 4096 + 2 * 200)
    );
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, &decoy);
    let id = pki::self_signed("Ada", pki::rsa_key(1));
    let signed = sign(
        pdf.finish(),
        &SignRequest::new(&id.certificate, &id.key, SIGNING),
    );
    let r = &verify(&signed, &options_for(&id.certificate)).unwrap()[0];
    assert_eq!(r.verdict, Verdict::Valid, "{:?}", r.problems);
    assert!(
        String::from_utf8_lossy(&signed).contains("/Decoy ([0 0000000000 0000000000 0000000000])")
    );
}

#[test]
fn a_pfx_cannot_ask_for_unlimited_key_derivation_across_its_bags() {
    use cipher::block_padding::Pkcs7;
    use cipher::{BlockModeEncrypt, KeyIvInit};
    use hmac::Hmac;
    use lazy_pdf_sign::asn1;
    use lazy_pdf_sign::keys::{Identity, KeyError};
    const ROUNDS: u32 = 1_000_000;
    let salt = [7u8; 16];
    let iv = [9u8; 16];
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2::<Hmac<sha2::Sha256>>(b"pw", &salt, ROUNDS, &mut key).unwrap();
    let empty_safe_contents = asn1::seq(&[]);
    let encrypted = cbc::Encryptor::<aes::Aes256>::new_from_slices(&key, &iv)
        .unwrap()
        .encrypt_padded_vec::<Pkcs7>(&empty_safe_contents);
    let kdf = asn1::seq(&[
        &asn1::oid("1.2.840.113549.1.5.12"),
        &asn1::seq(&[
            &asn1::octet_string(&salt),
            &asn1::int(i64::from(ROUNDS)),
            &asn1::seq(&[&asn1::oid("1.2.840.113549.2.9"), &asn1::null()]),
        ]),
    ]);
    let scheme = asn1::seq(&[
        &asn1::oid("2.16.840.1.101.3.4.1.42"),
        &asn1::octet_string(&iv),
    ]);
    let params = asn1::seq(&[
        &asn1::oid("1.2.840.113549.1.5.13"),
        &asn1::seq(&[&kdf, &scheme]),
    ]);
    let content = asn1::seq(&[
        &asn1::oid("1.2.840.113549.1.7.1"),
        &params,
        &asn1::tlv(0x80, &encrypted),
    ]);
    let encrypted_data = asn1::seq(&[&asn1::int(0), &content]);
    let one = asn1::seq(&[
        &asn1::oid("1.2.840.113549.1.7.6"),
        &asn1::explicit(0, &encrypted_data),
    ]);
    let bags: Vec<u8> = (0..40).flat_map(|_| one.clone()).collect();
    let auth_safe = asn1::tlv(asn1::SEQUENCE, &bags);
    let auth_info = asn1::seq(&[
        &asn1::oid("1.2.840.113549.1.7.1"),
        &asn1::explicit(0, &asn1::octet_string(&auth_safe)),
    ]);
    let pfx = asn1::seq(&[&asn1::int(3), &auth_info]);
    let started = std::time::Instant::now();
    // Forty bags at a million rounds each would keep the reader busy for minutes; the fifth finds the allowance gone.
    assert_eq!(
        Identity::from_pkcs12(&pfx, "pw").err(),
        Some(KeyError::Format)
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
}

mod budgets {
    use super::*;
    use common::services::ocsp_response;
    use lazy_pdf_sign::dss;
    use lazy_pdf_sign::keys::Identity;
    use lazy_pdf_sign::revocation::{RevocationState, ValidationData};
    use std::cell::Cell;

    fn dss_file(streams: &[Vec<u8>], listed: &[u32]) -> Vec<u8> {
        let mut pdf = TestPdf::new();
        let list: Vec<String> = listed.iter().map(|n| format!("{n} 0 R")).collect();
        pdf.obj(1, "<</Type /Catalog /Pages 2 0 R /DSS 4 0 R>>");
        pdf.obj(
            2,
            "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
        );
        pdf.obj(3, "<</Type /Page /Parent 2 0 R>>");
        pdf.obj(4, &format!("<</Type /DSS /Certs [{}]>>", list.join(" ")));
        for (i, bytes) in streams.iter().enumerate() {
            pdf.stream(10 + i as u32, "", bytes);
        }
        pdf.finish()
    }

    #[test]
    fn an_object_named_four_thousand_times_is_read_once() {
        let id = pki::self_signed("Ada", pki::rsa_key(1));
        let file = dss_file(&[id.certificate.der.to_vec()], &vec![10; 4000]);
        let mut doc = open(file);
        let (data, stats) = dss::read_limited(&mut doc, dss::MAX_DSS_BYTES);
        assert_eq!(data.certificates.len(), 1);
        assert_eq!(stats.streams, 1);
        assert_eq!(stats.decoded, id.certificate.der.len());
    }

    #[test]
    fn the_same_bytes_in_several_objects_are_parsed_once_and_the_total_is_capped() {
        let id = pki::self_signed("Ada", pki::rsa_key(1));
        let der = id.certificate.der.to_vec();
        let file = dss_file(&[der.clone(), der.clone(), der.clone()], &[10, 11, 12]);
        let (data, stats) = dss::read_limited(&mut open(file), dss::MAX_DSS_BYTES);
        assert_eq!((data.certificates.len(), stats.streams), (1, 3));
        // Three streams of a thousand bytes each, and room for two.
        let streams: Vec<Vec<u8>> = (0..3u8).map(|i| vec![i; 1000]).collect();
        let (_, stats) = dss::read_limited(&mut open(dss_file(&streams, &[10, 11, 12])), 2500);
        assert_eq!((stats.streams, stats.decoded), (2, 2000));
    }

    #[test]
    fn revocation_answers_cost_one_check_each_and_each_is_checked_once() {
        let pki = pki::chain();
        // Responses that name the right certificate and issuer but are signed by another key: each is a check that fails.
        let wrong_key = pki::rsa_key(3);
        let forger = Identity {
            certificate: pki.intermediate.certificate.clone(),
            chain: Vec::new(),
            key: lazy_pdf_sign::alg::PrivateKey::from_der(&wrong_key.to_pkcs8().unwrap()).unwrap(),
        };
        let mut data = ValidationData::default();
        for i in 0..50 {
            let der = ocsp_response(
                &pki.leaf.certificate,
                &forger,
                None,
                SIGNING + 10 + i,
                SIGNING + 10,
                None,
            );
            data.ocsps
                .push(lazy_pdf_sign::revocation::OcspResponse::parse(&der).unwrap());
        }
        let ask = |left: usize| {
            let budget = Cell::new(left);
            let (state, _) = data.check(
                &pki.leaf.certificate,
                &pki.intermediate.certificate,
                Some(SIGNING),
                &budget,
            );
            assert_eq!(state, RevocationState::NoData);
            budget.get()
        };
        assert_eq!(ask(5), 0, "five checks and no more");
        assert_eq!(
            ask(100),
            55,
            "the five answers already checked are not checked again"
        );
        assert_eq!(ask(100), 100, "all fifty are known now");
    }
}

#[test]
fn the_dss_a_signature_file_writes_in_the_catalog_counts_as_the_catalog_revision() {
    use lazy_pdf_sign::scan::revisions;
    use lazy_pdf_syntax::{Dict, Object};
    let original = common::plain();
    let mut doc = open(original.clone());
    let root = match doc.trailer().get("Root") {
        Some(Object::Ref(r)) => r.number,
        _ => unreachable!(),
    };
    lazy_pdf_annots::util::edit(&mut doc, root, |d| {
        let mut dss = Dict::new();
        dss.insert("Type", Object::name("DSS"));
        d.insert("DSS", Object::Dict(dss));
    });
    let updated = doc.save_incremental().unwrap();
    let mut doc = open(updated.clone());
    let all = revisions(&updated);
    assert_eq!(all.len(), 2);
    assert_eq!(lazy_pdf_sign::dss::last_revision(&mut doc, &all), 2);
}

#[test]
fn the_certification_is_judged_once_however_many_signatures_a_file_has() {
    let mut pdf = common::form();
    let people: Vec<_> = (0..4)
        .map(|i| pki::self_signed(&format!("Signer {i}"), pki::rsa_key(i)))
        .collect();
    for (i, id) in people.iter().enumerate() {
        let mut request = SignRequest::new(&id.certificate, &id.key, SIGNING + i as i64);
        request.field_name = Some(format!("Sig{i}"));
        request.rect = Some(Rect {
            left: 50.0,
            bottom: 300.0 - 60.0 * i as f64,
            right: 250.0,
            top: 340.0 - 60.0 * i as f64,
        });
        pdf = sign(pdf, &request);
    }
    let mut options = VerifyOptions::new(SIGNING + DAY);
    options.trust_anchors = people.iter().map(|p| p.certificate.clone()).collect();
    let before = lazy_pdf_sign::perms::sound_checks();
    let reports = verify(&pdf, &options).unwrap();
    assert_eq!(reports.len(), 4);
    assert_eq!(lazy_pdf_sign::perms::sound_checks() - before, 1);
}

#[test]
fn a_file_with_a_cross_reference_stream_is_signed_and_checked() {
    use lazy_pdf_syntax::SaveOptions;
    let packed = open(common::plain())
        .save_rewrite(&SaveOptions {
            use_object_streams: true,
            ..SaveOptions::default()
        })
        .unwrap()
        .bytes;
    let id = pki::self_signed("Ada", pki::rsa_key(1));
    let signed = sign(
        packed.clone(),
        &SignRequest::new(&id.certificate, &id.key, SIGNING),
    );
    let update = &signed[packed.len()..];
    assert!(update.windows(5).any(|w| w == b"/XRef"), "no xref stream");
    assert!(!update.windows(5).any(|w| w
        == b"
xref"));
    let r = &verify(&signed, &options_for(&id.certificate)).unwrap()[0];
    assert_eq!(r.verdict, Verdict::Valid, "{:?}", r.problems);
}
