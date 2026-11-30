//! The jobs of every object of a document, from one walk over all of it starting at the trailer. A key leads to a job through
//! the tables in `child` and `element`; every other key leads to a plain use, which no level lets change. Plumbing that only
//! names an object (/CO, the fields of SubmitForm and ResetForm, /T of Hide, /Data of a signature reference, the page of a
//! destination) is not a use of it. A /Parent names its object only where that object lists the child back; /Parent also
//! carries inheritance (7.7.3.4, 12.7.3.1), so any other is a use.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use std::collections::{HashMap, HashSet};

use lazy_pdf_annots::util;
use lazy_pdf_syntax::{Dict, Document, Object};

const MAX_VISITS: usize = 5_000_000;
const MAX_DEPTH: usize = 32;
const MAX_FIELDS: usize = 200_000;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum JobKind {
    Trailer,
    Plain,
    Content,
    Structure,
    Link,
    Catalog,
    PageTree,
    Page,
    AnnotList,
    Comment,
    Form,
    FieldList,
    Field,
    Appearance,
    Value,
    Info,
    Dss,
    Action,
    Defaults,
}

/// One thing an object is used for. `owner` is the field a drawing or value belongs to (0 for a comment, -1 for none), the
/// depth in /DSS for validation data.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Job {
    pub kind: JobKind,
    pub owner: i64,
    pub page: i64,
}

impl Job {
    pub fn new(kind: JobKind) -> Job {
        Job {
            kind,
            owner: 0,
            page: -1,
        }
    }

    fn with(kind: JobKind, owner: i64, page: i64) -> Job {
        Job { kind, owner, page }
    }
}

#[derive(Clone, Debug)]
pub struct FieldNode {
    pub number: u32,
    pub name: String,
    pub is_signature: bool,
    pub has_value: bool,
    pub parent: u32,
}

pub struct Jobs {
    jobs: HashMap<u32, HashSet<Job>>,
    seen: HashSet<(u32, Job)>,
    roles: HashSet<u32>,
    page_index: HashMap<u32, i64>,
    widget_field: HashMap<u32, u32>,
    listed: HashSet<(u32, u32)>,
    pub fields: HashMap<u32, FieldNode>,
    /// False when a cap ended the walk early: the jobs found are then not all there are.
    pub complete: bool,
}

fn dict_of(doc: &mut Document, number: u32) -> Option<Dict> {
    doc.get(number).and_then(|o| o.as_dict().cloned())
}

impl Jobs {
    pub fn new(doc: &mut Document) -> Jobs {
        let mut jobs = Jobs {
            jobs: HashMap::new(),
            seen: HashSet::new(),
            roles: HashSet::new(),
            page_index: HashMap::new(),
            widget_field: HashMap::new(),
            listed: HashSet::new(),
            fields: HashMap::new(),
            complete: true,
        };
        let pages = doc.pages();
        for (i, page) in pages.iter().enumerate() {
            jobs.page_index.insert(page.reference.number, i as i64);
            jobs.roles.insert(page.reference.number);
            let page_dict = page.dict(doc);
            for annot in util::array(doc, &page_dict, "Annots").unwrap_or_default() {
                if let Object::Ref(a) = annot {
                    jobs.roles.insert(a.number);
                    if let Some(d) = dict_of(doc, a.number)
                        && let Some(Object::Ref(popup)) = d.get("Popup")
                    {
                        jobs.listed.insert((popup.number, a.number));
                    }
                }
            }
        }
        let catalog = doc
            .catalog()
            .and_then(|c| c.as_dict().cloned())
            .unwrap_or_default();
        if let Some(form) = util::dict(doc, &catalog, "AcroForm")
            && let Some(fields) = util::array(doc, &form, "Fields")
        {
            for item in fields {
                if let Object::Ref(r) = item {
                    jobs.index_field(doc, r.number, "", false, 0, 0);
                }
            }
        }
        let field_keys: Vec<u32> = jobs.fields.keys().copied().collect();
        jobs.roles.extend(field_keys);
        let widget_keys: Vec<u32> = jobs.widget_field.keys().copied().collect();
        jobs.roles.extend(widget_keys);
        jobs.index_tree(doc, &catalog);
        jobs.walk(doc);
        jobs
    }

    pub fn of(&self, number: u32) -> Vec<Job> {
        self.jobs
            .get(&number)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default()
    }

    fn index_field(
        &mut self,
        doc: &mut Document,
        number: u32,
        prefix: &str,
        inherited_signature: bool,
        depth: usize,
        parent: u32,
    ) {
        if depth > MAX_DEPTH || self.fields.len() > MAX_FIELDS {
            self.complete = false;
            return;
        }
        if self.fields.contains_key(&number) {
            return;
        }
        let Some(dict) = dict_of(doc, number) else {
            return;
        };
        let name = match util::text(doc, &dict, "T") {
            Some(partial) if prefix.is_empty() => partial,
            Some(partial) => format!("{prefix}.{partial}"),
            None => prefix.to_string(),
        };
        let signature = match util::name(doc, &dict, "FT") {
            Some(t) => t == "Sig",
            None => inherited_signature || self.sig_upwards(doc, &dict),
        };
        let has_value = !matches!(dict.get("V"), None | Some(Object::Null));
        self.fields.insert(
            number,
            FieldNode {
                number,
                name: name.clone(),
                is_signature: signature,
                has_value,
                parent,
            },
        );
        let Some(kids) = util::array(doc, &dict, "Kids") else {
            return;
        };
        for kid in kids {
            let Object::Ref(k) = kid else {
                continue;
            };
            self.listed.insert((k.number, number));
            if dict_of(doc, k.number).is_some_and(|c| !c.contains_key("T")) {
                self.widget_field.insert(k.number, number);
            } else {
                self.index_field(doc, k.number, &name, signature, depth + 1, number);
            }
        }
    }

    // A reader takes the type from the /Parent chain whether or not a /Kids array lists the field there (12.7.3.1).
    fn sig_upwards(&self, doc: &mut Document, field: &Dict) -> bool {
        let mut field = field.clone();
        for _ in 0..MAX_DEPTH {
            let Some(parent) = util::dict(doc, &field, "Parent") else {
                return false;
            };
            if let Some(t) = util::name(doc, &parent, "FT") {
                return t == "Sig";
            }
            field = parent;
        }
        false
    }

    // The nodes of the page tree are named by their pages' /Parent, which is not a use of them.
    fn index_tree(&mut self, doc: &mut Document, catalog: &Dict) {
        let mut pending: Vec<Option<Object>> = vec![catalog.get("Pages").cloned()];
        let mut visits = 0;
        while let Some(item) = pending.pop() {
            visits += 1;
            if visits > MAX_FIELDS {
                self.complete = false;
                return;
            }
            let Some(Object::Ref(r)) = item else {
                continue;
            };
            if !self.roles.insert(r.number) {
                continue;
            }
            let Some(node) = dict_of(doc, r.number) else {
                continue;
            };
            for kid in util::array(doc, &node, "Kids").unwrap_or_default() {
                if let Object::Ref(k) = &kid {
                    self.listed.insert((k.number, r.number));
                }
                pending.push(Some(kid));
            }
        }
    }

    fn walk(&mut self, doc: &mut Document) {
        let catalog = match doc.trailer().get("Root") {
            Some(Object::Ref(r)) => r.number,
            _ => 0,
        };
        let mut pending: Vec<(Object, Job, u32)> = vec![(
            Object::Dict(doc.trailer().clone()),
            Job::new(JobKind::Trailer),
            0,
        )];
        while let Some((value, context, from)) = pending.pop() {
            if self.seen.len() >= MAX_VISITS {
                self.complete = false;
                return;
            }
            match value {
                Object::Ref(r) => self.visit(doc, r.number, context, &mut pending),
                Object::Array(items) => {
                    let skip = usize::from(self.names_page(&items, context));
                    for item in items.into_iter().skip(skip) {
                        let job = self.element(doc, context, &item);
                        pending.push((item, job, from));
                    }
                }
                Object::Dict(dict) => {
                    for (key, item) in dict.entries() {
                        let key = key.text();
                        if names_fields(&dict, context, &key, item, catalog) {
                            continue;
                        }
                        let Some(mut next) = child(context, &key) else {
                            continue;
                        };
                        if next.kind == JobKind::Link
                            && key == "Parent"
                            && !matches!(item, Object::Ref(p) if self.listed.contains(&(from, p.number)))
                        {
                            next = Job::new(JobKind::Plain);
                        }
                        pending.push((item.clone(), next, from));
                    }
                }
                Object::Stream(stream) => pending.push((Object::Dict(stream.dict), context, from)),
                _ => {}
            }
        }
    }

    fn visit(
        &mut self,
        doc: &mut Document,
        number: u32,
        context: Job,
        pending: &mut Vec<(Object, Job, u32)>,
    ) {
        // The back links name pages, annotations and fields; what they name keeps its own job.
        let naming = context.kind == JobKind::Link;
        if (naming && self.roles.contains(&number)) || !self.seen.insert((number, context)) {
            return;
        }
        let job = if naming || context.kind == JobKind::Action {
            Job::new(JobKind::Plain)
        } else {
            context
        };
        self.jobs.entry(number).or_default().insert(job);
        if let Some(target) = doc.get(number) {
            pending.push((
                (*target).clone(),
                if context.kind == JobKind::Link {
                    job
                } else {
                    context
                },
                number,
            ));
        }
    }

    // A destination names its page (12.3.2.2) without using it.
    fn names_page(&self, items: &[Object], context: Job) -> bool {
        matches!(context.kind, JobKind::Plain | JobKind::Action)
            && matches!(items, [Object::Ref(page), Object::Name(n), ..]
                if matches!(n.text().as_str(), "XYZ" | "Fit" | "FitH" | "FitV" | "FitR" | "FitB" | "FitBH" | "FitBV")
                    && self.page_index.contains_key(&page.number))
    }

    // What an entry of an array is, given what the array is.
    fn element(&self, doc: &mut Document, context: Job, item: &Object) -> Job {
        let target = util::resolve_dict(doc, item);
        let number = match item {
            Object::Ref(r) => r.number,
            _ => 0,
        };
        match context.kind {
            JobKind::PageTree => {
                let leaf = target.as_ref().is_some_and(|t| {
                    util::name(doc, t, "Type").as_deref() == Some("Page") || !t.contains_key("Kids")
                });
                if leaf {
                    Job::with(
                        JobKind::Page,
                        0,
                        self.page_index.get(&number).copied().unwrap_or(-1),
                    )
                } else {
                    context
                }
            }
            JobKind::AnnotList => match &target {
                Some(t) if util::name(doc, t, "Subtype").as_deref() == Some("Widget") => {
                    let fallback = self.named_parent(t);
                    Job::with(
                        JobKind::Field,
                        self.owner_of(number, Some(t), fallback),
                        context.page,
                    )
                }
                _ => Job::with(JobKind::Comment, 0, context.page),
            },
            JobKind::FieldList => Job::with(
                JobKind::Field,
                self.owner_of(number, target.as_ref(), context.owner),
                context.page,
            ),
            _ => context,
        }
    }

    // A widget that is not a field of its own answers for the field above it only when it adds nothing a reader reads as its
    // own: a name, a type, flags or kids, or a /Parent that is not that field (12.7.3.1). Any other has no owner.
    fn owner_of(&self, number: u32, widget: Option<&Dict>, fallback: i64) -> i64 {
        if self.fields.contains_key(&number) {
            return i64::from(number);
        }
        let owner = self
            .widget_field
            .get(&number)
            .map_or(fallback, |f| i64::from(*f));
        let own = widget.is_none_or(|w| {
            w.contains_key("T")
                || w.contains_key("FT")
                || w.contains_key("Ff")
                || w.contains_key("Kids")
                || w.get("Parent")
                    .is_some_and(|p| !matches!(p, Object::Ref(r) if i64::from(r.number) == owner))
        });
        if own { -1 } else { owner }
    }

    // A widget that no field lists belongs to the field it names as its parent, so that it is judged with it.
    fn named_parent(&self, widget: &Dict) -> i64 {
        match widget.get("Parent") {
            Some(Object::Ref(p)) if self.fields.contains_key(&p.number) => i64::from(p.number),
            _ => -1,
        }
    }
}

// Plumbing that only names: the fields of a real SubmitForm or ResetForm action and the target of Hide, which are found
// under /A, /AA and /OpenAction (12.6.4), and the catalog a signature reference signs (12.8.1).
fn names_fields(dict: &Dict, context: Job, key: &str, item: &Object, catalog: u32) -> bool {
    let subtype = match dict.get("S") {
        Some(Object::Name(n)) => n.text(),
        _ => String::new(),
    };
    (context.kind == JobKind::Action
        && ((key == "Fields" && matches!(subtype.as_str(), "SubmitForm" | "ResetForm"))
            || (key == "T" && subtype == "Hide")))
        || (key == "Data"
            && dict.contains_key("TransformMethod")
            && matches!(item, Object::Ref(r) if r.number == catalog))
}

// What the value under a key of a dictionary is, given what the dictionary is; none for a key that leads nowhere.
fn child(context: Job, key: &str) -> Option<Job> {
    let Job { kind, owner, page } = context;
    Some(match kind {
        JobKind::Trailer => Job::new(match key {
            "Root" => JobKind::Catalog,
            "Info" => JobKind::Info,
            _ => JobKind::Plain,
        }),
        JobKind::Catalog => Job::new(match key {
            "Pages" => JobKind::PageTree,
            "Metadata" => JobKind::Info,
            "DSS" => JobKind::Dss,
            "AcroForm" => JobKind::Form,
            "StructTreeRoot" => JobKind::Structure,
            "OpenAction" | "AA" => JobKind::Action,
            _ => JobKind::Plain,
        }),
        JobKind::PageTree => match key {
            "Kids" => context,
            "Parent" => Job::new(JobKind::Link),
            _ => Job::new(JobKind::Content),
        },
        // Where the structure tree names a page, an annotation or a field (14.7.4.3), it does not use it.
        JobKind::Structure => {
            if matches!(key, "Pg" | "Obj") {
                Job::new(JobKind::Link)
            } else {
                context
            }
        }
        // A bead names its page (12.4.3).
        JobKind::Plain | JobKind::Content if key == "P" => Job::new(JobKind::Link),
        JobKind::Defaults => Job::with(
            JobKind::Defaults,
            if owner == 0 && key == "Font" { 1 } else { 2 },
            -1,
        ),
        JobKind::Page => match key {
            "Annots" => Job::with(JobKind::AnnotList, 0, page),
            "Parent" => Job::new(JobKind::Link),
            "AA" => Job::new(JobKind::Action),
            _ => Job::with(JobKind::Content, 0, page),
        },
        JobKind::Form => match key {
            "Fields" => Job::new(JobKind::FieldList),
            "DR" => Job::new(JobKind::Defaults),
            "CO" => return None,
            _ => Job::new(JobKind::Plain),
        },
        JobKind::Field => match key {
            "Kids" => Job::with(JobKind::FieldList, owner, page),
            "AP" => Job::with(JobKind::Appearance, owner, page),
            "V" => Job::with(JobKind::Value, owner, page),
            "Parent" | "P" | "Popup" | "IRT" => Job::new(JobKind::Link),
            "A" | "AA" => Job::new(JobKind::Action),
            _ => Job::new(JobKind::Plain),
        },
        JobKind::Comment => match key {
            "AP" => Job::with(JobKind::Appearance, 0, page),
            "Parent" | "P" | "Popup" | "IRT" => Job::new(JobKind::Link),
            "A" | "AA" => Job::new(JobKind::Action),
            _ => Job::new(JobKind::Plain),
        },
        JobKind::Plain if matches!(key, "A" | "AA" | "OpenAction") => Job::new(JobKind::Action),
        JobKind::Dss => dss_child(owner, key),
        JobKind::AnnotList | JobKind::FieldList => Job::new(JobKind::Plain),
        _ => context,
    })
}

// /DSS (depth 0) holds the lists and /VRI (1); /VRI holds an entry for each signature (2); an entry holds lists (3), as do the lists.
fn dss_child(depth: i64, key: &str) -> Job {
    match depth {
        0 if matches!(key, "Certs" | "OCSPs" | "CRLs") => Job::with(JobKind::Dss, 3, -1),
        0 if key == "VRI" => Job::with(JobKind::Dss, 1, -1),
        1 if key.len() == 40 && key.bytes().all(|b| b.is_ascii_hexdigit()) => {
            Job::with(JobKind::Dss, 2, -1)
        }
        2 if matches!(key, "Cert" | "OCSP" | "CRL" | "TS") => Job::with(JobKind::Dss, 3, -1),
        3 => Job::with(JobKind::Dss, 3, -1),
        _ => Job::new(JobKind::Plain),
    }
}
