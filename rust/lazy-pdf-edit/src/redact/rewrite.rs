//! Applies what a scan found to the bytes of a content stream. Everything the scan did not touch is copied as it was. A
//! form that has to change is copied, the copy edited and the call to it pointed at the copy, so other uses of the form
//! keep what they show.

use std::collections::{HashMap, HashSet};

use lazy_pdf_fonts::{ContentOperation, parse_content, parse_content_limited};
use lazy_pdf_syntax::{Dict, Document, Object};

use super::geometry::Pt;
use super::scan::{Edit, Node};
use super::walk::{LISTS, MAX_SIZE, Walker};
use super::{image, paths};
use crate::editor::patch::{ShowItem, ShowPatch, Splice, apply};
use crate::resources;

const MAX_FORM_OPERATIONS: usize = 1_000_000;
// What a form is drawn from (8.10); /AF, /Metadata, /PieceInfo, /OPI and the like are not copied along.
const FORM_KEPT: [&str; 10] = [
    "Type",
    "Subtype",
    "FormType",
    "BBox",
    "Matrix",
    "Resources",
    "Group",
    "OC",
    "StructParent",
    "StructParents",
];
const CONSTRUCTION: [&str; 7] = ["m", "l", "c", "v", "y", "h", "re"];
const PAINTS: [&str; 10] = ["S", "s", "f", "F", "f*", "B", "B*", "b", "b*", "n"];

/// The rewrite could not be made to match what the scan saw.
#[derive(Debug)]
pub struct Mismatch;

pub struct Rewriter<'a> {
    pub doc: &'a mut Document,
    pub nodes: &'a [Node],
    pub tree: &'a HashSet<u32>,
    /// The pictures and forms that were copied or dropped, by object number, and the masks of those pictures: an item
    /// that still names the original would keep it in the file.
    pub replaced: HashSet<u32>,
    /// How many placements were removed whole because the picture could not be cut.
    pub whole_images: usize,
}

/// A resource dictionary of one's own to add names to: the categories are copied, what they point at is shared.
pub fn private(doc: &mut Document, resources: Option<Dict>) -> Dict {
    let mut copy = resources.unwrap_or_default();
    let keys: Vec<String> = copy.entries().iter().map(|(k, _)| k.text()).collect();
    for key in keys {
        if let Some(Object::Dict(category)) = copy
            .get(&key)
            .and_then(|v| doc.resolve(v))
            .map(|v| v.into_shared())
            .as_deref()
        {
            let category = category.clone();
            copy.insert(&key, Object::Dict(category));
        }
    }
    copy
}

pub fn has_edits(nodes: &[Node], index: usize) -> bool {
    let n = &nodes[index];
    !n.edits.is_empty()
        || !n.dirty_marked.is_empty()
        || n.children.values().any(|&c| has_edits(nodes, c))
}

impl Rewriter<'_> {
    /// The new content of the stream. `owner` is the page or form dictionary that gets the private resources.
    pub fn rewrite(
        &mut self,
        index: usize,
        source: &[u8],
        owner: &mut Dict,
        inherited: Option<Dict>,
        is_form: bool,
    ) -> Result<Vec<u8>, Mismatch> {
        let node = &self.nodes[index];
        let operations = if is_form {
            parse_content_limited(source, MAX_FORM_OPERATIONS).map_err(|_| Mismatch)?
        } else {
            parse_content(source)
        };
        let own = owner
            .get("Resources")
            .and_then(|_| self.doc.dict_of(owner, "Resources"))
            .or(inherited);
        let mut resources = private(self.doc, own);
        let mut splices: Vec<Splice> = Vec::new();

        for (&at, edit) in &node.edits {
            let op = operations.get(at).ok_or(Mismatch)?;
            match edit {
                Edit::Delete => push(&mut splices, op, String::new()),
                Edit::Surround { before, after } => {
                    let mut bytes = before.clone().into_bytes();
                    bytes.extend_from_slice(&source[op.start..op.end]);
                    bytes.extend_from_slice(after.as_bytes());
                    splices.push(Splice {
                        start: op.start,
                        end: op.end,
                        bytes,
                    });
                }
                Edit::Text(removed) => {
                    let mut patch = ShowPatch::new(op.clone());
                    // The patch writes one shift for a run of removed glyphs.
                    let mut run: Option<(usize, usize, usize, f64)> = None;
                    let flush =
                        |patch: &mut ShowPatch, run: &mut Option<(usize, usize, usize, f64)>| {
                            if let Some((element, start, end, adjust)) = run.take() {
                                patch.cut(element, start, end);
                                if adjust != 0.0 {
                                    patch.insert(element, start, vec![ShowItem::Shift(adjust)]);
                                }
                            }
                        };
                    for (&(element, offset), &(length, adjust)) in removed {
                        match run {
                            Some((e, start, end, total)) if e == element && end == offset => {
                                run = Some((e, start, offset + length, total + adjust));
                            }
                            _ => {
                                flush(&mut patch, &mut run);
                                run = Some((element, offset, offset + length, adjust));
                            }
                        }
                    }
                    flush(&mut patch, &mut run);
                    let splice = patch.compile();
                    splices.push(splice);
                }
                Edit::Path {
                    clips,
                    ctm,
                    remains,
                } => rewrite_path(&operations, at, *clips, ctm, remains, &mut splices),
                Edit::Image {
                    image: stream,
                    areas,
                    matrix,
                } => {
                    let Object::Stream(s) = &**stream else {
                        return Err(Mismatch);
                    };
                    self.replaced.insert(s.number);
                    for mask in super::walk::masks(self.doc, s, 0) {
                        if let Object::Stream(m) = &*mask {
                            self.replaced.insert(m.number);
                        }
                    }
                    match image::redact(self.doc, s, areas, matrix) {
                        Some(reference) => {
                            let name = resources::add(
                                self.doc,
                                &mut resources,
                                "XObject",
                                Object::Ref(reference),
                                "Rd",
                            );
                            push(&mut splices, op, format!("{} Do", Object::name(&name)));
                        }
                        None => {
                            self.whole_images += 1;
                            push(&mut splices, op, String::new());
                        }
                    }
                }
            }
        }

        for (&at, &child) in &node.children {
            if !has_edits(self.nodes, child) {
                continue;
            }
            let op = operations.get(at).ok_or(Mismatch)?;
            let Some(form) = self.nodes[child].form.clone() else {
                continue;
            };
            let Object::Stream(stream) = &*form else {
                continue;
            };
            self.replaced.insert(stream.number);
            let mut copy = Dict::new();
            for key in FORM_KEPT {
                if let Some(value) = stream.dict.get(key) {
                    copy.insert(key, value.clone());
                }
            }
            let rebuilt = match self.doc.stream_data_limited(stream, MAX_SIZE, true) {
                Ok(data) => self.rewrite(child, &data, &mut copy, Some(resources.clone()), true),
                Err(_) => Err(Mismatch),
            };
            let Ok(bytes) = rebuilt else {
                splices.push(Splice {
                    start: op.start,
                    end: op.end,
                    bytes: Vec::new(),
                });
                continue;
            };
            let bytes = drop_idle_fonts(&bytes);
            {
                let mut walk = Walker::new(self.doc, self.tree);
                if walk.content(&copy, &bytes) {
                    let reads = walk.reads.clone();
                    drop(walk);
                    rebuild(self.doc, &mut copy, &reads);
                }
            }
            copy.insert("Filter", Object::name("FlateDecode"));
            copy.remove("DecodeParms");
            let data = miniz_oxide::deflate::compress_to_vec_zlib(&bytes, 6);
            let Ok(reference) = self
                .doc
                .add(Object::Stream(lazy_pdf_syntax::Stream::in_memory(
                    copy, data,
                )))
            else {
                return Err(Mismatch);
            };
            let name = resources::add(
                self.doc,
                &mut resources,
                "XObject",
                Object::Ref(reference),
                "Rd",
            );
            splices.push(Splice {
                start: op.start,
                end: op.end,
                bytes: format!("{} Do", Object::name(&name)).into_bytes(),
            });
        }

        for at in node.dirty_marked.keys() {
            let op = operations.get(*at).ok_or(Mismatch)?;
            if op.operands.len() < 2 {
                continue;
            }
            // Only the number that ties the sequence to the tag tree stays: any other key may describe what was taken
            // out.
            let mut plain = Dict::new();
            if let Some(Object::Dict(d)) = op.operands.get(1)
                && let Some(mcid) = d.get("MCID")
            {
                plain.insert("MCID", mcid.clone());
            } else if let Some(mcid) = node.dirty_marked.get(at).and_then(|d| d.get("MCID")) {
                plain.insert("MCID", mcid.clone());
            }
            splices.push(Splice {
                start: op.start,
                end: op.end,
                bytes: format!("{} {} BDC", op.operands[0], plain).into_bytes(),
            });
        }
        // A point has no extent to say what it describes, so on a stream that lost something none keeps a
        // description.
        if has_edits(self.nodes, index) {
            for op in operations.iter().filter(|o| {
                o.operator == "DP"
                    && matches!(
                        o.operands.as_slice(),
                        [Object::Name(_), Object::Dict(_) | Object::Name(_)]
                    )
            }) {
                splices.push(Splice {
                    start: op.start,
                    end: op.end,
                    bytes: format!("{} {} DP", op.operands[0], Dict::new()).into_bytes(),
                });
            }
        }

        owner.insert("Resources", Object::Dict(resources));
        splices.sort_by_key(|s| s.start);
        Ok(apply(source, &splices))
    }
}

// The construction operators of the path go one by one: colour and state operators may sit between them and the paint,
// and have to stay. The new outline is written where the paint was. The rule of a clip is the one of its own W or W*,
// not of the paint operator that follows (8.5.4).
fn rewrite_path(
    operations: &[ContentOperation],
    index: usize,
    clips: bool,
    ctm: &lazy_pdf_fonts::Matrix,
    remains: &[Vec<Pt>],
    splices: &mut Vec<Splice>,
) {
    let paint = &operations[index];
    let mut even_odd = false;
    let mut i = index;
    while i > 0 {
        i -= 1;
        let name = operations[i].operator.as_str();
        if PAINTS.contains(&name) {
            break;
        }
        if !CONSTRUCTION.contains(&name) && !matches!(name, "W" | "W*") {
            continue;
        }
        even_odd |= name == "W*";
        splices.push(Splice {
            start: operations[i].start,
            end: operations[i].end,
            bytes: Vec::new(),
        });
    }
    let mut text = String::new();
    if let Some(back) = ctm.invert() {
        let moved: Vec<Vec<Pt>> = remains
            .iter()
            .map(|p| p.iter().map(|q| back.transform(q.0, q.1)).collect())
            .collect();
        text = paths::polygons(&moved);
    }
    if clips {
        // A clip with nothing left of it still has to clip: to a point, so that what it guarded stays hidden.
        if text.is_empty() {
            text = "0 0 m\n0 0 l\nh\n".to_string();
        }
        text.push_str(if even_odd { "W*" } else { "W" });
        text.push_str(" n");
    } else if !text.is_empty() {
        text.push_str(&paint.operator);
    }
    splices.push(Splice {
        start: paint.start,
        end: paint.end,
        bytes: text.into_bytes(),
    });
}

/// Gives `owner` resources that hold the entries the walk found its content to use, however deep (a form without
/// resources of its own reads the names of the one around it), and nothing else.
pub fn rebuild(doc: &mut Document, owner: &mut Dict, reads: &HashSet<(usize, String, String)>) {
    let old = doc.dict_of(owner, "Resources");
    let mut fresh = Dict::new();
    if let Some(old) = &old {
        for category in LISTS {
            let Some(list) = doc.dict_of(old, category) else {
                continue;
            };
            let mut kept = Dict::new();
            for (name, value) in list.entries() {
                if reads.contains(&(0, category.to_string(), name.text())) {
                    kept.add(name.clone(), value.clone());
                }
            }
            if !kept.is_empty() {
                fresh.insert(category, Object::Dict(kept));
            }
        }
        // Names only, written in place: an object behind /ProcSet could be anything.
        if let Some(Object::Array(items)) = old
            .get("ProcSet")
            .and_then(|p| doc.resolve(p))
            .map(|v| v.into_shared())
            .as_deref()
        {
            let names: Vec<Object> = items
                .iter()
                .filter_map(
                    |i| match doc.resolve(i).map(|v| v.into_shared()).as_deref() {
                        Some(Object::Name(n)) => Some(Object::Name(n.clone())),
                        _ => None,
                    },
                )
                .collect();
            fresh.insert("ProcSet", Object::Array(names));
        }
    }
    owner.insert("Resources", Object::Dict(fresh));
}

/// Takes out the font selections nothing is shown or painted after, until the font is chosen again or the saved state
/// it was chosen in is restored. What a removed text left behind would otherwise keep its font, and the font's
/// character map, in the file.
pub fn drop_idle_fonts(content: &[u8]) -> Vec<u8> {
    let operations = parse_content(content);
    let mut idle: Vec<&ContentOperation> = Vec::new();
    for (i, op) in operations.iter().enumerate() {
        if op.operator != "Tf" {
            continue;
        }
        let mut live = false;
        let mut depth = 0i64;
        let mut j = i + 1;
        while j < operations.len() && !live {
            match operations[j].operator.as_str() {
                "Tj" | "TJ" | "'" | "\"" | "Do" => live = true,
                "Tf" if depth == 0 => break,
                "q" => depth += 1,
                "Q" => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                _ => {}
            }
            j += 1;
        }
        if !live {
            idle.push(op);
        }
    }
    if idle.is_empty() {
        return content.to_vec();
    }
    let mut out = Vec::with_capacity(content.len());
    let mut at = 0;
    for op in idle {
        out.extend_from_slice(&content[at..op.start]);
        // The operator may not run into what follows.
        out.push(b'\n');
        at = op.end;
    }
    out.extend_from_slice(&content[at..]);
    out
}

pub fn count_masks(doc: &mut Document, image: &Object, edited: &mut HashMap<u32, i64>) {
    if let Object::Stream(s) = image {
        for mask in super::walk::masks(doc, s, 0) {
            if let Object::Stream(m) = &*mask {
                *edited.entry(m.number).or_insert(0) += 1;
            }
        }
    }
}

fn push(splices: &mut Vec<Splice>, op: &ContentOperation, text: String) {
    splices.push(Splice {
        start: op.start,
        end: op.end,
        bytes: text.into_bytes(),
    });
}
