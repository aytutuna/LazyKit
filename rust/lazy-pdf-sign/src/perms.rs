//! What earlier signatures bind a file to: the /DocMDP permission of a certification and the /FieldMDP locks of the signatures
//! a form still holds. Form filling asks here before it changes a field.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use lazy_pdf_annots::util;
use lazy_pdf_forms::{FieldKind, Form};
use lazy_pdf_syntax::{Dict, Document, Object};

use crate::scan::{self, Found};
use crate::types::{FieldLock, FieldLockAction};

thread_local! {
    static SOUND_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many times this thread has checked a signature for soundness; tests count them.
pub fn sound_checks() -> usize {
    SOUND_CHECKS.with(std::cell::Cell::get)
}

/// Whether the signature (or time stamp) has a sound byte range and a CMS whose digest and signature check, whoever the
/// signer is. A permission is only as good as the signature that declares it.
fn is_sound(file: &[u8], found: &Found) -> bool {
    SOUND_CHECKS.with(|c| c.set(c.get() + 1));
    let revisions = scan::revisions(file);
    let Some(ranges) = scan::SignedRanges::check(file, found, &revisions) else {
        return false;
    };
    let Some(cms) = crate::cms::CmsSignature::parse(&ranges.contents) else {
        return false;
    };
    let Some(signer) = cms.find_signer() else {
        return false;
    };
    let digests = std::cell::RefCell::new(std::collections::HashMap::new());
    cms.signing_certificate_matches(signer)
        && crate::cms::check(&cms, signer, &|h| {
            digests
                .borrow_mut()
                .entry(h)
                .or_insert_with(|| ranges.digest(file, h))
                .clone()
        }) == crate::cms::CmsCheck::Ok
}

/// The /DocMDP of the catalog counts only when it names the first signature in the file and that signature checks: a
/// dictionary anyone can write into /Perms, or a later signature, does not certify the file.
/// The number of the first signature in the file when it checks, which is the only one a /DocMDP may name. A file that is
/// read for each of its signatures finds this once.
pub fn first_sound_signature(file: &[u8]) -> Option<u32> {
    let mut found = scan::find_signatures(file);
    found.sort_by_key(|f| f.offset);
    let first = found.first()?;
    is_sound(file, first).then_some(first.number)
}

/// The access permission in force for a signature: 0 for a file that is not certified. The second value says whether
/// the signature is the certification itself.
pub fn doc_mdp_level(doc: &mut Document, signature_number: u32) -> (i64, bool) {
    let sound = first_sound_signature(doc.source());
    doc_mdp_level_with(doc, signature_number, sound)
}

/// As [`doc_mdp_level`], with the first sound signature of the file already found (see [`first_sound_signature`]).
pub fn doc_mdp_level_with(
    doc: &mut Document,
    signature_number: u32,
    first_sound: Option<u32>,
) -> (i64, bool) {
    let Some(catalog) = doc.catalog() else {
        return (0, false);
    };
    let Some(catalog) = catalog.as_dict().cloned() else {
        return (0, false);
    };
    let Some(perms) = util::dict(doc, &catalog, "Perms") else {
        return (0, false);
    };
    let Some(Object::Ref(reference)) = perms.get("DocMDP").cloned() else {
        return (0, false);
    };
    let Some(signature) = doc.get(reference.number).and_then(|o| o.as_dict().cloned()) else {
        return (0, false);
    };
    if first_sound != Some(reference.number) {
        return (0, false);
    }
    let mut level = 2;
    if let Some(references) = util::array(doc, &signature, "Reference") {
        for item in references {
            let Some(r) = util::resolve_dict(doc, &item) else {
                continue;
            };
            if util::name(doc, &r, "TransformMethod").as_deref() != Some("DocMDP") {
                continue;
            }
            if let Some(parameters) = util::dict(doc, &r, "TransformParams")
                && let Some(p) = util::integer(doc, &parameters, "P")
            {
                level = p.clamp(1, 3);
            }
        }
    }
    (level, reference.number == signature_number)
}

pub fn read_lock(doc: &mut Document, dict: &Dict) -> Option<FieldLock> {
    let action = match util::name(doc, dict, "Action")?.as_str() {
        "All" => FieldLockAction::All,
        "Include" => FieldLockAction::Include,
        "Exclude" => FieldLockAction::Exclude,
        _ => return None,
    };
    let fields = util::array(doc, dict, "Fields")
        .unwrap_or_default()
        .iter()
        .filter_map(|i| util::text_of(doc, i))
        .collect();
    Some(FieldLock { action, fields })
}

/// The signatures a field's /V or the catalog's /Perms /DocMDP still points to; a cleared one stays in the bytes but its
/// locks and certification no longer apply.
pub fn attached(doc: &mut Document) -> Vec<Found> {
    let form = Form::read(doc);
    let mut numbers: std::collections::HashSet<u32> = form
        .fields
        .iter()
        .filter_map(|f| match f.dict.get("V") {
            Some(Object::Ref(r)) => Some(r.number),
            _ => None,
        })
        .collect();
    if let Some(catalog) = doc.catalog().and_then(|c| c.as_dict().cloned())
        && let Some(perms) = util::dict(doc, &catalog, "Perms")
        && let Some(Object::Ref(r)) = perms.get("DocMDP")
    {
        numbers.insert(r.number);
    }
    scan::find_signatures(doc.source())
        .into_iter()
        .filter(|f| numbers.contains(&f.number))
        .collect()
}

/// The /FieldMDP locks of the signatures the file still holds.
pub fn field_locks(doc: &mut Document) -> Vec<FieldLock> {
    let mut locks = Vec::new();
    for found in attached(doc) {
        for item in util::array(doc, &found.dict, "Reference").unwrap_or_default() {
            let Some(r) = util::resolve_dict(doc, &item) else {
                continue;
            };
            if util::name(doc, &r, "TransformMethod").as_deref() != Some("FieldMDP") {
                continue;
            }
            if let Some(parameters) = util::dict(doc, &r, "TransformParams")
                && let Some(lock) = read_lock(doc, &parameters)
            {
                locks.push(lock);
            }
        }
    }
    locks
}

/// Whether an earlier signature locked the field of this name: filling it in would break that signature.
pub fn is_field_locked(doc: &mut Document, name: &str) -> bool {
    field_locks(doc).iter().any(|l| l.covers(name))
}

/// Whether a certification forbids every change (/DocMDP level 1).
pub fn is_closed_by_certification(doc: &mut Document) -> bool {
    doc_mdp_level(doc, 0).0 == 1
}

/// Whether a field is a signature field.
pub fn is_signature_field(kind: FieldKind) -> bool {
    kind == FieldKind::Signature
}
