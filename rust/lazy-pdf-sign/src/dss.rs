//! Validation data (ETSI EN 319 142-1 5.4, PAdES B-LT): the /DSS dictionary with the certificates of every signature's
//! chain and an OCSP response or CRL for each, and a /VRI entry per signature. The servers are reached only through the
//! transport the app passes in a call of its own; "servers" lists them without contacting any.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use lazy_pdf_annots::util;
use lazy_pdf_syntax::{Dict, Document, Object, PdfString, Ref, Stream};

use crate::alg::{Check, Hash};
use crate::cert::Certificate;
use crate::cms::CmsSignature;
use crate::error::SignError;
use crate::revocation::{Crl, OcspResponse, RevocationState, ValidationData};
use crate::scan;
use crate::time;
use crate::types::Transport;

const MAX_CHAIN: usize = 8;
const MAX_STREAMS: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ServerKind {
    Ocsp,
    Crl,
    CaIssuers,
}

/// A server that adding validation data would contact; `host` is lower case.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ValidationServer {
    pub kind: ServerKind,
    pub url: String,
    pub host: String,
}

struct Offline;

impl Transport for Offline {
    fn post(&self, _: &str, _: &str, _: &[u8]) -> Option<Vec<u8>> {
        None
    }
    fn get(&self, _: &str) -> Option<Vec<u8>> {
        None
    }
}

/// The most the /DSS of a file may decode to in all; what is left is not read.
pub const MAX_DSS_BYTES: usize = 64 << 20;

/// What reading the /DSS took.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DssStats {
    /// Streams decoded: each object once, however often the lists name it.
    pub streams: usize,
    pub decoded: usize,
}

/// The /DSS of the document: certificates, OCSP responses and CRLs.
pub fn read(doc: &mut Document) -> ValidationData {
    read_limited(doc, MAX_DSS_BYTES).0
}

/// As [`read`], decoding at most `max_bytes` in all. An object that several entries name, or several objects with the same
/// bytes, are read once.
pub fn read_limited(doc: &mut Document, max_bytes: usize) -> (ValidationData, DssStats) {
    let mut data = ValidationData::default();
    let mut stats = DssStats::default();
    let Some(catalog) = doc.catalog().and_then(|c| c.as_dict().cloned()) else {
        return (data, stats);
    };
    let Some(dss) = util::dict(doc, &catalog, "DSS") else {
        return (data, stats);
    };
    let mut seen_objects: HashSet<u32> = HashSet::new();
    let mut seen_bytes: HashSet<Vec<u8>> = HashSet::new();
    let mut full = false;
    for key in ["Certs", "OCSPs", "CRLs"] {
        for item in util::array(doc, &dss, key)
            .unwrap_or_default()
            .into_iter()
            .take(MAX_STREAMS)
        {
            if full {
                return (data, stats);
            }
            let Object::Ref(r) = item else {
                continue;
            };
            if !seen_objects.insert(r.number) {
                continue;
            }
            let Some(shared) = doc.get(r.number) else {
                continue;
            };
            let Object::Stream(stream) = &*shared else {
                continue;
            };
            let bytes = match doc.stream_data_limited(stream, max_bytes - stats.decoded, false) {
                Ok(b) => b,
                // Out of room: nothing more is decoded, whatever follows.
                Err(e) if e.too_large => {
                    full = true;
                    continue;
                }
                Err(_) => continue,
            };
            stats.decoded += bytes.len();
            stats.streams += 1;
            if !seen_bytes.insert(Hash::Sha256.digest(&bytes)) {
                continue;
            }
            match key {
                "Certs" => data.certificates.extend(Certificate::from_der(&bytes)),
                "OCSPs" => data.ocsps.extend(OcspResponse::parse(&bytes)),
                _ => data.crls.extend(Crl::parse(&bytes)),
            }
        }
    }
    (data, stats)
}

// Read by the parser the transport fetches with, so the list a person is shown is the list of hosts that can be reached.
fn host_of(url: &str) -> Option<String> {
    crate::url::Url::parse(url).map(|u| u.host)
}

/// The object numbers of the signatures and document time stamps in the file, to choose from for `servers` and `add`.
pub fn signature_numbers(doc: &mut Document) -> Vec<u32> {
    scan::find_signatures(doc.source())
        .iter()
        .map(|f| f.number)
        .collect()
}

/// The certificates that vouch for a signature: its signer, and the authority of an embedded time stamp or a document
/// time stamp. Also the pool of certificates the signature carries, and the length of the signature value.
fn subjects(contents: &[u8]) -> (Vec<Certificate>, Vec<Certificate>, usize) {
    let mut subjects = Vec::new();
    let mut pool = Vec::new();
    let length;
    if let Some(cms) = CmsSignature::parse(contents) {
        length = cms.length;
        pool.extend(cms.certificates.iter().cloned());
        if let Some(signer) = cms.find_signer() {
            subjects.push(signer.clone());
        }
        if let Some(tokens) = cms.unsigned_attribute(crate::alg::oids::TIMESTAMP_TOKEN)
            && let Some(first) = tokens.first()
        {
            add_token(first, &mut subjects, &mut pool);
        }
    } else {
        add_token(contents, &mut subjects, &mut pool);
        length = crate::asn1::parse_one(contents).map_or(contents.len(), |t| t.raw.len());
    }
    (subjects, pool, length)
}

fn add_token(encoded: &[u8], subjects: &mut Vec<Certificate>, pool: &mut Vec<Certificate>) {
    let Some(cms) = CmsSignature::parse(encoded) else {
        return;
    };
    pool.extend(cms.certificates.iter().cloned());
    if let Some(tsa) = cms.find_signer() {
        subjects.push(tsa.clone());
    }
}

/// The chain from the certificate up, with issuers fetched from the certificate's own links when the pool lacks them.
fn build_chain(
    leaf: &Certificate,
    pool: &mut Vec<Certificate>,
    anchors: &[Certificate],
    transport: &dyn Transport,
) -> Vec<Certificate> {
    let mut chain = vec![leaf.clone()];
    for _ in 0..MAX_CHAIN {
        let last = chain[chain.len() - 1].clone();
        if last.is_self_issued() {
            break;
        }
        if let Some(next) = pool
            .iter()
            .chain(anchors)
            .find(|c| !chain.contains(c) && last.verify_issued_by(c) == Check::Ok)
            .cloned()
        {
            chain.push(next);
            continue;
        }
        let fetched = last
            .issuer_urls()
            .into_iter()
            .find_map(|url| transport.get(&url).and_then(|b| Certificate::from_der(&b)));
        match fetched {
            Some(issuer) if !pool.contains(&issuer) => {
                pool.push(issuer.clone());
                chain.push(issuer);
            }
            _ => break,
        }
    }
    chain
}

fn chosen(doc: &mut Document, selected: &[u32]) -> Vec<scan::Found> {
    scan::find_signatures(doc.source())
        .into_iter()
        .filter(|f| selected.contains(&f.number))
        .collect()
}

/// The servers `add` would contact for the file's signatures, without contacting any: OCSP responders and CRL points of
/// each certificate the file's own certificates chain through, and the issuer links of a chain that stops short of a root.
/// Issuers fetched from those links may name more servers; data already in /DSS is not subtracted. Each URL once, in order
/// of discovery.
pub fn servers(
    doc: &mut Document,
    anchors: &[Certificate],
    selected: &[u32],
) -> Result<Vec<ValidationServer>, SignError> {
    let signatures = chosen(doc, selected);
    if signatures.is_empty() {
        return Err(SignError::NotSigned);
    }
    let mut servers: Vec<ValidationServer> = Vec::new();
    let mut note = |kind: ServerKind, url: String| {
        if let Some(host) = host_of(&url)
            && !servers.iter().any(|s| s.url == url)
        {
            servers.push(ValidationServer { kind, url, host });
        }
    };
    for found in &signatures {
        let Some(Object::String(contents)) = found.dict.get("Contents") else {
            continue;
        };
        let (subjects, mut pool, _) = subjects(&contents.bytes);
        for subject in subjects {
            let chain = build_chain(&subject, &mut pool, anchors, &Offline);
            for c in &chain[..chain.len() - 1] {
                c.ocsp_urls()
                    .into_iter()
                    .for_each(|u| note(ServerKind::Ocsp, u));
                c.crl_urls()
                    .into_iter()
                    .for_each(|u| note(ServerKind::Crl, u));
            }
            let last = &chain[chain.len() - 1];
            if !last.is_self_issued() {
                // `add` fetches the issuer from these links, then asks for this certificate's revocation data too.
                last.issuer_urls()
                    .into_iter()
                    .for_each(|u| note(ServerKind::CaIssuers, u));
                last.ocsp_urls()
                    .into_iter()
                    .for_each(|u| note(ServerKind::Ocsp, u));
                last.crl_urls()
                    .into_iter()
                    .for_each(|u| note(ServerKind::Crl, u));
            }
        }
    }
    Ok(servers)
}

fn revocation(
    doc: &mut Document,
    certificate: &Certificate,
    issuer: &Certificate,
    transport: &dyn Transport,
    writer: &mut DssWriter,
    entry: &mut Entry,
) {
    for url in certificate.ocsp_urls() {
        let Some(request) = OcspResponse::build_request(certificate, issuer) else {
            continue;
        };
        if let Some(answer) = transport.post(&url, "application/ocsp-request", &request)
            && let Some(ocsp) = OcspResponse::parse(&answer)
            && ocsp
                .about(
                    certificate,
                    issuer,
                    None,
                    &Cell::new(crate::trust::MAX_TOTAL_CHECKS),
                )
                .0
                != RevocationState::NoData
        {
            entry.ocsps.push(writer.stream(doc, "OCSPs", &answer));
            return;
        }
    }
    for url in certificate.crl_urls() {
        if let Some(bytes) = transport.get(&url)
            && let Some(crl) = Crl::parse(&bytes)
            && crl
                .about(
                    certificate,
                    issuer,
                    None,
                    &Cell::new(crate::trust::MAX_TOTAL_CHECKS),
                )
                .0
                != RevocationState::NoData
        {
            entry.crls.push(writer.stream(doc, "CRLs", &bytes));
            return;
        }
    }
}

/// Adds /DSS to the document: the certificates of every signature's chain and, for each certificate, an OCSP response or
/// CRL, with a /VRI entry per signature. The responders are reached through `transport`; a certificate none of them
/// answers for is left without. The document changes in memory; save it as an incremental update.
pub fn add(
    doc: &mut Document,
    transport: &dyn Transport,
    at: i64,
    anchors: &[Certificate],
    selected: &[u32],
) -> Result<(), SignError> {
    let signatures = chosen(doc, selected);
    if signatures.is_empty() {
        return Err(SignError::NotSigned);
    }
    let mut writer = DssWriter::new(doc)?;
    for found in &signatures {
        let Some(Object::String(contents)) = found.dict.get("Contents") else {
            continue;
        };
        let (subjects, mut pool, length) = subjects(&contents.bytes);
        if subjects.is_empty() {
            continue;
        }
        let mut entry = Entry::default();
        for subject in subjects {
            let chain = build_chain(&subject, &mut pool, anchors, transport);
            for c in &chain {
                entry.certificates.push(writer.stream(doc, "Certs", &c.der));
            }
            for pair in chain.windows(2) {
                revocation(doc, &pair[0], &pair[1], transport, &mut writer, &mut entry);
            }
        }
        writer.signature(
            &contents.bytes[..length.min(contents.bytes.len())],
            entry,
            at,
        );
    }
    writer.save(doc)
}

#[derive(Default)]
struct Entry {
    certificates: Vec<Ref>,
    ocsps: Vec<Ref>,
    crls: Vec<Ref>,
}

// The /DSS dictionary: shared streams of certificates, OCSP responses and CRLs, and a /VRI entry per signature, keyed by
// the SHA-1 of its /Contents. What the file already holds is reused, not written twice.
struct DssWriter {
    dss: Dict,
    dss_ref: Option<Ref>,
    vri: Dict,
    known: HashMap<Vec<u8>, Ref>,
    touched: bool,
}

impl DssWriter {
    fn new(doc: &mut Document) -> Result<DssWriter, SignError> {
        let catalog = doc
            .catalog()
            .and_then(|c| c.as_dict().cloned())
            .ok_or_else(|| SignError::Document("The file has no catalog.".into()))?;
        let (dss, dss_ref) = match catalog.get("DSS") {
            Some(Object::Ref(r)) => match doc.get(r.number).and_then(|o| o.as_dict().cloned()) {
                Some(d) => (d, Some(*r)),
                None => (new_dss(), None),
            },
            Some(Object::Dict(d)) => (d.clone(), None),
            _ => (new_dss(), None),
        };
        let vri = util::dict(doc, &dss, "VRI").unwrap_or_default();
        let mut known = HashMap::new();
        for key in ["Certs", "OCSPs", "CRLs"] {
            for item in util::array(doc, &dss, key).unwrap_or_default() {
                if let Object::Ref(r) = item
                    && let Some(shared) = doc.get(r.number)
                    && let Object::Stream(stream) = &*shared
                    && let Ok(bytes) = doc.stream_data(stream)
                {
                    known.entry(Hash::Sha256.digest(&bytes)).or_insert(r);
                }
            }
        }
        Ok(DssWriter {
            dss,
            dss_ref,
            vri,
            known,
            touched: false,
        })
    }
}

fn new_dss() -> Dict {
    let mut d = Dict::new();
    d.insert("Type", Object::name("DSS"));
    d
}

impl DssWriter {
    fn stream(&mut self, doc: &mut Document, list: &str, bytes: &[u8]) -> Ref {
        let hash = Hash::Sha256.digest(bytes);
        if let Some(known) = self.known.get(&hash) {
            return *known;
        }
        let mut dict = Dict::new();
        dict.insert("Filter", Object::name("FlateDecode"));
        let data = miniz_oxide::deflate::compress_to_vec_zlib(bytes, 6);
        let reference = doc
            .add(Object::Stream(Stream::in_memory(dict, data)))
            .expect("object numbers");
        self.known.insert(hash, reference);
        self.touched = true;
        match self.dss.get(list).cloned() {
            Some(Object::Array(mut items)) => {
                items.push(Object::Ref(reference));
                self.dss.insert(list, Object::Array(items));
            }
            Some(Object::Ref(r))
                if matches!(doc.get(r.number).as_deref(), Some(Object::Array(_))) =>
            {
                if let Some(Object::Array(items)) = doc.get_mut(r.number) {
                    items.push(Object::Ref(reference));
                }
            }
            _ => self
                .dss
                .insert(list, Object::Array(vec![Object::Ref(reference)])),
        }
        reference
    }

    fn signature(&mut self, contents: &[u8], entry: Entry, at: i64) {
        let key: String = Hash::Sha1
            .digest(contents)
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect();
        if self.vri.contains_key(&key) {
            return;
        }
        let mut d = Dict::new();
        d.insert("Type", Object::name("VRI"));
        for (name, list) in [
            ("Cert", entry.certificates),
            ("OCSP", entry.ocsps),
            ("CRL", entry.crls),
        ] {
            let mut unique: Vec<Ref> = Vec::new();
            for r in list {
                if !unique.contains(&r) {
                    unique.push(r);
                }
            }
            if !unique.is_empty() {
                d.insert(
                    name,
                    Object::Array(unique.into_iter().map(Object::Ref).collect()),
                );
            }
        }
        d.insert(
            "TU",
            Object::String(PdfString {
                bytes: time::format_pdf_date(at, 0).into_bytes(),
                hex: false,
            }),
        );
        self.vri.insert(&key, Object::Dict(d));
        self.touched = true;
    }

    /// Puts the dictionary in the catalog; nothing changes in the document when nothing was added.
    fn save(mut self, doc: &mut Document) -> Result<(), SignError> {
        if !self.touched {
            return Ok(());
        }
        self.dss
            .insert("VRI", Object::Dict(std::mem::take(&mut self.vri)));
        let root = match doc.trailer().get("Root") {
            Some(Object::Ref(r)) => r.number,
            _ => return Err(SignError::Document("The file has no catalog.".into())),
        };
        match self.dss_ref {
            Some(r) => {
                let dss = self.dss;
                if let Some(slot) = doc.get_mut(r.number) {
                    *slot = Object::Dict(dss);
                }
            }
            None => {
                let reference = doc
                    .add(Object::Dict(self.dss))
                    .map_err(|e| SignError::Document(e.to_string()))?;
                util::edit(doc, root, |d| d.insert("DSS", Object::Ref(reference)));
            }
        }
        Ok(())
    }
}

/// Adds the validation data to the document and returns the file with it as an incremental update.
pub fn add_validation_data(
    doc: &mut Document,
    transport: &dyn Transport,
    at: i64,
    anchors: &[Certificate],
    selected: &[u32],
) -> Result<Vec<u8>, SignError> {
    add(doc, transport, at, anchors, selected)?;
    doc.save_incremental()
        .map_err(|e| SignError::Document(e.to_string()))
}

/// The newest revision (from 1) that wrote anything of the /DSS: its dictionary, or a stream it lists. 0 without validation data.
pub fn last_revision(doc: &mut Document, revisions: &[scan::Revision]) -> usize {
    let Some(catalog) = doc.catalog().and_then(|c| c.as_dict().cloned()) else {
        return 0;
    };
    let mut numbers = Vec::new();
    let dss = match catalog.get("DSS") {
        Some(Object::Ref(r)) => {
            numbers.push(r.number);
            util::resolve_dict(doc, &Object::Ref(*r))
        }
        // A dictionary written in the catalog is written with it.
        Some(Object::Dict(d)) => {
            if let Some(Object::Ref(root)) = doc.trailer().get("Root") {
                numbers.push(root.number);
            }
            Some(d.clone())
        }
        _ => None,
    };
    if let Some(dss) = dss {
        for key in ["Certs", "OCSPs", "CRLs"] {
            for item in util::array(doc, &dss, key).unwrap_or_default() {
                if let Object::Ref(r) = item {
                    numbers.push(r.number);
                }
            }
        }
        if let Some(Object::Ref(r)) = dss.get("VRI") {
            numbers.push(r.number);
        }
    }
    let mut newest = 0;
    for number in numbers {
        let Some(entry) = doc.entry(number) else {
            continue;
        };
        let offset = match entry.kind {
            lazy_pdf_syntax::EntryKind::InUse => entry.offset,
            lazy_pdf_syntax::EntryKind::Compressed => {
                doc.entry(entry.stream_number).map_or(0, |e| e.offset)
            }
            _ => continue,
        };
        if let Some(r) = revisions.iter().find(|r| r.end as u64 > offset) {
            newest = newest.max(r.number);
        }
    }
    newest
}
