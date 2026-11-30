//! Applying signatures (ISO 32000-1 12.8, ETSI EN 319 142 PAdES) and document time stamps. A signature is always an
//! incremental update: the bytes of the file stay as they were, and the signature covers all of them.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use std::sync::Arc;

use lazy_pdf_annots::{pdf_text, signature_appearance, util};
use lazy_pdf_embed::{Embedder, FontSource, FontStyles};
use lazy_pdf_forms::{FieldKind, Form};
use lazy_pdf_syntax::{Dict, Document, Number, Object, PdfString, ReadError, Rect, Ref};

use crate::alg::{Hash, HashSigner};
use crate::cert::Certificate;
use crate::cms::{self, CmsSettings};
use crate::error::SignError;
use crate::perms;
use crate::scan;
use crate::time;
use crate::tsa;
use crate::types::{CertificationLevel, FieldLock, PadesLevel, SignatureFormat, TimestampSettings};

/// Turns the digest of the signed ranges into the bytes of /Contents.
type SignFn<'a> = &'a mut dyn FnMut(&[u8]) -> Result<Vec<u8>, SignError>;

const BASE_RESERVE: usize = 4096;
const TIMESTAMP_RESERVE: usize = 14_000;
const MAX_RESERVE: usize = 1 << 21;
const WIDGET_FLAGS: i64 = 4 | 128; // Print, Locked
const BYTE_RANGE_TEXT: &[u8] = b"[0 0000000000 0000000000 0000000000]";

/// What a visible signature shows: the text, split into lines at line feeds. The picture or ink of the reference is not drawn here yet.
#[derive(Clone, Default)]
pub struct SignatureLook {
    /// None writes the signer's name, date, reason and location; empty writes none.
    pub text: Option<String>,
    pub font_family: Option<String>,
}

/// A signature to apply: with whom, where, and in which format. `time` is the caller's clock.
pub struct SignRequest<'a> {
    pub certificate: &'a Certificate,
    pub signer: &'a dyn HashSigner,
    /// Intermediate certificates to embed.
    pub chain: &'a [Certificate],
    pub time: i64,
    /// The zone the date in the visible text is written in, minutes east of UTC.
    pub utc_offset_minutes: i32,
    pub format: SignatureFormat,
    /// SHA-256, SHA-384 or SHA-512.
    pub hash: Hash,
    /// An empty signature field to sign; none makes a new field named "Signature1" and so on.
    pub field_name: Option<String>,
    /// Page of a new field, from 0.
    pub page_index: usize,
    /// Where a new field sits (user space). None makes it invisible; a field that exists keeps its own rectangle.
    pub rect: Option<Rect>,
    pub look: Option<SignatureLook>,
    /// The /Name entry; the certificate's common name when none.
    pub name: Option<String>,
    pub reason: Option<String>,
    pub location: Option<String>,
    pub contact_info: Option<String>,
    /// Certifies the file (/DocMDP): the first signature only.
    pub certify: CertificationLevel,
    pub lock: Option<FieldLock>,
    /// Adds an RFC 3161 time stamp to the signature: PAdES B-T.
    pub timestamp: Option<TimestampSettings<'a>>,
    /// B-B by default. T needs `timestamp`; LT also adds /DSS with the revocation data and LTA a document time stamp
    /// after it, both fetched through the transport of `timestamp`.
    pub level: PadesLevel,
    pub fonts: Option<Arc<dyn FontSource>>,
    /// Certificates the app trusts, used to complete a chain for the validation data of levels LT and LTA: the root a
    /// signature does not carry is needed to ask for the revocation data of the intermediate under it.
    pub anchors: &'a [Certificate],
    /// Lets a field's seed /MDP turn an approval into a certification. Without it the signature is refused with
    /// `SignError::SeedCertifies`, so a form cannot make the signer certify a file by a hidden entry.
    pub accept_seed_certification: bool,
    /// Bytes kept for the signature; 0 works it out from the certificates. A signature that does not fit is retried with more room.
    pub reserve_bytes: usize,
}

impl<'a> SignRequest<'a> {
    pub fn new(
        certificate: &'a Certificate,
        signer: &'a dyn HashSigner,
        time: i64,
    ) -> SignRequest<'a> {
        SignRequest {
            certificate,
            signer,
            chain: &[],
            time,
            utc_offset_minutes: 0,
            format: SignatureFormat::CadesDetached,
            hash: Hash::Sha256,
            field_name: None,
            page_index: 0,
            rect: None,
            look: None,
            name: None,
            reason: None,
            location: None,
            contact_info: None,
            certify: CertificationLevel::None,
            lock: None,
            timestamp: None,
            level: PadesLevel::B,
            fonts: None,
            anchors: &[],
            accept_seed_certification: false,
            reserve_bytes: 0,
        }
    }
}

/// The request after a field's seed values (ISO 32000-1 12.7.4.5) have had their say.
pub(crate) struct Job<'a> {
    pub request: &'a SignRequest<'a>,
    pub format: SignatureFormat,
    pub hash: Hash,
    pub reason: Option<String>,
    pub certify: CertificationLevel,
    pub lock: Option<FieldLock>,
    pub level: PadesLevel,
    pub timestamp_url: Option<String>,
    pub name: String,
    /// The object number of the signature this job made.
    pub made: u32,
}

pub fn certificate_name(certificate: &Certificate) -> String {
    certificate
        .common_name()
        .unwrap_or_else(|| certificate.subject_string())
}

impl<'a> Job<'a> {
    fn new(request: &'a SignRequest<'a>) -> Job<'a> {
        Job {
            request,
            format: request.format,
            hash: request.hash,
            reason: request.reason.clone(),
            certify: request.certify,
            lock: request.lock.clone(),
            level: if request.timestamp.is_some() && request.level == PadesLevel::B {
                PadesLevel::T
            } else {
                request.level
            },
            timestamp_url: request.timestamp.as_ref().map(|t| t.url.clone()),
            made: 0,
            name: request
                .name
                .clone()
                .unwrap_or_else(|| certificate_name(request.certificate)),
        }
    }
}

/// Opens the bytes of a file the way the caller opened the first one (with its password, if it has one).
pub type Opener<'a> = &'a dyn Fn(Vec<u8>) -> Result<Document, ReadError>;

fn document_error(e: ReadError) -> SignError {
    SignError::Document(e.to_string())
}

/// The file with the signature added; the same bytes plus an update. Levels LT and LTA read the file again after each
/// step, through `open`.
pub fn sign(
    doc: &mut Document,
    request: &SignRequest<'_>,
    open: Opener<'_>,
) -> Result<Vec<u8>, SignError> {
    let mut job = Job::new(request);
    let mut file = sign_once(doc, &mut job)?;
    if job.level >= PadesLevel::LT {
        let settings = request
            .timestamp
            .as_ref()
            .ok_or(SignError::NoTimestampServer)?;
        let mut again = open(file).map_err(document_error)?;
        crate::dss::add(
            &mut again,
            settings.transport,
            request.time,
            request.anchors,
            &[job.made],
        )?;
        file = again.save_incremental().map_err(document_error)?;
    }
    if job.level == PadesLevel::LTA {
        let settings = request
            .timestamp
            .as_ref()
            .ok_or(SignError::NoTimestampServer)?;
        let mut again = open(file).map_err(document_error)?;
        file = document_timestamp(&mut again, settings)?;
    }
    Ok(file)
}

/// Adds a document time stamp (ETSI.RFC3161) over the whole file, which keeps earlier signatures and validation data
/// verifiable once their certificates expire.
pub fn add_document_timestamp(
    doc: &mut Document,
    settings: &TimestampSettings<'_>,
) -> Result<Vec<u8>, SignError> {
    document_timestamp(doc, settings)
}

fn sign_once(doc: &mut Document, job: &mut Job<'_>) -> Result<Vec<u8>, SignError> {
    let request = job.request;
    if !matches!(job.hash, Hash::Sha256 | Hash::Sha384 | Hash::Sha512) {
        return Err(SignError::SeedDigest);
    }

    let target = resolve(doc, request, job)?;
    if let Some(refusal) = refusal(doc, &target) {
        return Err(refusal);
    }
    if job.certify != CertificationLevel::None && !perms::attached(doc).is_empty() {
        return Err(SignError::NotCertifiable);
    }
    if job.level >= PadesLevel::T && request.timestamp.is_none() {
        return Err(SignError::NoTimestampServer);
    }
    if request.timestamp.is_some() && job.timestamp_url.is_none() {
        return Err(SignError::NoTimestampServer);
    }
    if !matches!(job.hash, Hash::Sha256 | Hash::Sha384 | Hash::Sha512) {
        return Err(SignError::SeedDigest);
    }

    let appearance = draw_appearance(doc, job, &target)?;

    let chain_size: usize = request.chain.iter().map(|c| c.der.len()).sum();
    let mut reserve = if request.reserve_bytes > 0 {
        request.reserve_bytes
    } else {
        BASE_RESERVE
            + request.certificate.der.len()
            + chain_size
            + if request.timestamp.is_some() {
                TIMESTAMP_RESERVE
            } else {
                0
            }
    };
    let sub_filter = if job.format == SignatureFormat::CadesDetached {
        "ETSI.CAdES.detached"
    } else {
        "adbe.pkcs7.detached"
    };
    let signature = signature_dictionary(doc, job, reserve, sub_filter)?;
    let signature_ref = doc.add(Object::Dict(signature)).map_err(document_error)?;
    job.made = signature_ref.number;
    attach(
        doc,
        &target,
        signature_ref,
        appearance,
        job.lock.as_ref().filter(|_| target.is_new),
    )?;
    if job.certify != CertificationLevel::None {
        certify(doc, signature_ref)?;
    }

    let settings = CmsSettings {
        certificate: request.certificate,
        chain: request.chain,
        hash: job.hash,
        cades: job.format == SignatureFormat::CadesDetached,
        time: request.time,
        signer: request.signer,
    };
    let timestamp = request.timestamp.clone();
    let url = job.timestamp_url.clone();
    build_signed(
        doc,
        signature_ref.number,
        &mut reserve,
        job.hash,
        &mut |digest| {
            let mut stamp = |signature: &[u8]| -> Result<Vec<u8>, SignError> {
                let t = timestamp.as_ref().ok_or(SignError::NoTimestampServer)?;
                let hash = t.hash;
                let digest = hash.digest(signature);
                tsa::fetch(
                    &|u, c, b| t.transport.post(u, c, b),
                    url.as_deref().ok_or(SignError::NoTimestampServer)?,
                    hash,
                    &digest,
                )
            };
            if timestamp.is_some() {
                cms::build(digest, &settings, Some(&mut stamp))
            } else {
                cms::build(digest, &settings, None)
            }
        },
    )
}

fn document_timestamp(
    doc: &mut Document,
    settings: &TimestampSettings<'_>,
) -> Result<Vec<u8>, SignError> {
    if settings.url.is_empty() {
        return Err(SignError::NoTimestampServer);
    }
    let form = Form::read(doc);
    let name = unique_name(&form, "Timestamp");
    let pages = doc.pages();
    let page = pages.first().ok_or(SignError::NoPage)?.clone();
    let mut dict = Dict::new();
    dict.insert("Type", Object::name("DocTimeStamp"));
    dict.insert("Filter", Object::name("Adobe.PPKLite"));
    dict.insert("SubFilter", Object::name("ETSI.RFC3161"));
    dict.insert("ByteRange", byte_range_placeholder());
    dict.insert(
        "Contents",
        Object::String(PdfString {
            bytes: vec![0; TIMESTAMP_RESERVE],
            hex: true,
        }),
    );
    let signature_ref = doc.add(Object::Dict(dict)).map_err(document_error)?;
    let target = Target {
        field_number: None,
        widget_number: None,
        rect: Rect::new(0.0, 0.0, 0.0, 0.0),
        page_ref: page.reference,
        is_new: true,
        placed: false,
        name,
        page_rotate: 0,
    };
    attach(doc, &target, signature_ref, None, None)?;
    let mut reserve = TIMESTAMP_RESERVE;
    let hash = settings.hash;
    let url = settings.url.clone();
    build_signed(
        doc,
        signature_ref.number,
        &mut reserve,
        hash,
        &mut |digest| {
            tsa::fetch(
                &|u, c, b| settings.transport.post(u, c, b),
                &url,
                hash,
                digest,
            )
        },
    )
}

fn byte_range_placeholder() -> Object {
    Object::Array(vec![
        Object::int(0),
        Object::Number(Number::from_text("0000000000")),
        Object::Number(Number::from_text("0000000000")),
        Object::Number(Number::from_text("0000000000")),
    ])
}

/// Writes the update with a zeroed /Contents and /ByteRange, fills the byte range in, digests the file outside /Contents and
/// puts the signature in the gap; the room grows when the signature does not fit.
fn build_signed(
    doc: &mut Document,
    signature_number: u32,
    reserve: &mut usize,
    hash: Hash,
    sign: SignFn<'_>,
) -> Result<Vec<u8>, SignError> {
    loop {
        let source_length = doc.source().len();
        let mut file = doc.save_incremental().map_err(document_error)?;
        let mut hex = vec![b'0'; *reserve * 2 + 2];
        hex[0] = b'<';
        let last = hex.len() - 1;
        hex[last] = b'>';
        // The placeholders are looked for in the signature object alone: another object of the update may hold the same text.
        let missing = || SignError::Document("The signature placeholders were not written.".into());
        let (object_start, object_end) =
            object_span(&file, source_length, signature_number).ok_or_else(missing)?;
        let start = find_from(&file[..object_end], object_start, &hex).ok_or_else(missing)?;
        let range_at =
            find_from(&file[..object_end], object_start, BYTE_RANGE_TEXT).ok_or_else(missing)?;
        let end = start + hex.len();
        let range = format!("[0 {start:010} {end:010} {:010}]", file.len() - end);
        file[range_at..range_at + range.len()].copy_from_slice(range.as_bytes());

        let mut h = crate::alg::Hasher::new(hash);
        h.update(&file[..start]);
        h.update(&file[end..]);
        let signature = sign(&h.finish())?;
        if signature.len() <= *reserve {
            let text: String = signature.iter().map(|b| format!("{b:02X}")).collect();
            file[start + 1..start + 1 + text.len()].copy_from_slice(text.as_bytes());
            return Ok(file);
        }
        if *reserve >= MAX_RESERVE {
            return Err(SignError::NoRoom);
        }
        *reserve *= 2;
        let size = *reserve;
        util::edit(doc, signature_number, |d| {
            d.insert(
                "Contents",
                Object::String(PdfString {
                    bytes: vec![0; size],
                    hex: true,
                }),
            )
        });
    }
}

/// Where object `number` of the update starts and ends, in the bytes of the whole file. The update says where its objects are
/// in its cross-reference table, and the object is taken from there; the text of other objects is never searched. An update
/// that uses a cross-reference stream is looked at for the object's header at the start of a line instead.
fn object_span(file: &[u8], from: usize, number: u32) -> Option<(usize, usize)> {
    let header = format!("{number} 0 obj");
    let at = match table_offset(file, from, number) {
        Some(offset) if file.get(offset..)?.starts_with(header.as_bytes()) => offset,
        Some(_) => return None,
        None => {
            find_from(
                file,
                from.saturating_sub(1),
                format!("\n{header}").as_bytes(),
            )? + 1
        }
    };
    let end = find_from(file, at, b"endobj")?;
    Some((at, end))
}

/// The offset the update's cross-reference table gives for an object; none when the update has no table.
fn table_offset(file: &[u8], from: usize, number: u32) -> Option<usize> {
    let tail = file.len().saturating_sub(64);
    let start_at = file[tail..].windows(9).rposition(|w| w == b"startxref")? + tail + 9;
    let text = std::str::from_utf8(file.get(start_at..)?.split(|b| *b == b'%').next()?).ok()?;
    let table: usize = text.trim().parse().ok()?;
    if table < from || !file.get(table..)?.starts_with(b"xref") {
        return None;
    }
    let mut pos = table + 4;
    let word = |pos: &mut usize| -> Option<u64> {
        while file.get(*pos).is_some_and(|b| b.is_ascii_whitespace()) {
            *pos += 1;
        }
        let begin = *pos;
        while file.get(*pos).is_some_and(u8::is_ascii_digit) {
            *pos += 1;
        }
        std::str::from_utf8(&file[begin..*pos]).ok()?.parse().ok()
    };
    while file.get(pos..)?.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b't') {
        let first = word(&mut pos)?;
        let count = word(&mut pos)?;
        while file.get(pos).is_some_and(u8::is_ascii_whitespace) {
            pos += 1;
        }
        for i in 0..count {
            let entry = file.get(pos..pos + 20)?;
            if first + i == u64::from(number) {
                if entry[17] != b'n' {
                    return None;
                }
                return std::str::from_utf8(&entry[..10]).ok()?.parse().ok();
            }
            pos += 20;
        }
    }
    None
}

fn find_from(file: &[u8], from: usize, pattern: &[u8]) -> Option<usize> {
    file.get(from..)?
        .windows(pattern.len())
        .position(|w| w == pattern)
        .map(|p| p + from)
}

// ---- the form side ----

/// Where the signature goes, found or made. Nothing is changed in the document until `attach`.
pub(crate) struct Target {
    pub field_number: Option<u32>,
    /// The widget's own object when it is a kid of the field, else the field's.
    pub widget_number: Option<u32>,
    pub rect: Rect,
    pub page_ref: Ref,
    pub is_new: bool,
    /// The field already has a widget on a page.
    pub placed: bool,
    pub name: String,
    pub page_rotate: i64,
}

fn unique_name(form: &Form, prefix: &str) -> String {
    (1..)
        .map(|n| format!("{prefix}{n}"))
        .find(|name| form.find(name).is_none())
        .unwrap_or_default()
}

fn resolve(
    doc: &mut Document,
    request: &SignRequest<'_>,
    job: &mut Job<'_>,
) -> Result<Target, SignError> {
    let form = Form::read(doc);
    let pages = doc.pages();
    let page_at = |index: usize| pages.get(index).cloned().ok_or(SignError::NoPage);
    if let Some(wanted) = &request.field_name
        && let Some(existing) = form.find(wanted)
    {
        if existing.kind != FieldKind::Signature || existing.is_signed() {
            return Err(SignError::FieldTaken);
        }
        crate::seed::apply(doc, &existing.dict, request, job)?;
        if job.lock.is_none()
            && let Some(lock_dict) = util::dict(doc, &existing.dict, "Lock")
        {
            job.lock = perms::read_lock(doc, &lock_dict);
        }
        if let Some(widget) = existing.widgets.iter().find(|w| w.page_index >= 0) {
            let page = page_at(widget.page_index as usize)?;
            let rotate = page.rotate(doc);
            return Ok(Target {
                field_number: existing.number,
                widget_number: widget.number,
                rect: widget.rect,
                page_ref: page.reference,
                is_new: false,
                placed: true,
                name: existing.name.clone(),
                page_rotate: i64::from(rotate),
            });
        }
        // A field nobody placed gets a widget when it is signed.
        let page = page_at(request.page_index)?;
        let rotate = page.rotate(doc);
        return Ok(Target {
            field_number: existing.number,
            widget_number: existing.number,
            rect: request.rect.unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0)),
            page_ref: page.reference,
            is_new: false,
            placed: false,
            name: existing.name.clone(),
            page_rotate: i64::from(rotate),
        });
    }
    let name = request
        .field_name
        .clone()
        .unwrap_or_else(|| unique_name(&form, "Signature"));
    let page = page_at(request.page_index)?;
    let rotate = page.rotate(doc);
    Ok(Target {
        field_number: None,
        widget_number: None,
        rect: request.rect.unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0)),
        page_ref: page.reference,
        is_new: true,
        placed: false,
        name,
        page_rotate: i64::from(rotate),
    })
}

/// Why an earlier signature forbids this one: a certification that allows no changes, or a lock on the field to sign.
fn refusal(doc: &mut Document, target: &Target) -> Option<SignError> {
    if perms::is_closed_by_certification(doc) {
        return Some(SignError::CertifiedClosed);
    }
    if target.is_new {
        return None;
    }
    if perms::is_field_locked(doc, &target.name) {
        return Some(SignError::FieldLocked);
    }
    None
}

fn draw_appearance(
    doc: &mut Document,
    job: &Job<'_>,
    target: &Target,
) -> Result<Option<Ref>, SignError> {
    if target.rect.is_empty() {
        return Ok(None);
    }
    let request = job.request;
    let look = request.look.clone().unwrap_or_default();
    let text = match look.text {
        Some(t) => t,
        None => default_text(job),
    };
    let sideways = matches!(target.page_rotate.rem_euclid(360), 90 | 270);
    let (width, height) = if sideways {
        (target.rect.height(), target.rect.width())
    } else {
        (target.rect.width(), target.rect.height())
    };
    let shows = signature_appearance::shows_text(width, height, &text);
    let font = if shows {
        let family = look.font_family.as_deref().unwrap_or("Helvetica");
        let source = request.fonts.as_deref();
        let prepared = Embedder::new(source)
            .prepare(
                family,
                FontStyles::REGULAR,
                std::slice::from_ref(&text),
                false,
            )
            .ok_or(SignError::NoFont)?;
        Some(prepared.add_to(doc).ok_or(SignError::NoFont)?)
    } else {
        None
    };
    Ok(signature_appearance::draw(
        doc,
        width,
        height,
        target.page_rotate.rem_euclid(360),
        &text,
        font.as_ref(),
    ))
}

fn default_text(job: &Job<'_>) -> String {
    let request = job.request;
    let (y, mo, d, h, mi, _) =
        time::broken_down(request.time + i64::from(request.utc_offset_minutes) * 60);
    let offset = request.utc_offset_minutes;
    let sign = if offset < 0 { '-' } else { '+' };
    let mut lines = vec![
        format!("Digitally signed by {}", job.name),
        format!(
            "Date: {y:04}-{mo:02}-{d:02} {h:02}:{mi:02} {sign}{:02}:{:02}",
            offset.abs() / 60,
            offset.abs() % 60
        ),
    ];
    if let Some(reason) = job.reason.as_deref().filter(|r| !r.is_empty()) {
        lines.push(format!("Reason: {reason}"));
    }
    if let Some(location) = request.location.as_deref().filter(|l| !l.is_empty()) {
        lines.push(format!("Location: {location}"));
    }
    lines.join("\n")
}

fn signature_dictionary(
    doc: &mut Document,
    job: &Job<'_>,
    reserve: usize,
    sub_filter: &str,
) -> Result<Dict, SignError> {
    let request = job.request;
    let mut sig = Dict::new();
    sig.insert("Type", Object::name("Sig"));
    sig.insert("Filter", Object::name("Adobe.PPKLite"));
    sig.insert("SubFilter", Object::name(sub_filter));
    sig.insert("ByteRange", byte_range_placeholder());
    sig.insert(
        "Contents",
        Object::String(PdfString {
            bytes: vec![0; reserve],
            hex: true,
        }),
    );
    sig.insert(
        "M",
        Object::String(PdfString {
            bytes: time::format_pdf_date(request.time, request.utc_offset_minutes).into_bytes(),
            hex: false,
        }),
    );
    sig.insert("Name", Object::String(pdf_text::to_object(&job.name)));
    if let Some(reason) = job.reason.as_deref().filter(|r| !r.is_empty()) {
        sig.insert("Reason", Object::String(pdf_text::to_object(reason)));
    }
    if let Some(location) = request.location.as_deref().filter(|l| !l.is_empty()) {
        sig.insert("Location", Object::String(pdf_text::to_object(location)));
    }
    if let Some(contact) = request.contact_info.as_deref().filter(|c| !c.is_empty()) {
        sig.insert("ContactInfo", Object::String(pdf_text::to_object(contact)));
    }
    let root = doc
        .trailer()
        .get("Root")
        .cloned()
        .ok_or_else(|| SignError::Document("The file has no catalog.".into()))?;
    let mut references = Vec::new();
    if job.certify != CertificationLevel::None {
        let mut p = Dict::new();
        p.insert("Type", Object::name("TransformParams"));
        p.insert("P", Object::int(job.certify as i64));
        p.insert("V", Object::name("1.2"));
        references.push(reference_dict("DocMDP", p, &root));
    }
    if let Some(lock) = &job.lock {
        let mut p = Dict::new();
        p.insert("Type", Object::name("TransformParams"));
        p.insert("Action", Object::name(lock.action.name()));
        p.insert("V", Object::name("1.2"));
        if lock.action != crate::types::FieldLockAction::All {
            p.insert(
                "Fields",
                Object::Array(
                    lock.fields
                        .iter()
                        .map(|f| Object::String(pdf_text::to_object(f)))
                        .collect(),
                ),
            );
        }
        references.push(reference_dict("FieldMDP", p, &root));
    }
    if !references.is_empty() {
        sig.insert("Reference", Object::Array(references));
    }
    Ok(sig)
}

fn reference_dict(method: &str, params: Dict, root: &Object) -> Object {
    let mut d = Dict::new();
    d.insert("Type", Object::name("SigRef"));
    d.insert("TransformMethod", Object::name(method));
    d.insert("TransformParams", Object::Dict(params));
    d.insert("Data", root.clone());
    Object::Dict(d)
}

/// Hooks the signature into the file: the field's value, its widget and appearance, the form and the page.
fn attach(
    doc: &mut Document,
    target: &Target,
    signature: Ref,
    appearance: Option<Ref>,
    new_lock: Option<&FieldLock>,
) -> Result<(), SignError> {
    let rect = Object::Array(
        [
            target.rect.left,
            target.rect.bottom,
            target.rect.right,
            target.rect.top,
        ]
        .iter()
        .map(|v| Object::real(*v))
        .collect(),
    );
    let widget_keys = |d: &mut Dict| {
        d.insert("Type", Object::name("Annot"));
        d.insert("Subtype", Object::name("Widget"));
        d.insert("Rect", rect.clone());
        d.insert("F", Object::int(WIDGET_FLAGS));
        d.insert("P", Object::Ref(target.page_ref));
    };
    let ap = appearance.map(|r| {
        let mut ap = Dict::new();
        ap.insert("N", Object::Ref(r));
        Object::Dict(ap)
    });

    let field_ref;
    if target.is_new {
        let mut field = Dict::new();
        field.insert("FT", Object::name("Sig"));
        field.insert("T", Object::String(pdf_text::to_object(&target.name)));
        field.insert("V", Object::Ref(signature));
        widget_keys(&mut field);
        if let Some(ap) = ap {
            field.insert("AP", ap);
        }
        if let Some(lock) = new_lock {
            let mut l = Dict::new();
            l.insert("Type", Object::name("SigFieldLock"));
            l.insert("Action", Object::name(lock.action.name()));
            if lock.action != crate::types::FieldLockAction::All {
                l.insert(
                    "Fields",
                    Object::Array(
                        lock.fields
                            .iter()
                            .map(|f| Object::String(pdf_text::to_object(f)))
                            .collect(),
                    ),
                );
            }
            field.insert("Lock", Object::Dict(l));
        }
        field_ref = doc.add(Object::Dict(field)).map_err(document_error)?;
    } else {
        let number = target.field_number.ok_or_else(|| {
            SignError::Document("The field is a direct object and cannot be signed.".into())
        })?;
        field_ref = Ref {
            number,
            generation: 0,
        };
        let widget_number = target.widget_number.unwrap_or(number);
        util::edit(doc, number, |d| d.insert("V", Object::Ref(signature)));
        if !target.placed || appearance.is_some() {
            util::edit(doc, widget_number, |d| {
                if !target.placed {
                    widget_keys(d);
                }
                if let Some(ap) = ap {
                    d.insert("AP", ap);
                }
            });
        }
    }
    if !target.placed {
        push_to_entry(
            doc,
            target.page_ref.number,
            "Annots",
            Object::Ref(field_ref),
        )?;
    }
    if target.is_new || target.field_number.is_none() {
        add_to_form(doc, field_ref)?;
    } else {
        ensure_flags(doc)?;
    }
    Ok(())
}

fn root_number(doc: &Document) -> Result<u32, SignError> {
    match doc.trailer().get("Root") {
        Some(Object::Ref(r)) => Ok(r.number),
        _ => Err(SignError::Document("The file has no catalog.".into())),
    }
}

/// Adds `item` to the array under `key` of object `holder`; the array may be direct or an object of its own.
fn push_to_entry(
    doc: &mut Document,
    holder: u32,
    key: &str,
    item: Object,
) -> Result<(), SignError> {
    let entry = doc
        .get(holder)
        .and_then(|o| o.as_dict().and_then(|d| d.get(key).cloned()));
    match entry {
        Some(Object::Array(mut items)) => {
            items.push(item);
            util::edit(doc, holder, |d| d.insert(key, Object::Array(items)));
        }
        Some(Object::Ref(r)) if matches!(doc.get(r.number).as_deref(), Some(Object::Array(_))) => {
            if let Some(Object::Array(items)) = doc.get_mut(r.number) {
                items.push(item);
            }
        }
        _ => {
            util::edit(doc, holder, |d| d.insert(key, Object::Array(vec![item])));
        }
    }
    Ok(())
}

fn add_to_form(doc: &mut Document, field: Ref) -> Result<(), SignError> {
    let root = root_number(doc)?;
    let catalog = doc
        .get(root)
        .and_then(|o| o.as_dict().cloned())
        .ok_or_else(|| SignError::Document("The file has no catalog.".into()))?;
    match catalog.get("AcroForm").cloned() {
        Some(Object::Ref(r)) if doc.get(r.number).is_some_and(|o| o.as_dict().is_some()) => {
            push_to_entry(doc, r.number, "Fields", Object::Ref(field))?;
        }
        Some(Object::Dict(mut form)) => {
            push_in_dict(doc, &mut form, "Fields", Object::Ref(field));
            util::edit(doc, root, |d| d.insert("AcroForm", Object::Dict(form)));
        }
        _ => {
            let mut form = Dict::new();
            form.insert("Fields", Object::Array(vec![Object::Ref(field)]));
            util::edit(doc, root, |d| d.insert("AcroForm", Object::Dict(form)));
        }
    }
    ensure_flags(doc)
}

fn push_in_dict(doc: &mut Document, dict: &mut Dict, key: &str, item: Object) {
    match dict.get(key).cloned() {
        Some(Object::Array(mut items)) => {
            items.push(item);
            dict.insert(key, Object::Array(items));
        }
        Some(Object::Ref(r)) if matches!(doc.get(r.number).as_deref(), Some(Object::Array(_))) => {
            if let Some(Object::Array(items)) = doc.get_mut(r.number) {
                items.push(item);
            }
        }
        _ => dict.insert(key, Object::Array(vec![item])),
    }
}

// SignaturesExist and AppendOnly: a viewer must save this file by incremental update.
fn ensure_flags(doc: &mut Document) -> Result<(), SignError> {
    let root = root_number(doc)?;
    let catalog = doc
        .get(root)
        .and_then(|o| o.as_dict().cloned())
        .ok_or_else(|| SignError::Document("The file has no catalog.".into()))?;
    match catalog.get("AcroForm").cloned() {
        Some(Object::Ref(r)) => {
            let form = doc.get(r.number).and_then(|o| o.as_dict().cloned());
            if let Some(form) = form {
                let flags = util::integer(doc, &form, "SigFlags").unwrap_or(0) | 3;
                util::edit(doc, r.number, |d| d.insert("SigFlags", Object::int(flags)));
            }
        }
        Some(Object::Dict(mut form)) => {
            let flags = util::integer(doc, &form, "SigFlags").unwrap_or(0) | 3;
            form.insert("SigFlags", Object::int(flags));
            util::edit(doc, root, |d| d.insert("AcroForm", Object::Dict(form)));
        }
        _ => {}
    }
    Ok(())
}

/// The catalog's /Perms /DocMDP, which is what makes a signature a certification.
fn certify(doc: &mut Document, signature: Ref) -> Result<(), SignError> {
    let root = root_number(doc)?;
    let catalog = doc
        .get(root)
        .and_then(|o| o.as_dict().cloned())
        .ok_or_else(|| SignError::Document("The file has no catalog.".into()))?;
    match catalog.get("Perms").cloned() {
        Some(Object::Ref(r)) if doc.get(r.number).is_some_and(|o| o.as_dict().is_some()) => {
            util::edit(doc, r.number, |d| {
                d.insert("DocMDP", Object::Ref(signature))
            });
        }
        Some(Object::Dict(mut perms)) => {
            perms.insert("DocMDP", Object::Ref(signature));
            util::edit(doc, root, |d| d.insert("Perms", Object::Dict(perms)));
        }
        _ => {
            let mut perms = Dict::new();
            perms.insert("DocMDP", Object::Ref(signature));
            util::edit(doc, root, |d| d.insert("Perms", Object::Dict(perms)));
        }
    }
    Ok(())
}

/// The first signature's offsets, for tests that look inside what was written.
#[doc(hidden)]
pub fn signature_count(file: &[u8]) -> usize {
    scan::find_signatures(file).len()
}
