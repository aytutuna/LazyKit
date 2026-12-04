//! An Office Open XML package on top of the zip reader: content types, relationships and parsed parts. Part names are
//! absolute (no leading slash), relationship targets are resolved against their source part, and external targets
//! are never followed.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

use crate::error::{Error, Result};
use crate::xml::{self, Element, XmlLimits};
use crate::zip::{ZipLimits, ZipReader};

const TREE_BYTES: u64 = 192 << 20;

pub const CONTENT_TYPES_NS: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
pub const RELATIONSHIPS_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
pub const OFFICE_DOCUMENT: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";

#[derive(Debug, Clone)]
pub struct Relationship {
    pub id: String,
    pub kind: String,
    pub target: String,
}

pub struct OpcPackage<'a> {
    zip: ZipReader<'a>,
    defaults: HashMap<String, String>,
    overrides: HashMap<String, String>,
    parsed: RefCell<HashMap<String, Arc<Element>>>,
    /// What the parsed parts may still cost together: a fixed share plus a few times the file.
    tree_left: Cell<u64>,
}

impl<'a> OpcPackage<'a> {
    pub fn open(data: &'a [u8], limits: &ZipLimits) -> Result<OpcPackage<'a>> {
        let zip = ZipReader::open(data, limits)?;
        if !zip.contains("[Content_Types].xml") {
            return Err(Error::damaged(
                "The file is not an Office document: it has no [Content_Types].xml.",
            ));
        }
        let mut package = OpcPackage {
            zip,
            defaults: HashMap::new(),
            overrides: HashMap::new(),
            parsed: RefCell::new(HashMap::new()),
            tree_left: Cell::new(TREE_BYTES + 8 * data.len() as u64),
        };
        let types = package.xml("[Content_Types].xml")?;
        for e in types.elements() {
            if &*e.uri != CONTENT_TYPES_NS {
                continue;
            }
            let Some(kind) = e.attr("ContentType") else {
                continue;
            };
            if e.name == "Default"
                && let Some(ext) = e.attr("Extension")
            {
                package
                    .defaults
                    .insert(ext.to_lowercase(), kind.to_string());
            } else if e.name == "Override"
                && let Some(name) = e.attr("PartName")
            {
                package.overrides.insert(
                    name.trim_start_matches('/').to_lowercase(),
                    kind.to_string(),
                );
            }
        }
        Ok(package)
    }

    pub fn contains(&self, part: &str) -> bool {
        self.zip.contains(part)
    }

    pub fn bytes(&self, part: &str) -> Result<Vec<u8>> {
        self.zip.read(part)
    }

    pub fn xml(&self, part: &str) -> Result<Arc<Element>> {
        let key = part.to_lowercase();
        if let Some(root) = self.parsed.borrow().get(&key) {
            return Ok(root.clone());
        }
        let limits = XmlLimits {
            max_bytes: self.tree_left.get(),
            ..XmlLimits::default()
        };
        let (root, used) = xml::parse_counted(&self.zip.read(part)?, &limits)?;
        self.tree_left
            .set(self.tree_left.get().saturating_sub(used));
        self.parsed.borrow_mut().insert(key, root.clone());
        Ok(root)
    }

    pub fn content_type(&self, part: &str) -> Option<&str> {
        let key = part.to_lowercase();
        if let Some(kind) = self.overrides.get(&key) {
            return Some(kind);
        }
        let dot = part.rfind('.')?;
        self.defaults
            .get(&part[dot + 1..].to_lowercase())
            .map(String::as_str)
    }

    /// The internal relationships of `part` (empty string for the package itself).
    pub fn relationships(&self, part: &str) -> Result<Vec<Relationship>> {
        let (folder, name) = match part.rfind('/') {
            Some(slash) => (&part[..slash], &part[slash + 1..]),
            None => ("", part),
        };
        let path = if folder.is_empty() {
            format!("_rels/{name}.rels")
        } else {
            format!("{folder}/_rels/{name}.rels")
        };
        let mut list = Vec::new();
        if !self.zip.contains(&path) {
            return Ok(list);
        }
        let root = self.xml(&path)?;
        for e in root.named(RELATIONSHIPS_NS, "Relationship") {
            let (Some(id), Some(kind), Some(target)) =
                (e.attr("Id"), e.attr("Type"), e.attr("Target"))
            else {
                continue;
            };
            if e.attr("TargetMode") == Some("External") {
                continue;
            }
            list.push(Relationship {
                id: id.to_string(),
                kind: kind.to_string(),
                target: resolve(part, target),
            });
        }
        Ok(list)
    }
}

fn resolve(source: &str, target: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    if !target.starts_with('/')
        && let Some(slash) = source.rfind('/')
    {
        segments.extend(source[..slash].split('/'));
    }
    let target = target.replace('\\', "/");
    for s in target.split('/') {
        if s == ".." {
            segments.pop();
        } else if !s.is_empty() && s != "." {
            segments.push(s);
        }
    }
    segments.join("/")
}
