//! Actions that run code, open other files or leave the document. They are taken out where they hang (/A, /AA,
//! /OpenAction, /Next), and the name tree of document scripts goes whole.

use std::collections::{HashMap, HashSet};

use lazy_pdf_syntax::{Dict, Document, Object};

use crate::edit::name;
use crate::graph::objects;
use crate::locate::{Loc, Node, catalog, dict_at, each_located, replace_at};
use crate::sanitize::data::name_tree;

const LEAVING: [&str; 10] = [
    "Launch",
    "GoToR",
    "GoToE",
    "ImportData",
    "SubmitForm",
    "Thread",
    "Movie",
    "Sound",
    "Rendition",
    "RichMediaExecute",
];
const KNOWN: [&str; 9] = [
    "GoTo",
    "Named",
    "SetOCGState",
    "Hide",
    "ResetForm",
    "Trans",
    "GoTo3DView",
    "JavaScript",
    "URI",
];
const MAX_LINKS: usize = 200_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Other,
    JavaScript,
    Uri,
    Launch,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Counts {
    pub java_script: usize,
    pub launch: usize,
    pub uri: usize,
}

pub fn kind(doc: &mut Document, action: &Dict) -> Kind {
    let Some(kind) = name(doc, action, "S") else {
        return Kind::Other;
    };
    if !KNOWN.contains(&kind.as_str()) && !LEAVING.contains(&kind.as_str()) {
        return Kind::Other;
    }
    if kind == "Rendition" && action.contains_key("JS") {
        return Kind::JavaScript;
    }
    match kind.as_str() {
        "JavaScript" => Kind::JavaScript,
        "URI" => Kind::Uri,
        k if LEAVING.contains(&k) => Kind::Launch,
        _ => Kind::Other,
    }
}

fn wanted(kind: Kind, scripts: bool, launch: bool, uri: bool) -> bool {
    match kind {
        Kind::JavaScript => scripts,
        Kind::Uri => uri,
        _ => launch,
    }
}

/// Counts, and with the options takes out, JavaScript, launching or leaving actions, and links to a URI; also counts
/// how many of each went.
pub fn run(doc: &mut Document, scripts: bool, launch: bool, uri: bool) -> (Counts, Counts) {
    let mut chains = Chains::new();
    let mut holders: Vec<(Loc, Dict)> = Vec::new();
    for (number, value) in objects(doc) {
        each_located(number, &value, &mut |d, loc| {
            if d.contains_key("OnInstantiate")
                || ["A", "OpenAction", "PA", "NA", "AA"]
                    .iter()
                    .any(|k| d.contains_key(k))
            {
                holders.push((loc.clone(), d.clone()));
            }
        });
    }
    for (loc, dict) in holders {
        let Some(dict) = dict_at(doc, &loc).or(Some(dict)) else {
            continue;
        };
        let holder = Node { loc, dict };
        if holder.dict.contains_key("OnInstantiate") {
            chains.found[0] += 1;
            if scripts {
                chains.taken[0] += 1;
                holder.edit(doc, |d| {
                    d.remove("OnInstantiate");
                });
            }
        }
        for key in ["A", "OpenAction", "PA", "NA"] {
            hang(doc, &mut chains, &holder, key, scripts, launch, uri);
        }
        let Some(triggers) = holder.child(doc, "AA") else {
            continue;
        };
        let names: Vec<String> = triggers
            .dict
            .live_entries()
            .map(|(k, _)| String::from_utf8_lossy(k.as_bytes()).into_owned())
            .collect();
        for key in names {
            let current = Node {
                loc: triggers.loc.clone(),
                dict: dict_at(doc, &triggers.loc).unwrap_or_default(),
            };
            hang(doc, &mut chains, &current, &key, scripts, launch, uri);
        }
        let after = dict_at(doc, &triggers.loc).unwrap_or_default();
        if after.is_empty()
            && let Some(fresh) = dict_at(doc, &holder.loc)
        {
            Node {
                loc: holder.loc.clone(),
                dict: fresh,
            }
            .edit(doc, |d| {
                d.remove("AA");
            });
        }
    }

    let names = catalog(doc).and_then(|c| c.child(doc, "Names"));
    // Pages a script can spawn (12.7.6) and slide shows are content only the viewer's scripting or presentation mode
    // reaches.
    for key in ["JavaScript", "Templates", "Pages", "AlternatePresentations"] {
        let Some(names_node) = names
            .as_ref()
            .and_then(|_| catalog(doc).and_then(|c| c.child(doc, "Names")))
        else {
            continue;
        };
        let Some(root) = names_node.dict.get(key).cloned() else {
            continue;
        };
        let entries = name_tree(doc, &root);
        let n = entries.len().max(1);
        chains.found[0] += n;
        if scripts {
            chains.taken[0] += n;
        }
        // What follows an entry is an action too; the entries themselves are counted above.
        for (_, value) in entries {
            if let Some((aloc, adict)) = resolve_node(doc, &value, None) {
                let all = |_: Kind| true;
                let own = |k: Kind| wanted(k, scripts, launch, uri);
                if scripts {
                    chains.filter(doc, &value, (aloc, adict), false, &all);
                } else {
                    chains.filter(doc, &value, (aloc, adict), false, &own);
                }
            }
        }
        if scripts {
            names_node.edit(doc, |d| {
                d.remove(key);
            });
        }
    }
    if let Some(form) = catalog(doc).and_then(|c| c.child(doc, "AcroForm"))
        && xfa_has_script(doc, form.dict.get("XFA"))
    {
        chains.found[0] += 1;
        if scripts {
            chains.taken[0] += 1;
            form.edit(doc, |d| {
                d.remove("XFA");
            });
        }
    }
    if let Some(root) = catalog(doc)
        && root.child(doc, "URI").is_some()
    {
        chains.found[2] += 1;
        if uri {
            chains.taken[2] += 1;
            root.edit(doc, |d| {
                d.remove("URI");
            });
        }
    }
    (
        Counts {
            java_script: chains.found[0],
            launch: chains.found[1],
            uri: chains.found[2],
        },
        Counts {
            java_script: chains.taken[0],
            launch: chains.taken[1],
            uri: chains.taken[2],
        },
    )
}

fn hang(
    doc: &mut Document,
    chains: &mut Chains,
    holder: &Node,
    key: &str,
    scripts: bool,
    launch: bool,
    uri: bool,
) {
    let Some(item) = holder.dict.get(key).cloned() else {
        return;
    };
    let Some((loc, action)) = resolve_node(doc, &item, Some(holder.loc.key(key))) else {
        return;
    };
    let want = |k: Kind| wanted(k, scripts, launch, uri);
    match chains.filter(doc, &item, (loc, action), true, &want) {
        Outcome::Unchanged => {}
        Outcome::Keep(new) | Outcome::Replace(new) => {
            holder.edit(doc, |d| {
                d.insert(key, new);
            });
        }
        Outcome::Remove => {
            holder.edit(doc, |d| {
                d.remove(key);
            });
        }
    }
}

fn follow(doc: &mut Document, entry: &Object) -> Option<(Option<u32>, std::sync::Arc<Object>)> {
    let mut number = None;
    let mut current = entry.clone();
    for _ in 0..32 {
        match &current {
            Object::Ref(r) => {
                number = Some(r.number);
                let next = doc.get(r.number)?;
                if matches!(*next, Object::Null) {
                    return None;
                }
                current = (*next).clone();
            }
            other => return Some((number, std::sync::Arc::new(other.clone()))),
        }
    }
    None
}

/// The action dictionary an entry stands for, with its place: an object of its own, or the direct dictionary at
/// `fallback`.
fn resolve_node(doc: &mut Document, entry: &Object, fallback: Option<Loc>) -> Option<(Loc, Dict)> {
    let (number, value) = follow(doc, entry)?;
    let Object::Dict(dict) = &*value else {
        return None;
    };
    match number {
        Some(n) => Some((Loc::object(n), dict.clone())),
        None => Some((fallback?, dict.clone())),
    }
}

pub enum Outcome {
    Unchanged,
    /// The action the holder names stays; this is what it names now.
    Keep(Object),
    Replace(Object),
    Remove,
}

struct Link {
    item: Object,
    target: Loc,
}

struct Chains {
    found: [usize; 3],
    taken: [usize; 3],
    budget: usize,
}

impl Chains {
    fn new() -> Chains {
        Chains {
            found: [0; 3],
            taken: [0; 3],
            budget: MAX_LINKS,
        }
    }

    /// Takes the actions `wanted` chooses out of the chain that starts at `root`, which `item` is as written. A root
    /// that is not `counted` is counted elsewhere and stays.
    fn filter(
        &mut self,
        doc: &mut Document,
        item: &Object,
        root: (Loc, Dict),
        counted: bool,
        wanted: &dyn Fn(Kind) -> bool,
    ) -> Outcome {
        let mut graph = Graph::default();
        graph.dicts.insert(root.0.clone(), root.1.clone());
        let mut raw: HashMap<Loc, Object> = HashMap::from([(root.0.clone(), item.clone())]);
        let mut order = vec![root.0.clone()];
        let mut gone: HashSet<Loc> = HashSet::new();
        let mut pending = vec![root.0.clone()];
        while let Some(at) = pending.pop() {
            let dict = graph.dicts[&at].clone();
            let k = kind(doc, &dict);
            if k != Kind::Other && (counted || at != root.0) {
                let slot = match k {
                    Kind::JavaScript => 0,
                    Kind::Launch => 1,
                    _ => 2,
                };
                // A rendition with a script is still a media action, and it goes under either option.
                let media =
                    k == Kind::JavaScript && name(doc, &dict, "S").as_deref() == Some("Rendition");
                self.found[slot] += 1;
                if media {
                    self.found[1] += 1;
                }
                if wanted(k) || (media && wanted(Kind::Launch)) {
                    gone.insert(at.clone());
                    self.taken[slot] += 1;
                    if media {
                        self.taken[1] += 1;
                    }
                }
            }
            for link in graph.chained(doc, &at) {
                if !raw.contains_key(&link.target) {
                    raw.insert(link.target.clone(), link.item.clone());
                    order.push(link.target.clone());
                    pending.push(link.target);
                }
            }
        }
        if gone.is_empty() {
            return Outcome::Unchanged;
        }

        let mut known: HashMap<Loc, Vec<Loc>> = HashMap::new();
        let survivors: Vec<Loc> = order
            .iter()
            .filter(|l| !gone.contains(*l))
            .cloned()
            .collect();
        // What each survivor that chains to an action that goes names instead: the survivors behind it.
        let mut next: HashMap<Loc, Vec<Loc>> = HashMap::new();
        for at in &survivors {
            let links = graph.chained(doc, at);
            if links.iter().any(|l| gone.contains(&l.target)) {
                let mut list: Vec<Loc> = Vec::new();
                for l in &links {
                    if gone.contains(&l.target) {
                        list.extend(self.surviving(doc, &mut graph, &l.target, &gone, &mut known));
                    } else {
                        list.push(l.target.clone());
                    }
                }
                let list = self.distinct(list);
                next.insert(at.clone(), list);
            }
        }
        let rebuild = Rebuild {
            raw: &raw,
            next: &next,
        };
        // Every survivor that is an object of its own is written back, and a direct one is carried inside what names it.
        for at in &survivors {
            if at.path.is_empty() {
                let new = rebuild.dict(doc, &mut graph, at, None, 0);
                if Some(&new) != graph.dicts.get(at) {
                    replace_at(doc, at, |_| new);
                }
            }
        }
        if !gone.contains(&root.0) {
            return Outcome::Keep(rebuild.render(doc, &mut graph, &root.0, 0));
        }
        let left = self.surviving(doc, &mut graph, &root.0, &gone, &mut known);
        match left.len() {
            0 => Outcome::Remove,
            1 => Outcome::Replace(rebuild.render(doc, &mut graph, &left[0], 0)),
            _ => {
                // A holder names one action. The first survivor may be named elsewhere too, so a copy carries the others.
                let first = left[0].clone();
                let mut list: Vec<Loc> = graph
                    .chained(doc, &first)
                    .into_iter()
                    .map(|l| l.target)
                    .collect();
                list.extend(left.into_iter().skip(1));
                let list = self.distinct(list);
                let head = rebuild.dict(doc, &mut graph, &first, Some(&list), 0);
                match doc.add(Object::Dict(head)) {
                    Ok(r) => Outcome::Replace(Object::Ref(r)),
                    Err(_) => Outcome::Remove,
                }
            }
        }
    }

    // Each action once, as many as the budget for links allows.
    fn distinct(&mut self, list: Vec<Loc>) -> Vec<Loc> {
        let mut out: Vec<Loc> = Vec::new();
        for l in list {
            if !out.contains(&l) {
                out.push(l);
            }
        }
        out.truncate(self.budget);
        self.budget -= out.len();
        out
    }

    // The actions that stay among those chained after this one, looking through the ones that go.
    fn surviving(
        &mut self,
        doc: &mut Document,
        graph: &mut Graph,
        from: &Loc,
        gone: &HashSet<Loc>,
        known: &mut HashMap<Loc, Vec<Loc>>,
    ) -> Vec<Loc> {
        if let Some(found) = known.get(from) {
            return found.clone();
        }
        let mut found: Vec<Loc> = Vec::new();
        let mut listed: HashSet<Loc> = HashSet::new();
        let mut visited: HashSet<Loc> = HashSet::from([from.clone()]);
        let mut pending: Vec<Loc> = Vec::new();
        self.expand(doc, graph, from, &mut pending);
        while let Some(action) = pending.pop() {
            if self.budget == 0 {
                break;
            }
            if !gone.contains(&action) {
                if listed.insert(action.clone()) {
                    found.push(action);
                }
            } else if visited.insert(action.clone()) {
                self.expand(doc, graph, &action, &mut pending);
            }
        }
        known.insert(from.clone(), found.clone());
        found
    }

    fn expand(
        &mut self,
        doc: &mut Document,
        graph: &mut Graph,
        action: &Loc,
        pending: &mut Vec<Loc>,
    ) {
        let links = graph.chained(doc, action);
        self.budget = self.budget.saturating_sub(links.len());
        for l in links.iter().rev() {
            pending.push(l.target.clone());
        }
    }
}

#[derive(Default)]
struct Graph {
    dicts: HashMap<Loc, Dict>,
    links: HashMap<Loc, Vec<(Object, Loc)>>,
    /// The actions whose /Next is an array, written directly or as an object of its own.
    array_next: HashSet<Loc>,
}

impl Graph {
    fn chained(&mut self, doc: &mut Document, at: &Loc) -> Vec<Link> {
        if let Some(cached) = self.links.get(at) {
            return cached
                .iter()
                .map(|(i, t)| Link {
                    item: i.clone(),
                    target: t.clone(),
                })
                .collect();
        }
        let action = self.dicts.get(at).cloned().unwrap_or_default();
        let mut found: Vec<(Object, Loc)> = Vec::new();
        if let Some(next) = action.get("Next") {
            let own = at.key("Next");
            match follow(doc, next) {
                Some((_, value)) if matches!(&*value, Object::Dict(_)) => {
                    if let Some((loc, dict)) = resolve_node(doc, next, Some(own)) {
                        self.dicts.insert(loc.clone(), dict);
                        found.push((next.clone(), loc));
                    }
                }
                Some((number, value)) => {
                    if let Object::Array(items) = &*value {
                        self.array_next.insert(at.clone());
                        let base = number.map_or(own, Loc::object);
                        for (i, item) in items.iter().enumerate() {
                            if let Some((loc, dict)) = resolve_node(doc, item, Some(base.index(i)))
                            {
                                self.dicts.insert(loc.clone(), dict);
                                found.push((item.clone(), loc));
                            }
                        }
                    }
                }
                None => {}
            }
        }
        self.links.insert(at.clone(), found.clone());
        found
            .into_iter()
            .map(|(item, target)| Link { item, target })
            .collect()
    }
}

struct Rebuild<'a> {
    raw: &'a HashMap<Loc, Object>,
    next: &'a HashMap<Loc, Vec<Loc>>,
}

const MAX_NEST: usize = 128;

impl Rebuild<'_> {
    // What a link to the action is written as: an object stays a reference (it is written back on its own), a direct
    // action is rebuilt where it sits.
    fn render(&self, doc: &mut Document, graph: &mut Graph, at: &Loc, depth: usize) -> Object {
        match self.raw.get(at) {
            Some(Object::Ref(r)) => Object::Ref(*r),
            _ => Object::Dict(self.dict(doc, graph, at, None, depth)),
        }
    }

    // The action with its /Next naming what the survivors behind it are; `list` names them when the caller knows them.
    fn dict(
        &self,
        doc: &mut Document,
        graph: &mut Graph,
        at: &Loc,
        list: Option<&[Loc]>,
        depth: usize,
    ) -> Dict {
        let base = graph.dicts.get(at).cloned().unwrap_or_default();
        if depth > MAX_NEST {
            // Too deep to carry on: what follows is dropped, which is safe, and not kept, which would not be.
            let mut copy = Dict::new();
            for (k, v) in base.live_entries() {
                if !k.is("Next") {
                    copy.add(k.clone(), v.clone());
                }
            }
            return copy;
        }
        let links = graph.chained(doc, at);
        let targets: Vec<Loc> = match list.or_else(|| self.next.get(at).map(Vec::as_slice)) {
            Some(list) => list.to_vec(),
            None => {
                if links.iter().all(|l| matches!(l.item, Object::Ref(_))) {
                    return base;
                }
                links.iter().map(|l| l.target.clone()).collect()
            }
        };
        let items: Vec<Object> = targets
            .iter()
            .map(|t| self.render(doc, graph, t, depth + 1))
            .collect();
        let was_array = graph.array_next.contains(at);
        let value = if items.is_empty() {
            None
        } else if items.len() == 1 && !was_array {
            Some(items[0].clone())
        } else {
            Some(Object::Array(items))
        };
        let mut copy = Dict::new();
        let mut placed = false;
        for (k, v) in base.live_entries() {
            if k.is("Next") {
                if let Some(value) = &value {
                    copy.add(k.clone(), value.clone());
                }
                placed = true;
            } else {
                copy.add(k.clone(), v.clone());
            }
        }
        if !placed && let Some(value) = value {
            copy.insert("Next", value);
        }
        copy
    }
}

fn xfa_has_script(doc: &mut Document, xfa: Option<&Object>) -> bool {
    let Some(xfa) = xfa else { return false };
    let parts: Vec<Object> = match doc.resolve(xfa).map(|v| v.into_shared()).as_deref() {
        Some(Object::Array(items)) => items.clone(),
        Some(_) => vec![xfa.clone()],
        None => return false,
    };
    for part in &parts {
        if let Some(Object::Stream(stream)) = doc.resolve(part).map(|v| v.into_shared()).as_deref()
            && let Ok(data) = doc.stream_data(stream)
        {
            let lower: Vec<u8> = data.iter().map(u8::to_ascii_lowercase).collect();
            if lower.windows(7).any(|w| w == b"<script") {
                return true;
            }
        }
    }
    false
}
