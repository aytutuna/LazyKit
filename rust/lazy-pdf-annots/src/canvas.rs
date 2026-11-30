//! The form XObject of an appearance stream being drawn. Callers give page coordinates; the form's own space starts
//! at the annotation's lower left corner, so moving the annotation changes /Rect and nothing else (12.5.5).

use lazy_pdf_fonts::ContentWriter;
use lazy_pdf_syntax::{Dict, Document, Object, Ref, Stream};

use crate::util::add_resource;

pub struct Canvas {
    pub left: f64,
    pub bottom: f64,
    pub width: f64,
    pub height: f64,
    pub w: ContentWriter,
    resources: Dict,
    state: Option<String>,
}

impl Canvas {
    pub fn new(left: f64, bottom: f64, width: f64, height: f64) -> Canvas {
        Canvas {
            left,
            bottom,
            width,
            height,
            w: ContentWriter::new(),
            resources: Dict::new(),
            state: None,
        }
    }

    pub fn x(&self, x: f64) -> f64 {
        x - self.left
    }

    pub fn y(&self, y: f64) -> f64 {
        y - self.bottom
    }

    pub fn move_to(&mut self, x: f64, y: f64) -> &mut Self {
        let (x, y) = (self.x(x), self.y(y));
        self.w.move_to(x, y);
        self
    }

    pub fn line_to(&mut self, x: f64, y: f64) -> &mut Self {
        let (x, y) = (self.x(x), self.y(y));
        self.w.line_to(x, y);
        self
    }

    pub fn curve_to(&mut self, p: [f64; 6]) -> &mut Self {
        let q = [
            self.x(p[0]),
            self.y(p[1]),
            self.x(p[2]),
            self.y(p[3]),
            self.x(p[4]),
            self.y(p[5]),
        ];
        self.w.curve_to(q);
        self
    }

    pub fn polyline(&mut self, points: &[(f64, f64)], close: bool) -> &mut Self {
        for (i, &(x, y)) in points.iter().enumerate() {
            if i == 0 {
                self.move_to(x, y);
            } else {
                self.line_to(x, y);
            }
        }
        if close && !points.is_empty() {
            self.w.close();
        }
        self
    }

    pub fn ellipse(&mut self, left: f64, bottom: f64, right: f64, top: f64) -> &mut Self {
        const KAPPA: f64 = 0.552_284_749_8;
        let (cx, cy) = ((left + right) / 2.0, (bottom + top) / 2.0);
        let (rx, ry) = ((right - left) / 2.0, (top - bottom) / 2.0);
        self.move_to(cx + rx, cy);
        self.curve_to([
            cx + rx,
            cy + ry * KAPPA,
            cx + rx * KAPPA,
            cy + ry,
            cx,
            cy + ry,
        ]);
        self.curve_to([
            cx - rx * KAPPA,
            cy + ry,
            cx - rx,
            cy + ry * KAPPA,
            cx - rx,
            cy,
        ]);
        self.curve_to([
            cx - rx,
            cy - ry * KAPPA,
            cx - rx * KAPPA,
            cy - ry,
            cx,
            cy - ry,
        ]);
        self.curve_to([
            cx + rx * KAPPA,
            cy - ry,
            cx + rx,
            cy - ry * KAPPA,
            cx + rx,
            cy,
        ]);
        self.w.close();
        self
    }

    /// Sets the fill or stroke colour; false for an empty (transparent) colour, which paints nothing.
    pub fn color(&mut self, color: Option<&[f64]>, stroke: bool) -> bool {
        match color {
            Some([g]) => {
                if stroke {
                    self.w.stroke_gray(*g);
                } else {
                    self.w.fill_gray(*g);
                }
                true
            }
            Some([r, g, b]) => {
                if stroke {
                    self.w.stroke_rgb(*r, *g, *b);
                } else {
                    self.w.fill_rgb(*r, *g, *b);
                }
                true
            }
            Some([c, m, y, k]) => {
                if stroke {
                    self.w.stroke_cmyk(*c, *m, *y, *k);
                } else {
                    self.w.fill_cmyk(*c, *m, *y, *k);
                }
                true
            }
            _ => false,
        }
    }

    pub fn stroke_style(&mut self, width: f64, dash: Option<&[f64]>) -> &mut Self {
        self.w.line_width(width);
        if let Some(dash) = dash.filter(|d| !d.is_empty()) {
            let array = Object::Array(dash.iter().map(|n| Object::real(*n)).collect());
            self.w.op("d", &[array, Object::int(0)]);
        }
        self
    }

    /// Opacity and blend mode through an /ExtGState of the form itself, because the system renderer ignores the
    /// annotation's /CA. Nothing is written for opaque, normal drawing.
    pub fn transparency(&mut self, doc: &mut Document, opacity: f64, multiply: bool) {
        if opacity >= 1.0 && !multiply {
            return;
        }
        if self.state.is_none() {
            let mut state = Dict::new();
            state.insert("Type", Object::name("ExtGState"));
            state.insert("CA", Object::real(opacity));
            state.insert("ca", Object::real(opacity));
            state.insert(
                "BM",
                Object::name(if multiply { "Multiply" } else { "Normal" }),
            );
            state.insert("AIS", Object::Bool(false));
            self.state = Some(add_resource(
                doc,
                &mut self.resources,
                "ExtGState",
                Object::Dict(state),
                "GS",
            ));
        }
        let name = self.state.clone().unwrap();
        self.w.graphics_state(&name);
    }

    pub fn add_font(&mut self, doc: &mut Document, font: Ref) -> String {
        add_resource(doc, &mut self.resources, "Font", Object::Ref(font), "F")
    }

    pub fn add_xobject(&mut self, doc: &mut Document, xobject: Ref) -> String {
        add_resource(
            doc,
            &mut self.resources,
            "XObject",
            Object::Ref(xobject),
            "Im",
        )
    }

    pub fn into_stream(self) -> Stream {
        let mut dict = Dict::new();
        dict.insert("Type", Object::name("XObject"));
        dict.insert("Subtype", Object::name("Form"));
        dict.insert("FormType", Object::int(1));
        dict.insert(
            "BBox",
            Object::Array(vec![
                Object::int(0),
                Object::int(0),
                Object::real(self.width),
                Object::real(self.height),
            ]),
        );
        dict.insert(
            "Matrix",
            Object::Array([1, 0, 0, 1, 0, 0].iter().map(|n| Object::int(*n)).collect()),
        );
        dict.insert("Resources", Object::Dict(self.resources));
        dict.insert("Filter", Object::name("FlateDecode"));
        let data = miniz_oxide::deflate::compress_to_vec_zlib(&self.w.into_bytes(), 6);
        Stream::in_memory(dict, data)
    }
}
