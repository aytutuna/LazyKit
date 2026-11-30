//! Content for one page drawn in the page as it is shown: y up, origin at the bottom-left of the crop box, rotation and
//! /UserUnit already undone by one `cm`. Text drawn here is upright on a rotated page.

use lazy_pdf_fonts::{ContentWriter, Matrix};
use lazy_pdf_syntax::{Document, Object, Page, Rect};
use lazy_pdf_text::PageGeometry;

use super::streams;

pub struct Canvas {
    id: i64,
    in_layer: bool,
    /// The page as shown, in points.
    pub width: f64,
    pub height: f64,
    pub writer: ContentWriter,
}

pub fn geometry(doc: &mut Document, page: &Page) -> PageGeometry {
    let bounds = page.crop_box(doc);
    PageGeometry::new(&bounds, page.rotate(doc), page.user_unit(doc))
}

impl Canvas {
    pub fn new(doc: &mut Document, page: &Page, id: i64, in_layer: bool) -> Canvas {
        let geometry = geometry(doc, page);
        let (width, height) = (geometry.width, geometry.height);
        let (ox, oy) = geometry.to_user(0.0, 0.0);
        let (xx, xy) = geometry.to_user(1.0, 0.0);
        let (yx, yy) = geometry.to_user(0.0, 1.0);
        let flip = Matrix::new(1.0, 0.0, 0.0, -1.0, 0.0, height);
        let to_user = Matrix::new(xx - ox, xy - oy, yx - ox, yy - oy, ox, oy);
        let m = flip.multiply(&to_user);
        let mut writer = ContentWriter::new();
        writer.save().concat([m.a, m.b, m.c, m.d, m.e, m.f]);
        Canvas {
            id,
            in_layer,
            width,
            height,
            writer,
        }
    }

    /// Opens an artifact (ISO 32000-1 14.8.2.2) carrying the run's id, inside the optional content group if there is one.
    pub fn begin_artifact(&mut self, kind: &str, subtype: Option<&str>, bounds: Option<Rect>) {
        let mut properties = lazy_pdf_syntax::Dict::new();
        properties.insert("Type", Object::name(kind));
        if let Some(subtype) = subtype {
            properties.insert("Subtype", Object::name(subtype));
        }
        if let Some(b) = bounds {
            properties.insert(
                "BBox",
                Object::Array(
                    [b.left, b.bottom, b.right, b.top]
                        .iter()
                        .map(|v| Object::real(*v))
                        .collect(),
                ),
            );
        }
        properties.insert(streams::KEY, Object::int(self.id));
        self.writer
            .op("BDC", &[Object::name("Artifact"), Object::Dict(properties)]);
        if self.in_layer {
            self.writer.op(
                "BDC",
                &[
                    Object::name("OC"),
                    Object::name(&streams::layer_resource_name(self.id)),
                ],
            );
        }
    }

    pub fn end_artifact(&mut self) {
        if self.in_layer {
            self.writer.end_marked();
        }
        self.writer.end_marked();
    }

    pub fn into_bytes(mut self) -> Vec<u8> {
        self.writer.restore();
        self.writer.into_bytes()
    }
}

/// Rotation by `degrees` counter-clockwise about the centre of a box, as the matrix that takes the box's own space
/// (origin bottom-left) to the page.
pub fn place(x: f64, y: f64, width: f64, height: f64, degrees: f64) -> [f64; 6] {
    let a = degrees * std::f64::consts::PI / 180.0;
    let (cos, sin) = (a.cos(), a.sin());
    let m = Matrix::translate(-width / 2.0, -height / 2.0)
        .multiply(&Matrix::new(cos, sin, -sin, cos, 0.0, 0.0))
        .multiply(&Matrix::translate(x + width / 2.0, y + height / 2.0));
    [m.a, m.b, m.c, m.d, m.e, m.f]
}
