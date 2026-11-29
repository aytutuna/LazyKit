//! What an FDF file holds (ISO 32000-1 12.7.7): the PDF it belongs to and field values. Annotations are not carried
//! yet.

use lazy_pdf_syntax::{Dict, Name, Object};

use crate::pdf_text;

/// A field of an FDF file: its partial name, its value as written, and its kids.
#[derive(Debug, Clone, PartialEq)]
pub struct FdfField {
    pub name: String,
    pub value: Option<Object>,
    pub kids: Vec<FdfField>,
}

#[derive(Debug, Clone, Default)]
pub struct FdfFile {
    /// The /F entry: the file the data was exported from.
    pub file_name: Option<String>,
    pub fields: Vec<FdfField>,
}

fn field_object(field: &FdfField) -> Object {
    let mut d = Dict::new();
    d.add(
        Name::new("T"),
        Object::String(pdf_text::to_object(&field.name)),
    );
    if let Some(value) = &field.value {
        d.add(Name::new("V"), value.clone());
    }
    if !field.kids.is_empty() {
        d.add(
            Name::new("Kids"),
            Object::Array(field.kids.iter().map(field_object).collect()),
        );
    }
    Object::Dict(d)
}

/// The file's bytes.
pub fn write(fdf: &FdfFile) -> Vec<u8> {
    let mut body = Dict::new();
    if let Some(name) = fdf.file_name.as_deref().filter(|n| !n.is_empty()) {
        body.add(Name::new("F"), Object::String(pdf_text::to_object(name)));
    }
    if !fdf.fields.is_empty() {
        body.add(
            Name::new("Fields"),
            Object::Array(fdf.fields.iter().map(field_object).collect()),
        );
    }
    let mut out = b"%FDF-1.2\n%\xE2\xE3\xCF\xD3\n".to_vec();
    out.extend_from_slice(b"1 0 obj\n<</FDF ");
    Object::Dict(body).write_to(&mut out);
    out.extend_from_slice(b">>\nendobj\ntrailer\n<</Root 1 0 R>>\n%%EOF\n");
    out
}
