//! Judges what the updates after a signature changed. The gate has already shown that the bytes are exact; here each object an
//! update lists is compared with its signed copy and judged by what the signed revision used it for (the jobs). An object
//! with more than one job, a new object nothing allowed reaches, a freed object something still names, a changed
//! generation: none of these is allowed. What the rules do not name is not allowed.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use std::collections::{HashMap, HashSet};

use lazy_pdf_annots::util;
use lazy_pdf_syntax::{Dict, Document, Entry, EntryKind, Object, Ref};

use crate::gate::{self, Listing};
use crate::jobs::{FieldNode, Job, JobKind, Jobs};
use crate::types::{Change, ChangeKind, ChangeReport, FieldLockAction};

const MAX_DEPTH: usize = 32;

/// What a comment may say, show and where it sits (12.5.2, 12.5.6), and no action, destination, layer or tag; it may not
/// become another kind of annotation.
const COMMENT_KEYS: [&str; 56] = [
    "Type",
    "Contents",
    "M",
    "NM",
    "C",
    "CA",
    "F",
    "Rect",
    "Border",
    "BS",
    "BE",
    "RD",
    "T",
    "Subj",
    "RC",
    "CreationDate",
    "IC",
    "QuadPoints",
    "L",
    "LE",
    "LL",
    "LLE",
    "LLO",
    "CP",
    "Cap",
    "CO",
    "Measure",
    "CL",
    "IT",
    "Name",
    "Open",
    "State",
    "StateModel",
    "Vertices",
    "InkList",
    "DA",
    "DS",
    "Q",
    "Popup",
    "Parent",
    "IRT",
    "RT",
    "P",
    "AP",
    "AS",
    "Sy",
    "RO",
    "OverlayText",
    "Repeat",
    "Subtype",
    "BM",
    "Lang",
    "Mask",
    "OC",
    "ExData",
    "SM",
];

fn unreadable() -> ChangeReport {
    ChangeReport {
        changes: vec![Change {
            kind: ChangeKind::Unreadable,
            object: 0,
            page: -1,
            field: None,
            allowed: false,
        }],
        revisions_after: 0,
    }
}

/// The changes from `before`, the file cut at the end of the signed bytes, to `after`, judged at `level`: 0 for a file
/// that is not certified, else the /DocMDP permission 1 to 3. `signatures` are the offsets of the signature objects in the
/// file whose byte range is sound: only those make a new signature field real. Bytes that cannot all be placed exactly are
/// one change that is not allowed.
pub fn compare(
    before: &mut Document,
    after: &mut Document,
    level: i64,
    signatures: &HashSet<usize>,
) -> ChangeReport {
    let Some(listing) = gate::check(before, after) else {
        return unreadable();
    };
    let jobs_a = Jobs::new(before);
    let jobs_b = Jobs::new(after);
    // Jobs the walk did not reach are jobs nothing will judge.
    if !jobs_a.complete || !jobs_b.complete {
        return unreadable();
    }
    let repairs_before: HashSet<String> = before.repairs().iter().cloned().collect();
    let mut d = Detector {
        a: before,
        b: after,
        level,
        signatures,
        jobs_a,
        jobs_b,
        changes: Vec::new(),
        locks: Vec::new(),
        references: None,
        signed_references: None,
        lock_names: None,
        da_names: None,
        read_only_any: None,
    };
    d.read_locks();
    d.run(&listing);
    // The documents repair as objects are read; a repair the signed revision did not need means a table was not trusted.
    if d.b.repairs().iter().any(|r| !repairs_before.contains(r)) {
        d.report(ChangeKind::Unreadable, 0, -1, None, Some(false));
    }
    ChangeReport {
        changes: d.changes,
        revisions_after: 0,
    }
}

struct Detector<'a> {
    a: &'a mut Document,
    b: &'a mut Document,
    level: i64,
    signatures: &'a HashSet<usize>,
    jobs_a: Jobs,
    jobs_b: Jobs,
    changes: Vec<Change>,
    locks: Vec<(FieldLockAction, HashSet<String>)>,
    references: Option<HashMap<u32, usize>>,
    signed_references: Option<HashMap<u32, usize>>,
    lock_names: Option<HashMap<u32, Option<HashSet<String>>>>,
    da_names: Option<HashSet<String>>,
    read_only_any: Option<bool>,
}

// ---- text of objects, to compare them as a reader would read them ----

fn text(value: Option<&Object>) -> String {
    let mut out = String::new();
    write(value, &mut out);
    out
}

fn write(value: Option<&Object>, out: &mut String) {
    match value {
        Some(Object::Dict(d)) => {
            out.push_str("<<");
            for (key, item) in d.entries() {
                out.push('/');
                out.push_str(&String::from_utf8_lossy(&key.0));
                out.push(' ');
                write(Some(item), out);
                out.push(' ');
            }
            out.push_str(">>");
        }
        Some(Object::Array(items)) => {
            out.push('[');
            for item in items {
                write(Some(item), out);
                out.push(' ');
            }
            out.push(']');
        }
        Some(other) => out.push_str(&other.to_string()),
        None => out.push_str("null"),
    }
}

// Compared with every entry of a repeated key, which a lookup leaves out but another parser may read.
fn values(d: &Dict, key: &str) -> String {
    d.entries()
        .iter()
        .filter(|(k, _)| k.is(key))
        .map(|(_, v)| text(Some(v)))
        .collect::<Vec<_>>()
        .join(" ")
}

fn equal(a: &Dict, b: &Dict, key: &str) -> bool {
    values(a, key) == values(b, key)
}

fn keys(a: &Dict, b: &Dict) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (k, _) in a.entries().iter().chain(b.entries()) {
        let k = k.text();
        if !out.contains(&k) {
            out.push(k);
        }
    }
    out
}

fn is_listed(entry: Option<Entry>) -> bool {
    entry.is_some_and(|e| matches!(e.kind, EntryKind::InUse | EntryKind::Compressed))
}

fn page_of(jobs: &[Job]) -> i64 {
    jobs.iter().map(|j| j.page).find(|p| *p >= 0).unwrap_or(-1)
}

fn only_kind(jobs: &[Job]) -> Option<JobKind> {
    let mut kinds: Vec<JobKind> = Vec::new();
    for j in jobs {
        if !kinds.contains(&j.kind) {
            kinds.push(j.kind);
        }
    }
    if kinds.len() == 1 {
        Some(kinds[0])
    } else {
        None
    }
}

fn resolve_array(doc: &mut Document, value: Option<&Object>) -> Vec<Object> {
    value
        .and_then(|v| util::resolved(doc, v))
        .and_then(|o| o.as_array().map(<[Object]>::to_vec))
        .unwrap_or_default()
}

fn resolve_dict(doc: &mut Document, value: Option<&Object>) -> Option<Dict> {
    value.and_then(|v| util::resolve_dict(doc, v))
}

impl Detector<'_> {
    fn permits(&self, kind: ChangeKind) -> bool {
        match kind {
            ChangeKind::ValidationData => true,
            ChangeKind::Signature => self.level != 1,
            ChangeKind::FormFill => self.level >= 2,
            ChangeKind::Comment => self.level == 3,
            ChangeKind::Metadata => self.level >= 2,
            _ => false,
        }
    }

    fn report(
        &mut self,
        kind: ChangeKind,
        number: u32,
        page: i64,
        field: Option<String>,
        allowed: Option<bool>,
    ) {
        let allowed = allowed.unwrap_or_else(|| self.permits(kind));
        self.changes.push(Change {
            kind,
            object: number,
            page,
            field,
            allowed,
        });
    }

    fn note(&mut self, kind: ChangeKind, number: u32) {
        self.report(kind, number, -1, None, None);
    }

    fn deny(&mut self, kind: ChangeKind, number: u32, page: i64, field: Option<String>) {
        self.report(kind, number, page, field, Some(false));
    }

    fn run(&mut self, listing: &Listing) {
        for &n in &listing.touched {
            let before = self.a.entry(n);
            let after = self.b.entry(n);
            // A cross-reference or object stream an update writes is only plumbing while nothing refers to it: its bytes are
            // not an object then, and its members are judged one by one. A number the signed revision named is judged as any.
            if listing.plumbing.contains(&n)
                && !is_listed(before)
                && !self.references().contains_key(&n)
            {
                continue;
            }
            if is_listed(before) && is_listed(after) {
                if before.map(|e| e.generation) != after.map(|e| e.generation) {
                    let jobs = self.jobs_a.of(n);
                    self.denied(n, &jobs);
                } else if let (Some(x), Some(y)) = (self.a.get(n), self.b.get(n))
                    && !self.same(&x, &y)
                {
                    self.modified(n, &x, &y);
                }
            } else if is_listed(after) {
                self.added(n);
            } else if is_listed(before) {
                self.removed(n);
            } else if listing.defined.contains(&n) && self.references().contains_key(&n) {
                // Given an object and freed again, the reference that was dangling in the signed revision is still there for a scanning viewer to fill.
                let jobs = self.jobs_b.of(n);
                self.denied(n, &jobs);
            }
        }
    }

    fn same(&mut self, x: &Object, y: &Object) -> bool {
        match (x, y) {
            (Object::Stream(sa), Object::Stream(sb)) => {
                text(Some(&Object::Dict(sa.dict.clone())))
                    == text(Some(&Object::Dict(sb.dict.clone())))
                    && self.a.raw_data(sa) == self.b.raw_data(sb)
            }
            _ => {
                std::mem::discriminant(x) == std::mem::discriminant(y)
                    && text(Some(x)) == text(Some(y))
            }
        }
    }

    fn denied(&mut self, n: u32, jobs: &[Job]) {
        let has = |k: JobKind| jobs.iter().any(|j| j.kind == k);
        let kind = if has(JobKind::Content) {
            ChangeKind::PageContent
        } else if [JobKind::Page, JobKind::PageTree, JobKind::Catalog]
            .iter()
            .any(|k| has(*k))
        {
            ChangeKind::PageStructure
        } else if [
            JobKind::Form,
            JobKind::FieldList,
            JobKind::Field,
            JobKind::Defaults,
        ]
        .iter()
        .any(|k| has(*k))
        {
            ChangeKind::Form
        } else {
            ChangeKind::Other
        };
        self.deny(kind, n, page_of(jobs), None);
    }

    fn modified(&mut self, n: u32, before: &Object, after: &Object) {
        let mut jobs = self.jobs_a.of(n);
        for j in self.jobs_b.of(n) {
            if !jobs.contains(&j) {
                jobs.push(j);
            }
        }
        let owners: HashSet<i64> = jobs.iter().map(|j| j.owner).collect();
        let kind = match only_kind(&jobs) {
            Some(k)
                if !(matches!(k, JobKind::Field | JobKind::Dss | JobKind::Defaults)
                    && owners.len() > 1) =>
            {
                k
            }
            _ => return self.denied(n, &jobs),
        };
        let page = page_of(&jobs);
        let (a, b) = (before.as_dict().cloned(), after.as_dict().cloned());
        match kind {
            JobKind::Catalog if a.is_some() && b.is_some() => {
                self.catalog(n, &a.unwrap_or_default(), &b.unwrap_or_default())
            }
            JobKind::Form if a.is_some() && b.is_some() => {
                self.acro_form(n, &a.unwrap_or_default(), &b.unwrap_or_default())
            }
            JobKind::Page if a.is_some() && b.is_some() => {
                self.page(n, page, &a.unwrap_or_default(), &b.unwrap_or_default())
            }
            JobKind::Field if a.is_some() && b.is_some() => {
                let node = self.jobs_a.fields.get(&(jobs[0].owner as u32)).cloned();
                self.field(n, node, &a.unwrap_or_default(), &b.unwrap_or_default());
            }
            JobKind::Comment if a.is_some() && b.is_some() => {
                self.comment(n, page, &a.unwrap_or_default(), &b.unwrap_or_default())
            }
            JobKind::FieldList => match (before, after) {
                (Object::Array(x), Object::Array(y)) => self.fields_diff(x, y),
                _ => self.denied(n, &jobs),
            },
            JobKind::AnnotList => match (before, after) {
                (Object::Array(x), Object::Array(y)) => self.annots_diff(x, y, page),
                _ => self.denied(n, &jobs),
            },
            JobKind::Appearance | JobKind::Value => {
                let mut seen = HashSet::new();
                for job in jobs.iter().filter(|j| seen.insert(j.owner)) {
                    self.part(n, *job, false);
                }
            }
            JobKind::Info => match (before, after) {
                (Object::Stream(sa), Object::Stream(sb)) => self.packet(n, sa, sb),
                _ => self.information(n, a.as_ref(), b.as_ref()),
            },
            JobKind::Defaults => {
                let grew = match (&a, &b) {
                    (Some(x), Some(y)) => self.grew(x, y, jobs[0].owner),
                    _ => false,
                };
                let allowed = self.defaults_allowed(grew);
                self.report(ChangeKind::FormFill, n, -1, None, Some(allowed));
            }
            JobKind::Dss => self.validation(n, jobs[0].owner, before, after),
            _ => self.denied(n, &jobs),
        }
    }

    // A new object is allowed only for the use the update gives it, and only where that use may be added.
    fn added(&mut self, n: u32) {
        let jobs = self.jobs_b.of(n);
        // A font the form's defaults gain is the one its new appearance draws with. A new object changes how a signed one
        // draws only through a changed object that names it, which is judged on its own, unless the signed revision named
        // a number nothing was at.
        if jobs.iter().any(|j| j.kind == JobKind::Defaults)
            && jobs
                .iter()
                .all(|j| matches!(j.kind, JobKind::Defaults | JobKind::Appearance))
        {
            let grew = !self.signed_references().contains_key(&n);
            let allowed = self.defaults_allowed(grew);
            self.report(ChangeKind::FormFill, n, -1, None, Some(allowed));
            let mut seen = HashSet::new();
            for job in jobs
                .iter()
                .filter(|j| j.kind == JobKind::Appearance && seen.insert(j.owner))
            {
                self.part(n, *job, true);
            }
            return;
        }
        let Some(kind) = only_kind(&jobs) else {
            return self.denied(n, &jobs);
        };
        let page = page_of(&jobs);
        match kind {
            JobKind::Comment => self.added_comment(n, page),
            JobKind::Field => self.added_field(n, page),
            JobKind::Appearance | JobKind::Value => {
                let mut seen = HashSet::new();
                for job in jobs.iter().filter(|j| seen.insert(j.owner)) {
                    self.part(n, *job, true);
                }
            }
            JobKind::Info => {
                let value = self.b.get(n);
                match value.as_deref() {
                    Some(Object::Dict(d)) => self.information(n, Some(&Dict::new()), Some(d)),
                    _ => self.information(n, Some(&Dict::new()), None),
                }
            }
            JobKind::Dss => self.note(ChangeKind::ValidationData, n),
            JobKind::AnnotList => {
                if let Some(Object::Array(items)) = self.b.get(n).as_deref() {
                    self.annots_diff(&[], items, page);
                } else {
                    self.denied(n, &jobs);
                }
            }
            JobKind::FieldList => {
                if let Some(Object::Array(items)) = self.b.get(n).as_deref() {
                    self.fields_diff(&[], items);
                } else {
                    self.denied(n, &jobs);
                }
            }
            JobKind::Form => {
                if let Some(Object::Dict(form)) = self.b.get(n).as_deref().cloned() {
                    self.acro_form(n, &Dict::new(), &form);
                } else {
                    self.denied(n, &jobs);
                }
            }
            _ => self.denied(n, &jobs),
        }
    }

    fn removed(&mut self, n: u32) {
        let jobs = self.jobs_a.of(n);
        // A name that is still written down somewhere would read as nothing there.
        let Some(kind) = only_kind(&jobs).filter(|_| !self.references().contains_key(&n)) else {
            return self.denied(n, &jobs);
        };
        match kind {
            JobKind::Comment | JobKind::AnnotList => {
                let p = page_of(&jobs);
                self.report(ChangeKind::Comment, n, p, None, None);
            }
            JobKind::Appearance if jobs.iter().all(|j| j.owner == 0) => {
                let p = page_of(&jobs);
                self.report(ChangeKind::Comment, n, p, None, None);
            }
            JobKind::Info => self.note(ChangeKind::Metadata, n),
            JobKind::Dss => self.note(ChangeKind::ValidationData, n),
            _ => self.denied(n, &jobs),
        }
    }

    // How often each number is written as a reference anywhere in the file as it is, in objects nothing reaches too.
    fn references(&mut self) -> &HashMap<u32, usize> {
        if self.references.is_none() {
            self.references = Some(count_references(self.b));
        }
        self.references.as_ref().expect("filled above")
    }

    fn signed_references(&mut self) -> &HashMap<u32, usize> {
        if self.signed_references.is_none() {
            self.signed_references = Some(count_references(self.a));
        }
        self.signed_references.as_ref().expect("filled above")
    }

    // ---- what each kind of object may change into (ISO 32000-1 12.8.2.2 and 12.7.4.5) ----

    fn catalog(&mut self, n: u32, a: &Dict, b: &Dict) {
        for key in keys(a, b) {
            if equal(a, b, &key) {
                continue;
            }
            match key.as_str() {
                "DSS" | "Extensions" | "Version" => self.note(ChangeKind::ValidationData, n),
                "AcroForm" => self.catalog_form(n, a.get("AcroForm"), b.get("AcroForm")),
                "Metadata" => self.note(ChangeKind::Metadata, n),
                "Perms" => self.deny(ChangeKind::Signature, n, -1, None),
                _ => self.deny(ChangeKind::PageStructure, n, -1, None),
            }
        }
    }

    // The same indirect object is compared when it comes up on its own; another generation reads as nothing.
    fn catalog_form(&mut self, n: u32, before: Option<&Object>, after: Option<&Object>) {
        if let (Some(Object::Ref(r1)), Some(Object::Ref(r2))) = (before, after)
            && r1.number == r2.number
        {
            return self.deny(ChangeKind::Form, n, -1, None);
        }
        let a = match before {
            None => Some(Dict::new()),
            Some(v) => resolve_dict(self.a, Some(v)),
        };
        let b = resolve_dict(self.b, after);
        match (a, b) {
            (Some(a), Some(b)) => self.acro_form(n, &a, &b),
            _ => self.deny(ChangeKind::Form, n, -1, None),
        }
    }

    fn acro_form(&mut self, n: u32, a: &Dict, b: &Dict) {
        for key in keys(a, b) {
            if equal(a, b, &key) {
                continue;
            }
            match key.as_str() {
                "Fields" if matches!((a.get("Fields"), b.get("Fields")), (Some(Object::Ref(x)), Some(Object::Ref(y))) if x.number == y.number) => {
                    self.deny(ChangeKind::Form, n, -1, None)
                }
                "Fields" => {
                    let x = resolve_array(self.a, a.get("Fields"));
                    let y = resolve_array(self.b, b.get("Fields"));
                    self.fields_diff(&x, &y);
                }
                "SigFlags" => self.report(ChangeKind::Signature, n, -1, None, Some(true)),
                "DR" => {
                    let grew = self.grown(a.get("DR"), b.get("DR"), 0);
                    let allowed = self.defaults_allowed(grew);
                    self.report(ChangeKind::FormFill, n, -1, None, Some(allowed));
                }
                "NeedAppearances" | "DA" | "Q" => {
                    let allowed = self.defaults_allowed(false);
                    self.report(ChangeKind::FormFill, n, -1, None, Some(allowed));
                }
                _ => self.deny(ChangeKind::Form, n, -1, None),
            }
        }
    }

    fn page(&mut self, n: u32, index: i64, a: &Dict, b: &Dict) {
        for key in keys(a, b) {
            if equal(a, b, &key) {
                continue;
            }
            if key != "Annots" {
                let kind = if matches!(key.as_str(), "Contents" | "Resources") {
                    ChangeKind::PageContent
                } else {
                    ChangeKind::PageStructure
                };
                self.deny(kind, n, index, None);
                continue;
            }
            let (x, y) = (a.get("Annots"), b.get("Annots"));
            let same_ref = matches!((x, y), (Some(Object::Ref(p)), Some(Object::Ref(q))) if p.number == q.number);
            let simple = |v: Option<&Object>| {
                matches!(v, None | Some(Object::Ref(_)) | Some(Object::Array(_)))
            };
            if same_ref || !simple(x) || !simple(y) {
                self.deny(ChangeKind::PageStructure, n, index, None);
            } else {
                let (x, y) = (resolve_array(self.a, x), resolve_array(self.b, y));
                self.annots_diff(&x, &y, index);
            }
        }
    }

    fn comment(&mut self, n: u32, page: i64, a: &Dict, b: &Dict) {
        for key in keys(a, b) {
            if !equal(a, b, &key) {
                let allowed =
                    COMMENT_KEYS.contains(&key.as_str()) && self.permits(ChangeKind::Comment);
                self.report(ChangeKind::Comment, n, page, None, Some(allowed));
            }
        }
    }

    fn added_comment(&mut self, n: u32, page: i64) {
        let comment = is_comment(self.b.get(n).as_deref());
        let allowed = comment && self.permits(ChangeKind::Comment);
        self.report(ChangeKind::Comment, n, page, None, Some(allowed));
    }

    // The dates and producer a tool rewrites whenever it saves are not what the signer read, so they pass at every level.
    fn information(&mut self, n: u32, a: Option<&Dict>, b: Option<&Dict>) {
        let stamp = matches!((a, b), (Some(x), Some(y)) if keys(x, y).iter().all(|k| equal(x, y, k) || k == "ModDate" || k == "Producer"));
        let allowed = stamp || self.permits(ChangeKind::Metadata);
        self.report(ChangeKind::Metadata, n, -1, None, Some(allowed));
    }

    // The same dates and producer in the XMP packet, which a tool that rewrites them in the information rewrites here too.
    fn packet(&mut self, n: u32, a: &lazy_pdf_syntax::Stream, b: &lazy_pdf_syntax::Stream) {
        let dicts_equal = keys(&a.dict, &b.dict).iter().all(|k| {
            matches!(k.as_str(), "Length" | "Filter" | "DecodeParms") || equal(&a.dict, &b.dict, k)
        });
        let (x, y) = (
            self.a.stream_data(a).unwrap_or_default(),
            self.b.stream_data(b).unwrap_or_default(),
        );
        let stamp = dicts_equal
            && strip_stamps(&lazy_pdf_syntax::latin1(&x))
                == strip_stamps(&lazy_pdf_syntax::latin1(&y));
        let allowed = stamp || self.permits(ChangeKind::Metadata);
        self.report(ChangeKind::Metadata, n, -1, None, Some(allowed));
    }

    // Validation data only grows into the shapes ETSI EN 319 142-1 5.4 gives it: /DSS and /VRI with the entries named, lists and streams of data.
    fn validation(&mut self, n: u32, depth: i64, before: &Object, after: &Object) {
        if let (Object::Dict(a), Object::Dict(b)) = (before, after)
            && depth < 3
        {
            for key in keys(a, b) {
                let known = match depth {
                    0 => matches!(key.as_str(), "Type" | "VRI" | "Certs" | "OCSPs" | "CRLs"),
                    1 => key.len() == 40 && key.bytes().all(|c| c.is_ascii_hexdigit()),
                    _ => matches!(key.as_str(), "Type" | "Cert" | "OCSP" | "CRL" | "TU" | "TS"),
                };
                if !equal(a, b, &key) {
                    self.report(
                        if known {
                            ChangeKind::ValidationData
                        } else {
                            ChangeKind::Other
                        },
                        n,
                        -1,
                        None,
                        Some(known),
                    );
                }
            }
        } else if depth < 3 {
            self.deny(ChangeKind::Other, n, -1, None);
        } else {
            self.note(ChangeKind::ValidationData, n);
        }
    }

    fn fields_diff(&mut self, before: &[Object], after: &[Object]) {
        let old: HashSet<Ref> = before.iter().filter_map(as_ref).collect();
        let kept: HashSet<Ref> = after.iter().filter_map(as_ref).collect();
        for r in before
            .iter()
            .filter_map(as_ref)
            .filter(|r| !kept.contains(r))
        {
            let name = self.jobs_a.fields.get(&r.number).map(|f| f.name.clone());
            self.deny(ChangeKind::Form, r.number, -1, name);
        }
        // A field the update makes is judged as a new object; one that was there already cannot be listed again.
        for r in after.iter().filter_map(as_ref).filter(|r| !old.contains(r)) {
            if is_listed(self.a.entry(r.number)) {
                self.deny(ChangeKind::Form, r.number, -1, None);
            }
        }
        if direct_changed(before, after) || reordered(before, after) {
            self.deny(ChangeKind::Form, 0, -1, None);
        }
    }

    fn annots_diff(&mut self, before: &[Object], after: &[Object], page: i64) {
        let old: HashSet<Ref> = before.iter().filter_map(as_ref).collect();
        let kept: HashSet<Ref> = after.iter().filter_map(as_ref).collect();
        for r in before
            .iter()
            .filter_map(as_ref)
            .filter(|r| !kept.contains(r))
        {
            let widget = is_widget(self.a, r);
            let allowed = !widget && self.permits(ChangeKind::Comment);
            self.report(
                if widget {
                    ChangeKind::Form
                } else {
                    ChangeKind::Comment
                },
                r.number,
                page,
                None,
                Some(allowed),
            );
        }
        for r in after.iter().filter_map(as_ref).filter(|r| !old.contains(r)) {
            if is_listed(self.a.entry(r.number)) {
                let placed = self.placing(r.number);
                self.report(
                    if placed {
                        ChangeKind::Signature
                    } else {
                        ChangeKind::Form
                    },
                    r.number,
                    page,
                    None,
                    Some(placed),
                );
            }
        }
        // A direct entry has no identity, so one that differs is a removed annotation and a new one, judged as an indirect one is.
        for item in unmatched(before, after) {
            self.direct_annotation(&item, page, false, true);
        }
        for item in unmatched(after, before) {
            self.direct_annotation(&item, page, true, false);
        }
        let widgets = before.iter().chain(after).any(|i| matches!(i, Object::Dict(d) if matches!(d.get("Subtype"), Some(Object::Name(n)) if n.is("Widget"))));
        if reordered(before, after) {
            let allowed = !widgets && self.permits(ChangeKind::Comment);
            self.report(
                if widgets {
                    ChangeKind::Form
                } else {
                    ChangeKind::Comment
                },
                0,
                page,
                None,
                Some(allowed),
            );
        }
    }

    fn direct_annotation(&mut self, item: &Object, page: i64, added: bool, _was: bool) {
        let widget = matches!(item, Object::Dict(d) if matches!(d.get("Subtype"), Some(Object::Name(n)) if n.is("Widget")));
        let known = !added || is_comment(Some(item));
        let allowed = !widget && known && self.permits(ChangeKind::Comment);
        self.report(
            if widget {
                ChangeKind::Form
            } else {
                ChangeKind::Comment
            },
            0,
            page,
            None,
            Some(allowed),
        );
    }

    // An unsigned signature field with no widget, listed on a page by the update that signs it.
    fn placing(&mut self, number: u32) -> bool {
        let Some(node) = self.jobs_a.fields.get(&number).cloned() else {
            return false;
        };
        if !node.is_signature || node.has_value {
            return false;
        }
        let was = self.a.get(number).and_then(|o| o.as_dict().cloned());
        let now = self.b.get(number).and_then(|o| o.as_dict().cloned());
        match (was, now) {
            (Some(was), Some(now)) => {
                !matches!(was.get("Subtype"), Some(Object::Name(n)) if n.is("Widget"))
                    && self.signature_added(Some(&now))
                    && !self.is_locked(&node)
            }
            _ => false,
        }
    }

    // ---- fields: what filling one changes, which fields an earlier signature locked, and when a new signature field is real ----

    fn field(&mut self, n: u32, node: Option<FieldNode>, a: &Dict, b: &Dict) {
        let Some(node) = node else {
            return self.deny(ChangeKind::Form, n, -1, None);
        };
        let name = Some(node.name.clone());
        for key in keys(a, b) {
            if equal(a, b, &key) {
                continue;
            }
            let key = key.as_str();
            if key == "V" && node.is_signature {
                let allowed =
                    !node.has_value && self.signature_added(Some(b)) && !self.is_locked(&node);
                self.report(ChangeKind::Signature, n, -1, name.clone(), Some(allowed));
            } else if matches!(key, "Type" | "Subtype" | "Rect" | "F" | "P")
                && node.is_signature
                && !node.has_value
            {
                let allowed =
                    placed(a, b, key) && self.signature_added(Some(b)) && !self.is_locked(&node);
                self.report(ChangeKind::Signature, n, -1, name.clone(), Some(allowed));
            } else if matches!(key, "AP" | "AS") {
                self.field_change(n, &node, !node.has_value || !node.is_signature);
            } else if matches!(key, "V" | "M" | "I")
                || (matches!(key, "DA" | "TI" | "RV") && !node.is_signature)
            {
                self.field_change(n, &node, true);
            } else if key != "Lock" || !node.is_signature || node.has_value {
                self.report(ChangeKind::Form, n, -1, name.clone(), Some(false));
            }
        }
    }

    // The appearance or value object of a field, or of a comment.
    fn part(&mut self, n: u32, job: Job, added: bool) {
        if job.kind == JobKind::Appearance && job.owner == 0 {
            return self.report(ChangeKind::Comment, n, job.page, None, None);
        }
        let owner = u32::try_from(job.owner).unwrap_or(0);
        if let Some(node) = self.jobs_a.fields.get(&owner).cloned() {
            self.field_change(n, &node, !node.has_value || !node.is_signature);
        } else if added
            && let Some(fresh) = self.jobs_b.fields.get(&owner).cloned()
            && !is_listed(self.a.entry(owner))
        {
            let field = self.b.get(owner).and_then(|o| o.as_dict().cloned());
            let allowed = fresh.is_signature && self.signature_added(field.as_ref());
            self.report(
                ChangeKind::Signature,
                n,
                job.page,
                Some(fresh.name),
                Some(allowed),
            );
        } else {
            self.report(ChangeKind::Form, n, job.page, None, Some(false));
        }
    }

    fn added_field(&mut self, n: u32, page: i64) {
        let field = self.b.get(n).and_then(|o| o.as_dict().cloned());
        let signature = self.is_signature_field(field.as_ref());
        let name = field.as_ref().and_then(|f| util::text(self.b, f, "T"));
        let allowed = signature && self.signature_added(field.as_ref());
        self.report(
            if signature {
                ChangeKind::Signature
            } else {
                ChangeKind::Form
            },
            n,
            page,
            name,
            Some(allowed),
        );
    }

    fn field_change(&mut self, n: u32, node: &FieldNode, filling: bool) {
        let name = Some(node.name.clone());
        if node.is_signature {
            let field = self.b.get(node.number).and_then(|o| o.as_dict().cloned());
            let allowed = filling && self.signature_added(field.as_ref());
            return self.report(ChangeKind::Signature, n, -1, name, Some(allowed));
        }
        let allowed = filling
            && self.permits(ChangeKind::FormFill)
            && !self.is_locked(node)
            && !self.read_only(node)
            && !self.pushbutton(node);
        self.report(ChangeKind::FormFill, n, -1, name, Some(allowed));
    }

    // The nearest dictionary of the field or its /Parent chain that has the key (12.7.3.1), as the signed revision has it.
    fn holder(&mut self, node: &FieldNode, key: &str) -> Option<Dict> {
        let mut field = self.a.get(node.number).and_then(|o| o.as_dict().cloned());
        for _ in 0..MAX_DEPTH {
            let f = field?;
            if f.contains_key(key) {
                return Some(f);
            }
            field = util::dict(self.a, &f, "Parent");
        }
        None
    }

    // A field no honest fill changes (bit 1 of /Ff).
    fn read_only(&mut self, node: &FieldNode) -> bool {
        match self.holder(node, "Ff") {
            Some(h) => util::integer(self.a, &h, "Ff").is_none_or(|f| f & 1 != 0),
            None => false,
        }
    }

    // A pushbutton has no value to fill (12.7.4.2.2, bit 17 of /Ff): what it draws is fixed.
    fn pushbutton(&mut self, node: &FieldNode) -> bool {
        let is_button = self
            .holder(node, "FT")
            .is_some_and(|h| util::name(self.a, &h, "FT").as_deref() == Some("Btn"));
        if !is_button {
            return false;
        }
        match self.holder(node, "Ff") {
            Some(h) => util::integer(self.a, &h, "Ff").is_some_and(|f| f & (1 << 16) != 0),
            None => false,
        }
    }

    // A lock or a read-only field holds how a field is drawn as well as what it says, and a viewer that rebuilds
    // appearances (12.7.2) draws it from the form's defaults.
    fn guarded(&mut self) -> bool {
        if !self.locks.is_empty() {
            return true;
        }
        if let Some(v) = self.read_only_any {
            return v;
        }
        let nodes: Vec<FieldNode> = self.jobs_a.fields.values().cloned().collect();
        let any = nodes.iter().any(|n| self.read_only(n));
        self.read_only_any = Some(any);
        any
    }

    // Defaults change only for a form nothing guards, or by gaining a font no signed field names in its /DA: that cannot change how one draws.
    fn defaults_allowed(&mut self, grew: bool) -> bool {
        self.permits(ChangeKind::FormFill) && (!self.guarded() || grew)
    }

    fn grew(&mut self, a: &Dict, b: &Dict, depth: i64) -> bool {
        for key in keys(a, b) {
            if equal(a, b, &key) {
                continue;
            }
            let grown = match depth {
                0 => key == "Font" && self.grown(a.get("Font"), b.get("Font"), 1),
                1 => !a.contains_key(&key) && !self.da_names().contains(&key),
                _ => false,
            };
            if !grown {
                return false;
            }
        }
        true
    }

    fn grown(&mut self, before: Option<&Object>, after: Option<&Object>, depth: i64) -> bool {
        let a = match before {
            None => Some(Dict::new()),
            Some(v) => resolve_dict(self.a, Some(v)),
        };
        let b = resolve_dict(self.b, after);
        match (a, b) {
            (Some(a), Some(b)) => self.grew(&a, &b, depth),
            _ => false,
        }
    }

    // The font names the default appearance strings of the signed revision use, fields and form alike.
    fn da_names(&mut self) -> &HashSet<String> {
        if self.da_names.is_none() {
            let mut names = HashSet::new();
            for number in self.a.object_numbers() {
                let Some(object) = self.a.get(number) else {
                    continue;
                };
                let mut pending: Vec<Object> = vec![(*object).clone()];
                while let Some(value) = pending.pop() {
                    match value {
                        Object::Array(items) => pending.extend(items),
                        Object::Dict(d) => {
                            if let Some(Object::String(s)) = d.get("DA") {
                                names.extend(font_names(&lazy_pdf_annots::pdf_text::decode(
                                    &s.bytes,
                                )));
                            }
                            pending.extend(d.entries().iter().map(|(_, v)| v.clone()));
                        }
                        Object::Stream(s) => pending.push(Object::Dict(s.dict)),
                        _ => {}
                    }
                }
            }
            self.da_names = Some(names);
        }
        self.da_names.as_ref().expect("filled above")
    }

    fn is_signature_field(&mut self, field: Option<&Dict>) -> bool {
        let mut field = field.cloned();
        for _ in 0..MAX_DEPTH {
            let Some(f) = field else {
                return false;
            };
            if let Some(t) = util::name(self.b, &f, "FT") {
                return t == "Sig";
            }
            field = util::dict(self.b, &f, "Parent");
        }
        false
    }

    // The value of a field, which a kid widget may leave to its parent.
    fn value_of(&mut self, field: Option<&Dict>) -> Option<Object> {
        let mut field = field.cloned();
        for _ in 0..MAX_DEPTH {
            let f = field?;
            if let Some(v) = f.get("V") {
                return Some(v.clone());
            }
            field = util::dict(self.b, &f, "Parent");
        }
        None
    }

    // A signature is only there when its dictionary is an object of the file with a byte range that closes at a revision; a
    // field that holds anything else is a drawing, whatever its /Type claims. It has to be written by the update, not one
    // the signed revision already held, and to belong to one field.
    fn is_signature(&mut self, value: Option<&Object>) -> bool {
        let Some(Object::Ref(r)) = value else {
            return false;
        };
        let Some(entry) = self.b.entry(r.number) else {
            return false;
        };
        entry.kind == EntryKind::InUse
            && entry.offset as usize >= self.a.source().len()
            && self.signatures.contains(&(entry.offset as usize))
            && self.references().get(&r.number) == Some(&1)
    }

    fn is_timestamp(&mut self, field: Option<&Dict>) -> bool {
        let v = self.value_of(field);
        match v.as_ref().and_then(|v| util::resolve_dict(self.b, v)) {
            Some(d) => util::name(self.b, &d, "Type").as_deref() == Some("DocTimeStamp"),
            None => false,
        }
    }

    // A signature field that came with a signature and no action: any signature where the level permits signing, and a
    // document time stamp that shows nothing whatever the level, because anyone can have a real time stamp made.
    fn signature_added(&mut self, field: Option<&Dict>) -> bool {
        let v = self.value_of(field);
        if !self.is_signature(v.as_ref()) || !self.quiet(field, false) {
            return false;
        }
        self.permits(ChangeKind::Signature) || (self.is_timestamp(field) && self.quiet(field, true))
    }

    // Neither the field nor its widgets, kids or parents, run an action, and with area set have no area to show. The
    // dictionary itself and every parent over it count whether or not a /Kids array lists them.
    fn quiet(&mut self, field: Option<&Dict>, area: bool) -> bool {
        let mut pending: Vec<Dict> = Vec::new();
        let mut field = field.cloned();
        for _ in 0..MAX_DEPTH {
            let Some(f) = field else {
                break;
            };
            field = util::dict(self.b, &f, "Parent");
            pending.push(f);
        }
        let mut seen = 0usize;
        while let Some(node) = pending.pop() {
            seen += 1;
            if seen > 200_000
                || (area && has_area(&node))
                || node.contains_key("A")
                || node.contains_key("AA")
            {
                return false;
            }
            for kid in util::array(self.b, &node, "Kids").unwrap_or_default() {
                if let Some(child) = util::resolve_dict(self.b, &kid) {
                    pending.push(child);
                }
            }
        }
        true
    }

    // The locks the signed signatures declare (12.7.4.5).
    fn read_locks(&mut self) {
        let nodes: Vec<FieldNode> = self.jobs_a.fields.values().cloned().collect();
        for node in nodes {
            if !node.is_signature || !node.has_value {
                continue;
            }
            let Some(field) = self.a.get(node.number).and_then(|o| o.as_dict().cloned()) else {
                continue;
            };
            let Some(signature) = util::dict(self.a, &field, "V") else {
                continue;
            };
            for item in util::array(self.a, &signature, "Reference").unwrap_or_default() {
                let Some(reference) = util::resolve_dict(self.a, &item) else {
                    continue;
                };
                if util::name(self.a, &reference, "TransformMethod").as_deref() != Some("FieldMDP")
                {
                    continue;
                }
                let Some(parameters) = util::dict(self.a, &reference, "TransformParams") else {
                    continue;
                };
                let action = match util::name(self.a, &parameters, "Action").as_deref() {
                    Some("Include") => FieldLockAction::Include,
                    Some("Exclude") => FieldLockAction::Exclude,
                    _ => FieldLockAction::All,
                };
                let names: HashSet<String> = util::array(self.a, &parameters, "Fields")
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|i| util::text_of(self.a, i))
                    .collect();
                self.locks.push((action, names));
            }
        }
    }

    fn is_locked(&mut self, node: &FieldNode) -> bool {
        if self.locks.is_empty() {
            return false;
        }
        if self.lock_names.is_none() {
            let names = self.lock_names();
            self.lock_names = Some(names);
        }
        let Some(names) = self
            .lock_names
            .as_ref()
            .and_then(|m| m.get(&node.number))
            .cloned()
            .flatten()
        else {
            return true;
        };
        self.locks.iter().any(|(action, list)| match action {
            FieldLockAction::All => true,
            FieldLockAction::Include => names.iter().any(|n| covered(list, n)),
            FieldLockAction::Exclude => names.iter().any(|n| !covered(list, n)),
        })
    }

    // Every name a field goes by: the one the /Kids that lead to it spell and the one a reader qualifies it with up its
    // /Parent chain. A chain that does not end has no names that can be trusted.
    fn lock_names(&mut self) -> HashMap<u32, Option<HashSet<String>>> {
        let nodes: Vec<FieldNode> = self.jobs_a.fields.values().cloned().collect();
        let mut names = HashMap::new();
        for node in nodes {
            let field = self.a.get(node.number).and_then(|o| o.as_dict().cloned());
            match self.qualified(field) {
                Some(q) => names.insert(node.number, Some(HashSet::from([node.name.clone(), q]))),
                None => names.insert(node.number, None),
            };
        }
        names
    }

    fn qualified(&mut self, field: Option<Dict>) -> Option<String> {
        let mut parts = Vec::new();
        let mut field = field;
        let mut i = 0;
        while let Some(f) = field {
            if i > MAX_DEPTH {
                return None;
            }
            i += 1;
            if let Some(part) = util::text(self.a, &f, "T") {
                parts.push(part);
            }
            field = util::dict(self.a, &f, "Parent");
        }
        parts.reverse();
        Some(parts.join("."))
    }
}

// A name that has fields under it covers them too (12.8.2.4).
fn covered(list: &HashSet<String>, name: &str) -> bool {
    list.iter()
        .any(|n| name == n || name.starts_with(&format!("{n}.")))
}

fn as_ref(o: &Object) -> Option<Ref> {
    match o {
        Object::Ref(r) => Some(*r),
        _ => None,
    }
}

fn is_widget(doc: &mut Document, r: Ref) -> bool {
    matches!(doc.get(r.number).as_deref(), Some(Object::Dict(d)) if matches!(d.get("Subtype"), Some(Object::Name(n)) if n.is("Widget")))
}

fn is_comment(value: Option<&Object>) -> bool {
    matches!(value, Some(Object::Dict(d)) if d.entries().iter().all(|(k, _)| COMMENT_KEYS.contains(&k.text().as_str())))
}

// Signing a field that has no widget gives it one: the keys of an annotation (12.5.2, 12.7.4.5). A field that was a widget
// when it was signed is on the page, and where it sits is part of what was signed.
fn placed(a: &Dict, b: &Dict, key: &str) -> bool {
    match key {
        "Type" => {
            !a.contains_key("Type")
                && matches!(b.get("Type"), Some(Object::Name(n)) if n.is("Annot"))
        }
        "Subtype" => {
            !a.contains_key("Subtype")
                && matches!(b.get("Subtype"), Some(Object::Name(n)) if n.is("Widget"))
        }
        _ => !a.contains_key("Subtype"),
    }
}

// Anything but one /Rect of four numbers that make an empty box counts as an area: a reader may take a value that is no
// number as 0 or read the other /Rect.
fn has_area(node: &Dict) -> bool {
    let written = node.entries().iter().filter(|(k, _)| k.is("Rect")).count();
    if written == 0 {
        return false;
    }
    let Some(Object::Array(rect)) = node.get("Rect") else {
        return true;
    };
    if written > 1 || rect.len() != 4 || rect.iter().any(|i| !matches!(i, Object::Number(_))) {
        return true;
    }
    let n: Vec<f64> = rect
        .iter()
        .filter_map(|i| i.as_number().map(|x| x.value()))
        .collect();
    (n[2] - n[0]).abs() > 0.0 && (n[3] - n[1]).abs() > 0.0
}

fn direct_changed(before: &[Object], after: &[Object]) -> bool {
    let direct = |l: &[Object]| {
        l.iter()
            .filter(|i| !matches!(i, Object::Ref(_)))
            .map(|i| text(Some(i)))
            .collect::<Vec<_>>()
    };
    direct(before) != direct(after)
}

// The order of the entries both lists hold, direct ones among them, is the stacking of annotations and the tab order of fields.
fn reordered(before: &[Object], after: &[Object]) -> bool {
    let old: HashSet<String> = before.iter().map(|i| text(Some(i))).collect();
    let kept: HashSet<String> = after.iter().map(|i| text(Some(i))).collect();
    let a: Vec<String> = before
        .iter()
        .map(|i| text(Some(i)))
        .filter(|t| kept.contains(t))
        .collect();
    let b: Vec<String> = after
        .iter()
        .map(|i| text(Some(i)))
        .filter(|t| old.contains(t))
        .collect();
    a != b
}

// The direct entries of the first list that the second does not hold as often.
fn unmatched(list: &[Object], other: &[Object]) -> Vec<Object> {
    let mut rest: Vec<String> = other
        .iter()
        .filter(|i| !matches!(i, Object::Ref(_)))
        .map(|i| text(Some(i)))
        .collect();
    list.iter()
        .filter(|i| !matches!(i, Object::Ref(_)))
        .filter(|i| match rest.iter().position(|t| *t == text(Some(i))) {
            Some(p) => {
                rest.remove(p);
                false
            }
            None => true,
        })
        .cloned()
        .collect()
}

fn count_references(doc: &mut Document) -> HashMap<u32, usize> {
    let mut counts: HashMap<u32, usize> = HashMap::new();
    let count = |value: &Object, counts: &mut HashMap<u32, usize>| {
        let mut pending = vec![value.clone()];
        while let Some(v) = pending.pop() {
            match v {
                Object::Ref(r) => *counts.entry(r.number).or_insert(0) += 1,
                Object::Array(items) => pending.extend(items),
                Object::Dict(d) => pending.extend(d.entries().iter().map(|(_, v)| v.clone())),
                Object::Stream(s) => pending.push(Object::Dict(s.dict)),
                _ => {}
            }
        }
    };
    let trailer = Object::Dict(doc.trailer().clone());
    count(&trailer, &mut counts);
    for number in doc.object_numbers() {
        if let Some(value) = doc.get(number) {
            count(&value, &mut counts);
        }
    }
    counts
}

// The names after a slash in a default appearance string, with their #xx escapes undone.
fn font_names(da: &str) -> Vec<String> {
    let bytes = da.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' {
            let start = i + 1;
            let mut j = start;
            while j < bytes.len()
                && !matches!(
                    bytes[j],
                    b' ' | b'\t'
                        | b'\r'
                        | b'\n'
                        | 0x0c
                        | 0
                        | b'/'
                        | b'<'
                        | b'>'
                        | b'['
                        | b']'
                        | b'('
                        | b')'
                )
            {
                j += 1;
            }
            if j > start {
                out.push(unescape_name(&da[start..j]));
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

fn unescape_name(name: &str) -> String {
    let bytes = name.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'#'
            && i + 2 < bytes.len()
            && let Ok(v) = u8::from_str_radix(&name[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// What a tool rewrites whenever it saves: the modify and metadata dates and the producer, as attributes and as elements.
fn strip_stamps(xmp: &str) -> String {
    let mut text = xmp.to_string();
    for name in ["xmp:ModifyDate", "xmp:MetadataDate", "pdf:Producer"] {
        // As an attribute: white space, the name, ="...".
        let attr = format!("{name}=\"");
        while let Some(at) = text.find(&attr) {
            let Some(end) = text[at + attr.len()..].find('"') else {
                break;
            };
            let after = at + attr.len() + end + 1;
            let before = text[..at]
                .trim_end_matches(|c: char| c.is_whitespace())
                .len();
            if before == at {
                // No white space in front: not an attribute of this form.
                text.replace_range(at..at + 1, "\u{1}");
                continue;
            }
            text.replace_range(before..after, "");
        }
        // As an element: <name>...</name>.
        let open = format!("<{name}>");
        let close = format!("</{name}>");
        while let Some(at) = text.find(&open) {
            let Some(end) = text[at..].find(&close) else {
                break;
            };
            let inner = &text[at + open.len()..at + end];
            if inner.contains('<') {
                text.replace_range(at..at + 1, "\u{1}");
                continue;
            }
            text.replace_range(at..at + end + close.len(), "");
        }
    }
    text
}
