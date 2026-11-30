//! Optional content groups (ISO 32000-1 8.11.2) as the default configuration shows them, and switching them on and off.

use std::collections::{HashMap, HashSet};

use lazy_pdf_syntax::{Dict, Document, Object, Ref};

use crate::util;

const MAX_LAYERS: usize = 100_000;
const MAX_DEPTH: usize = 16;

/// The name a layer without one shows.
pub const UNNAMED: &str = "Layer";

#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    pub reference: Ref,
    pub name: String,
    pub is_on: bool,
    pub locked: bool,
    pub intent: Option<String>,
}

/// A row of the layers panel (/Order): a layer, a label over children, or both.
#[derive(Debug, Clone, PartialEq)]
pub struct LayerNode {
    pub label: Option<String>,
    pub layer: Option<Layer>,
    pub children: Vec<LayerNode>,
}

/// The layers of a document under its default configuration (/OCProperties /D).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LayerSet {
    pub layers: Vec<Layer>,
    pub order: Vec<LayerNode>,
    pub radio_groups: Vec<Vec<Ref>>,
}

fn catalog_dict(doc: &mut Document) -> Option<Dict> {
    doc.catalog()?.as_dict().cloned()
}

fn numbers(doc: &mut Document, config: Option<&Dict>, key: &str) -> HashSet<u32> {
    let Some(items) = config.and_then(|c| util::array(doc, c, key)) else {
        return HashSet::new();
    };
    items
        .iter()
        .take(MAX_LAYERS)
        .filter_map(|i| match i {
            Object::Ref(r) => Some(r.number),
            _ => None,
        })
        .collect()
}

fn intent(doc: &mut Document, group: &Dict) -> Option<String> {
    let value = group.get("Intent")?;
    let shared = doc.resolve(value)?.into_shared();
    match &*shared {
        Object::Name(n) => Some(n.text()),
        Object::Array(a) => {
            let first = a.first()?;
            util::name_of(doc, first)
        }
        _ => None,
    }
}

/// The layers in /OCGs order and the tree of /Order (layers missing from it are appended at the top level). State
/// follows /BaseState, /ON and /OFF; /AS usage rules are not applied. Empty when the file has no layers.
pub fn read(doc: &mut Document) -> LayerSet {
    let Some(catalog) = catalog_dict(doc) else {
        return LayerSet::default();
    };
    let Some(properties) = util::dict(doc, &catalog, "OCProperties") else {
        return LayerSet::default();
    };
    let config = util::dict(doc, &properties, "D");
    let base_off = config
        .as_ref()
        .and_then(|c| util::name(doc, c, "BaseState"))
        .as_deref()
        == Some("OFF");
    let on = numbers(doc, config.as_ref(), "ON");
    let off = numbers(doc, config.as_ref(), "OFF");
    let locked = numbers(doc, config.as_ref(), "Locked");

    let mut layers: Vec<Layer> = Vec::new();
    let mut by_number: HashMap<u32, Layer> = HashMap::new();
    for item in util::array(doc, &properties, "OCGs")
        .unwrap_or_default()
        .iter()
        .take(MAX_LAYERS)
    {
        let Object::Ref(reference) = item else {
            continue;
        };
        if by_number.contains_key(&reference.number) {
            continue;
        }
        let Some(group) = util::resolve_dict(doc, item) else {
            continue;
        };
        let state = if base_off {
            on.contains(&reference.number)
        } else {
            !off.contains(&reference.number)
        };
        let layer = Layer {
            reference: *reference,
            name: util::text(doc, &group, "Name").unwrap_or_else(|| UNNAMED.to_string()),
            is_on: state,
            locked: locked.contains(&reference.number),
            intent: intent(doc, &group),
        };
        layers.push(layer.clone());
        by_number.insert(reference.number, layer);
    }

    let mut placed = HashSet::new();
    let mut order = Vec::new();
    if let Some(c) = config.as_ref()
        && let Some(tree) = util::array(doc, c, "Order")
    {
        let own = c.get("Order").and_then(number_of);
        order = nodes(
            doc,
            &tree,
            &by_number,
            &mut placed,
            &mut HashSet::new(),
            own,
            0,
        );
    }
    for layer in &layers {
        if !placed.contains(&layer.reference.number) {
            order.push(LayerNode {
                label: None,
                layer: Some(layer.clone()),
                children: Vec::new(),
            });
        }
    }
    let radio_groups = radio_groups(doc, config.as_ref(), &by_number);
    LayerSet {
        layers,
        order,
        radio_groups,
    }
}

// An array that lists itself, or that several arrays list, is read once: the tree is the file's, not a count of the
// ways to walk it.
fn nodes(
    doc: &mut Document,
    array: &[Object],
    layers: &HashMap<u32, Layer>,
    placed: &mut HashSet<u32>,
    visited: &mut HashSet<u32>,
    own: Option<u32>,
    depth: usize,
) -> Vec<LayerNode> {
    let mut out: Vec<LayerNode> = Vec::new();
    if depth > MAX_DEPTH || own.is_some_and(|n| !visited.insert(n)) {
        return out;
    }
    let mut after_row = false;
    for item in array.iter().take(MAX_LAYERS) {
        let resolved = doc.resolve(item).map(|v| v.into_shared());
        match resolved.as_deref() {
            Some(Object::Array(children)) => {
                // An array right after a layer or a label is that row's children; otherwise it is a group without a
                // name.
                let inner = nodes(
                    doc,
                    children,
                    layers,
                    placed,
                    visited,
                    number_of(item),
                    depth + 1,
                );
                match (after_row, out.last_mut()) {
                    (true, Some(last)) => last.children = inner,
                    _ => out.push(LayerNode {
                        label: None,
                        layer: None,
                        children: inner,
                    }),
                }
                after_row = false;
            }
            Some(Object::String(label)) => {
                out.push(LayerNode {
                    label: Some(crate::pdf_text::decode(&label.bytes)),
                    layer: None,
                    children: Vec::new(),
                });
                after_row = true;
            }
            _ => {
                if let Object::Ref(r) = item
                    && let Some(layer) = layers.get(&r.number)
                    && placed.insert(r.number)
                {
                    out.push(LayerNode {
                        label: None,
                        layer: Some(layer.clone()),
                        children: Vec::new(),
                    });
                    after_row = true;
                } else {
                    after_row = false;
                }
            }
        }
    }
    out
}

fn number_of(value: &Object) -> Option<u32> {
    match value {
        Object::Ref(r) => Some(r.number),
        _ => None,
    }
}

fn radio_groups(
    doc: &mut Document,
    config: Option<&Dict>,
    layers: &HashMap<u32, Layer>,
) -> Vec<Vec<Ref>> {
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    let mut budget = MAX_LAYERS as i64;
    let Some(groups) = config.and_then(|c| util::array(doc, c, "RBGroups")) else {
        return result;
    };
    for group in groups.iter().take(MAX_LAYERS) {
        if let Object::Ref(g) = group
            && !seen.insert(g.number)
        {
            continue;
        }
        let Some(members) = util::resolved(doc, group).and_then(|o| match o {
            Object::Array(a) => Some(a),
            _ => None,
        }) else {
            continue;
        };
        budget -= members.len() as i64;
        if budget < 0 {
            break;
        }
        let known: Vec<Ref> = members
            .iter()
            .filter_map(|m| match m {
                Object::Ref(r) if layers.contains_key(&r.number) => Some(*r),
                _ => None,
            })
            .collect();
        if known.len() >= 2 {
            result.push(known);
        }
    }
    result
}

/// Shows or hides a layer in the default configuration and writes /ON, /OFF and /BaseState anew: base state ON and the
/// hidden layers listed in /OFF. Turning a layer on turns off the others of its radio button group (/RBGroups).
/// Returns false for a layer the file does not list.
pub fn set_visible(doc: &mut Document, layer: Ref, visible: bool) -> bool {
    let current = read(doc);
    if current
        .layers
        .iter()
        .all(|l| l.reference.number != layer.number)
    {
        return false;
    }
    let mut off: HashSet<u32> = current
        .layers
        .iter()
        .filter(|l| !l.is_on)
        .map(|l| l.reference.number)
        .collect();
    if visible {
        off.remove(&layer.number);
        for group in &current.radio_groups {
            if group.iter().any(|r| r.number == layer.number) {
                off.extend(
                    group
                        .iter()
                        .map(|r| r.number)
                        .filter(|n| *n != layer.number),
                );
            }
        }
    } else {
        off.insert(layer.number);
    }
    let Some(Object::Ref(root)) = doc.trailer().get("Root").cloned() else {
        return false;
    };
    let root = root.number;
    let hidden: Vec<Object> = current
        .layers
        .iter()
        .filter(|l| off.contains(&l.reference.number))
        .map(|l| Object::Ref(l.reference))
        .collect();
    util::edit_path(doc, root, &["OCProperties", "D"], |config| {
        config.remove("BaseState");
        config.remove("ON");
        if hidden.is_empty() {
            config.remove("OFF");
        } else {
            config.insert("OFF", Object::Array(hidden.clone()));
        }
    });
    true
}
