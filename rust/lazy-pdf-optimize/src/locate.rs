//! Where a dictionary sits: the object that holds it and the keys and positions from there. A dictionary written
//! directly has no number of its own, so this is the only identity it has; one that is an object is its own place.

use lazy_pdf_syntax::{Dict, Document, Name, Object};

use crate::graph::MAX_DEPTH;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Step {
    Key(Vec<u8>),
    Index(usize),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Loc {
    pub number: u32,
    pub path: Vec<Step>,
}

impl Loc {
    pub fn object(number: u32) -> Loc {
        Loc {
            number,
            path: Vec::new(),
        }
    }

    pub fn index(&self, at: usize) -> Loc {
        let mut path = self.path.clone();
        path.push(Step::Index(at));
        Loc {
            number: self.number,
            path,
        }
    }

    pub fn key(&self, key: &str) -> Loc {
        let mut path = self.path.clone();
        path.push(Step::Key(key.as_bytes().to_vec()));
        Loc {
            number: self.number,
            path,
        }
    }
}

/// Calls `visit` on every dictionary inside object `number`, a stream's own included, with its place.
pub fn each_located(number: u32, root: &Object, visit: &mut dyn FnMut(&Dict, &Loc)) {
    fn go(value: &Object, loc: &mut Loc, depth: usize, visit: &mut dyn FnMut(&Dict, &Loc)) {
        if depth > MAX_DEPTH {
            return;
        }
        match value {
            Object::Stream(s) => entries(&s.dict, loc, depth, visit),
            Object::Dict(d) => entries(d, loc, depth, visit),
            Object::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    loc.path.push(Step::Index(i));
                    go(item, loc, depth + 1, visit);
                    loc.path.pop();
                }
            }
            _ => {}
        }
    }
    fn entries(dict: &Dict, loc: &mut Loc, depth: usize, visit: &mut dyn FnMut(&Dict, &Loc)) {
        visit(dict, loc);
        for (key, value) in dict.live_entries() {
            loc.path.push(Step::Key(key.as_bytes().to_vec()));
            go(value, loc, depth + 1, visit);
            loc.path.pop();
        }
    }
    let mut loc = Loc::object(number);
    go(root, &mut loc, 0, visit);
}

/// Replaces the dictionary at `loc` with what `edit` makes of it.
pub fn replace_at(doc: &mut Document, loc: &Loc, edit: impl FnOnce(&Dict) -> Dict) -> bool {
    fn go(
        value: &Object,
        path: &[Step],
        edit: &mut Option<impl FnOnce(&Dict) -> Dict>,
    ) -> Option<Object> {
        let Some((first, rest)) = path.split_first() else {
            return match value {
                Object::Dict(d) => Some(Object::Dict((edit.take()?)(d))),
                Object::Stream(s) => {
                    let mut copy = s.clone();
                    copy.dict = (edit.take()?)(&s.dict);
                    Some(Object::Stream(copy))
                }
                _ => None,
            };
        };
        match (value, first) {
            (Object::Dict(d), Step::Key(k)) => Some(Object::Dict(with_key(d, k, rest, edit)?)),
            (Object::Stream(s), Step::Key(k)) => {
                let mut copy = s.clone();
                copy.dict = with_key(&s.dict, k, rest, edit)?;
                Some(Object::Stream(copy))
            }
            (Object::Array(items), Step::Index(i)) => {
                let new = go(items.get(*i)?, rest, edit)?;
                let mut copy = items.clone();
                copy[*i] = new;
                Some(Object::Array(copy))
            }
            _ => None,
        }
    }
    fn with_key(
        dict: &Dict,
        key: &[u8],
        rest: &[Step],
        edit: &mut Option<impl FnOnce(&Dict) -> Dict>,
    ) -> Option<Dict> {
        let new = go(dict.get_bytes(key)?, rest, edit)?;
        let mut copy = Dict::new();
        for (k, v) in dict.live_entries() {
            if k.as_bytes() == key {
                copy.add(Name(k.0.clone()), new.clone());
            } else {
                copy.add(k.clone(), v.clone());
            }
        }
        Some(copy)
    }
    let Some(object) = doc.get(loc.number) else {
        return false;
    };
    let mut edit = Some(edit);
    match go(&object, &loc.path, &mut edit) {
        Some(new) => {
            doc.set(loc.number, new);
            true
        }
        None => false,
    }
}

/// The /Resources of the dictionary at `owner`, with its place: an object of its own, or a direct value under the owner.
pub fn resources_of(doc: &mut Document, owner: &Loc, dict: &Dict) -> Option<(Loc, Dict)> {
    table_of(doc, owner, dict, "Resources")
}

/// The dictionary under `key` of the one at `owner`, with its place.
pub fn table_of(doc: &mut Document, owner: &Loc, dict: &Dict, key: &str) -> Option<(Loc, Dict)> {
    match dict.get(key)? {
        Object::Dict(d) => Some((owner.key(key), d.clone())),
        Object::Ref(r) => {
            let mut at = *r;
            // A reference to a reference is followed to the object that holds the dictionary.
            for _ in 0..8 {
                match &*doc.get(at.number)? {
                    Object::Dict(d) => return Some((Loc::object(at.number), d.clone())),
                    Object::Ref(next) => at = *next,
                    _ => return None,
                }
            }
            None
        }
        _ => None,
    }
}

/// A page's resources: its own, or those of the nearest node above that has any.
pub fn page_resources(doc: &mut Document, number: u32) -> Option<(Loc, Dict)> {
    let mut at = number;
    for _ in 0..MAX_DEPTH {
        let object = doc.get(at)?;
        let Object::Dict(dict) = &*object else {
            return None;
        };
        let loc = Loc::object(at);
        if let Some(found) = resources_of(doc, &loc, dict) {
            return Some(found);
        }
        match dict.get("Parent") {
            Some(Object::Ref(parent)) => at = parent.number,
            _ => return None,
        }
    }
    None
}

/// Calls `visit` on every reference inside object `number` with the place of the dictionary or array that holds it.
pub fn each_ref(number: u32, root: &Object, visit: &mut dyn FnMut(&Loc, &lazy_pdf_syntax::Ref)) {
    fn go(
        value: &Object,
        loc: &mut Loc,
        depth: usize,
        visit: &mut dyn FnMut(&Loc, &lazy_pdf_syntax::Ref),
    ) {
        if depth > MAX_DEPTH {
            return;
        }
        let dict = match value {
            Object::Stream(s) => Some(&s.dict),
            Object::Dict(d) => Some(d),
            _ => None,
        };
        if let Some(dict) = dict {
            for (key, child) in dict.live_entries() {
                step(child, Step::Key(key.as_bytes().to_vec()), loc, depth, visit);
            }
        } else if let Object::Array(items) = value {
            for (i, child) in items.iter().enumerate() {
                step(child, Step::Index(i), loc, depth, visit);
            }
        }
    }
    fn step(
        child: &Object,
        at: Step,
        loc: &mut Loc,
        depth: usize,
        visit: &mut dyn FnMut(&Loc, &lazy_pdf_syntax::Ref),
    ) {
        if let Object::Ref(r) = child {
            visit(loc, r);
        } else {
            loc.path.push(at);
            go(child, loc, depth + 1, visit);
            loc.path.pop();
        }
    }
    let mut loc = Loc::object(number);
    go(root, &mut loc, 0, visit);
}

/// The value at `path` inside `root`, through direct containers only.
pub fn value_at<'a>(root: &'a Object, path: &[Step]) -> Option<&'a Object> {
    let mut current = root;
    for step in path {
        current = match (current, step) {
            (Object::Dict(d), Step::Key(k)) => d.get_bytes(k)?,
            (Object::Stream(s), Step::Key(k)) => s.dict.get_bytes(k)?,
            (Object::Array(items), Step::Index(i)) => items.get(*i)?,
            _ => return None,
        };
    }
    Some(current)
}

/// The dictionary at `loc`, read through the document.
pub fn dict_at(doc: &mut Document, loc: &Loc) -> Option<Dict> {
    let object = doc.get(loc.number)?;
    match value_at(&object, &loc.path)? {
        Object::Dict(d) => Some(d.clone()),
        Object::Stream(s) => Some(s.dict.clone()),
        _ => None,
    }
}

/// A dictionary with the place it sits at.
#[derive(Debug, Clone)]
pub struct Node {
    pub loc: Loc,
    pub dict: Dict,
}

impl Node {
    /// The dictionary under `key`, followed through a reference.
    pub fn child(&self, doc: &mut Document, key: &str) -> Option<Node> {
        table_of(doc, &self.loc, &self.dict, key).map(|(loc, dict)| Node { loc, dict })
    }

    /// Changes the dictionary where it sits; this node is out of date afterwards.
    pub fn edit(&self, doc: &mut Document, change: impl FnOnce(&mut Dict)) -> bool {
        replace_at(doc, &self.loc, |d| {
            let mut copy = d.clone();
            change(&mut copy);
            copy
        })
    }
}

/// The catalog.
pub fn catalog(doc: &mut Document) -> Option<Node> {
    let number = crate::edit::root_number(doc)?;
    let loc = Loc::object(number);
    let dict = dict_at(doc, &loc)?;
    Some(Node { loc, dict })
}
