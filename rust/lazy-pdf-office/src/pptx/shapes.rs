//! Shapes, groups and connectors of a slide, layout or master.

use std::collections::HashMap;
use std::sync::Arc;

use super::colors::PptxColors;
use super::geometry::{self, Adjust, Affine};
use super::model::{CUSTOM_GEOMETRY, EFFECT, GRADIENT, PptxShape, SHAPE, TEXT_ROTATION};
use super::text::flag;
use super::{P, Placeholder, Reader, Scope, children, match_placeholder, placeholder_of, tree};
use crate::docx::{A, number};
use crate::error::Result;
use crate::model::{PathCommand, PathStroke, PlacedPath};
use crate::xml::Element;

pub(super) const EMU_PER_POINT: f64 = 12700.0;

pub(super) struct FillInfo {
    pub color: Option<i32>,
    pub gradient: bool,
}

/// An a:xfrm in points: where the box is, and for a group the box its children are placed in.
pub(super) struct Xfrm {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    child_x: f64,
    child_y: f64,
    child_width: f64,
    child_height: f64,
    rotation: f64,
    flip_h: bool,
    flip_v: bool,
}

/// A box turned back upright: the corner, size, and the turn clockwise in degrees (after mirroring left to right).
pub(super) struct Upright {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub rotation: f64,
    pub flip_h: bool,
}

impl Upright {
    pub fn turned(&self) -> bool {
        self.rotation > 0.01 && self.rotation < 359.99
    }
}

pub(super) struct LineInfo {
    pub width: Option<f64>,
    pub color: Option<i32>,
    pub none: bool,
    dash: String,
    head: (String, String, String),
    tail: (String, String, String),
}

impl LineInfo {
    pub fn new() -> LineInfo {
        LineInfo {
            width: None,
            color: None,
            none: false,
            dash: "solid".to_string(),
            head: ("none".into(), "med".into(), "med".into()),
            tail: ("none".into(), "med".into(), "med".into()),
        }
    }
}

pub(super) fn read_xfrm(xfrm: Option<&Arc<Element>>) -> Option<Xfrm> {
    let xfrm = xfrm?;
    let offset = xfrm.child(A, "off");
    let extent = xfrm.child(A, "ext");
    let x = number(offset?.attr("x"))?;
    let y = number(offset?.attr("y"))?;
    let cx = number(extent?.attr("cx"))?;
    let cy = number(extent?.attr("cy"))?;
    const FAR: f64 = 1e9;
    let emu = |v: f64, min: f64| v.clamp(min, FAR) / EMU_PER_POINT;
    let width = emu(cx, 0.0);
    let height = emu(cy, 0.0);
    let left = emu(x, -FAR);
    let top = emu(y, -FAR);
    let children = xfrm.child(A, "chOff").zip(xfrm.child(A, "chExt"));
    let (child_x, child_y, child_width, child_height) = match children {
        Some((offset, extent)) => (
            emu(number(offset.attr("x")).unwrap_or(0.0), -FAR),
            emu(number(offset.attr("y")).unwrap_or(0.0), -FAR),
            emu(number(extent.attr("cx")).unwrap_or(0.0), 0.0),
            emu(number(extent.attr("cy")).unwrap_or(0.0), 0.0),
        ),
        None => (left, top, width, height),
    };
    Some(Xfrm {
        x: left,
        y: top,
        width,
        height,
        child_x,
        child_y,
        child_width,
        child_height,
        rotation: number(xfrm.attr("rot")).unwrap_or(0.0) / 60000.0,
        flip_h: flag(xfrm.attr("flipH")) == Some(true),
        flip_v: flag(xfrm.attr("flipV")) == Some(true),
    })
}

// Takes the box 0, 0 to width, height to where the xfrm puts it: mirrored, then turned about its center.
pub(super) fn placement(x: &Xfrm) -> Affine {
    if x.rotation == 0.0 && !x.flip_h && !x.flip_v {
        return Affine::translate(x.x, x.y);
    }
    Affine::translate(x.x + x.width / 2.0, x.y + x.height / 2.0)
        .multiply(&Affine::rotate(x.rotation))
        .multiply(&Affine::scale(
            if x.flip_h { -1.0 } else { 1.0 },
            if x.flip_v { -1.0 } else { 1.0 },
        ))
        .multiply(&Affine::translate(-x.width / 2.0, -x.height / 2.0))
}

// What a box of width x height placed by the transform looks like turned back upright.
pub(super) fn uncover(m: &Affine, w: f64, h: f64) -> Upright {
    let width = Affine::length(m.a, m.b) * w;
    let height = Affine::length(m.c, m.d) * h;
    let det = m.a * m.d - m.b * m.c;
    let mut angle =
        m.b.atan2(m.a) * 180.0 / std::f64::consts::PI - if det < 0.0 { 180.0 } else { 0.0 };
    angle %= 360.0;
    if angle < 0.0 {
        angle += 360.0;
    }
    if m.b == 0.0 && m.c == 0.0 {
        return Upright {
            x: if m.a >= 0.0 { m.e } else { m.e + m.a * w },
            y: if m.d >= 0.0 { m.f } else { m.f + m.d * h },
            width,
            height,
            rotation: angle,
            flip_h: det < 0.0,
        };
    }
    let (cx, cy) = m.apply(w / 2.0, h / 2.0);
    Upright {
        x: cx - width / 2.0,
        y: cy - height / 2.0,
        width,
        height,
        rotation: angle,
        flip_h: det < 0.0,
    }
}

pub(super) fn place(m: &Affine, c: PathCommand) -> PathCommand {
    match c {
        PathCommand::Move(x, y) => {
            let (x, y) = m.apply(x, y);
            PathCommand::Move(x, y)
        }
        PathCommand::Line(x, y) => {
            let (x, y) = m.apply(x, y);
            PathCommand::Line(x, y)
        }
        PathCommand::Curve {
            x1,
            y1,
            x2,
            y2,
            x,
            y,
        } => {
            let (x1, y1) = m.apply(x1, y1);
            let (x2, y2) = m.apply(x2, y2);
            let (x, y) = m.apply(x, y);
            PathCommand::Curve {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            }
        }
        PathCommand::Close => PathCommand::Close,
    }
}

pub(super) fn fill_of(sp_pr: Option<&Arc<Element>>, colors: &PptxColors) -> Option<FillInfo> {
    for e in sp_pr?.elements() {
        if &*e.uri != A {
            continue;
        }
        match e.name.as_str() {
            "noFill" => {
                return Some(FillInfo {
                    color: None,
                    gradient: false,
                });
            }
            "solidFill" => {
                return Some(FillInfo {
                    color: colors.first(Some(e), None),
                    gradient: false,
                });
            }
            "gradFill" => {
                return Some(FillInfo {
                    color: colors.first(e.child(A, "gsLst").and_then(|l| l.child(A, "gs")), None),
                    gradient: true,
                });
            }
            "blipFill" | "pattFill" | "grpFill" => {
                return Some(FillInfo {
                    color: None,
                    gradient: false,
                });
            }
            _ => {}
        }
    }
    None
}

pub(super) fn apply_line(
    info: &mut LineInfo,
    ln: Option<&Arc<Element>>,
    colors: &PptxColors,
    placeholder: Option<i32>,
) {
    let Some(ln) = ln else {
        return;
    };
    if let Some(width) = number(ln.attr("w")) {
        info.width = Some((width / EMU_PER_POINT).clamp(0.0, 1584.0));
    }
    let end = |e: &Element| {
        (
            e.attr("type").unwrap_or("none").to_string(),
            e.attr("w").unwrap_or("med").to_string(),
            e.attr("len").unwrap_or("med").to_string(),
        )
    };
    for e in ln.elements() {
        if &*e.uri != A {
            continue;
        }
        match e.name.as_str() {
            "noFill" => {
                info.none = true;
                info.color = None;
            }
            "solidFill" => {
                info.none = false;
                info.color = colors.first(Some(e), placeholder);
            }
            "gradFill" => {
                info.none = false;
                info.color = colors.first(
                    e.child(A, "gsLst").and_then(|l| l.child(A, "gs")),
                    placeholder,
                );
            }
            "prstDash" => info.dash = e.attr("val").unwrap_or("solid").to_string(),
            "custDash" => info.dash = "dash".to_string(),
            "headEnd" => info.head = end(e),
            "tailEnd" => info.tail = end(e),
            _ => {}
        }
    }
}

// The outline of a shape: the theme line the style points at, then the master's, the layout's and the shape's own line
// over it.
pub(super) fn line_of(
    sp_pr: Option<&Arc<Element>>,
    layout_pr: Option<&Arc<Element>>,
    master_pr: Option<&Arc<Element>>,
    style: Option<&Arc<Element>>,
    scope: &Scope,
) -> Option<LineInfo> {
    let mut info = LineInfo::new();
    if let Some(reference) = style.and_then(|s| s.child(A, "lnRef"))
        && let Some(idx) = number(reference.attr("idx")).filter(|i| *i > 0.0)
    {
        let color = scope.colors.first(Some(reference), None);
        let entry = scope
            .master
            .theme
            .as_ref()
            .and_then(|t| t.child(A, "themeElements"))
            .and_then(|t| t.child(A, "fmtScheme"))
            .and_then(|t| t.child(A, "lnStyleLst"))
            .and_then(|list| {
                let at = idx.min(1000.0) as i64 - 1;
                usize::try_from(at)
                    .ok()
                    .and_then(|at| list.elements().nth(at))
            });
        info.color = color;
        info.width = Some(0.75);
        apply_line(&mut info, entry, scope.colors, color);
    }
    for layer in [master_pr, layout_pr, sp_pr] {
        apply_line(
            &mut info,
            layer.and_then(|l| l.child(A, "ln")),
            scope.colors,
            None,
        );
    }
    if info.none || info.color.is_none() {
        None
    } else {
        Some(info)
    }
}

fn dash(name: &str, width: f64) -> Vec<f64> {
    let pattern: &[f64] = match name {
        "dot" => &[1.0, 3.0],
        "sysDot" => &[1.0, 1.0],
        "dash" | "custDash" => &[4.0, 3.0],
        "sysDash" => &[3.0, 1.0],
        "lgDash" => &[8.0, 3.0],
        "dashDot" => &[4.0, 3.0, 1.0, 3.0],
        "sysDashDot" => &[3.0, 1.0, 1.0, 1.0],
        "lgDashDot" => &[8.0, 3.0, 1.0, 3.0],
        "lgDashDotDot" => &[8.0, 3.0, 1.0, 3.0, 1.0, 3.0],
        "sysDashDotDot" => &[3.0, 1.0, 1.0, 1.0, 1.0, 1.0],
        _ => &[],
    };
    let unit = width.max(0.25);
    pattern.iter().map(|p| p * unit).collect()
}

pub(super) fn stroke(line: &LineInfo) -> PathStroke {
    let width = line.width.unwrap_or(0.75).max(0.25);
    PathStroke {
        width,
        color: line.color.unwrap_or(0),
        dash: dash(&line.dash, width),
    }
}

fn adjust(geometry: Option<&Arc<Element>>) -> Adjust {
    let mut values = HashMap::new();
    let list = geometry.and_then(|g| g.child(A, "avLst"));
    for gd in list.into_iter().flat_map(|l| l.named(A, "gd")).take(8) {
        if let (Some(name), Some(formula)) = (gd.attr("name"), gd.attr("fmla"))
            && let Some(rest) = formula.strip_prefix("val ")
            && let Some(v) = number(Some(rest))
        {
            values.insert(name.to_string(), v);
        }
    }
    values
}

impl Reader<'_> {
    pub(super) fn static_shapes(
        &mut self,
        root: &Arc<Element>,
        scope: &Scope,
    ) -> Result<Vec<Arc<PptxShape>>> {
        self.shapes(root, scope, false)
    }

    // The shapes of a slide, layout or master that can be drawn. On a layout or master the placeholders are only
    // templates.
    pub(super) fn shapes(
        &mut self,
        root: &Arc<Element>,
        scope: &Scope,
        place: bool,
    ) -> Result<Vec<Arc<PptxShape>>> {
        let mut list = Vec::new();
        let mut seen = 0;
        let elements = children(tree(root));
        self.walk(
            &elements,
            scope,
            place,
            &Affine::IDENTITY,
            0,
            &mut list,
            &mut seen,
        )?;
        Ok(list)
    }

    fn walk(
        &mut self,
        elements: &[Arc<Element>],
        scope: &Scope,
        place: bool,
        context: &Affine,
        depth: usize,
        list: &mut Vec<Arc<PptxShape>>,
        seen: &mut usize,
    ) -> Result<()> {
        for e in elements {
            if &*e.uri != P || matches!(e.name.as_str(), "nvGrpSpPr" | "grpSpPr" | "extLst") {
                continue;
            }
            if e.name == "sp" && !place && placeholder_of(e).is_some() {
                continue;
            }
            *seen += 1;
            if *seen > self.limits.max_shapes {
                self.skip(SHAPE);
                continue;
            }
            match e.name.as_str() {
                "sp" | "cxnSp" => {
                    if let Some(shape) = self.shape(e, scope, context)? {
                        list.push(Arc::new(shape));
                    }
                }
                "pic" => {
                    if let Some(shape) = self.pic(e, scope, context)? {
                        list.push(Arc::new(shape));
                    }
                }
                "grpSp" => self.group(e, scope, place, context, depth, list, seen)?,
                "graphicFrame" => {
                    if let Some(shape) = self.graphic_frame(e, scope, context)? {
                        list.push(Arc::new(shape));
                    }
                }
                _ => self.skip(SHAPE),
            }
        }
        Ok(())
    }

    fn group(
        &mut self,
        group: &Arc<Element>,
        scope: &Scope,
        place: bool,
        context: &Affine,
        depth: usize,
        list: &mut Vec<Arc<PptxShape>>,
        seen: &mut usize,
    ) -> Result<()> {
        let xfrm = group.child(P, "grpSpPr").and_then(|p| p.child(A, "xfrm"));
        let Some(x) = read_xfrm(xfrm).filter(|_| depth < self.limits.max_group_depth) else {
            self.skip(SHAPE);
            return Ok(());
        };
        let scale = Affine::scale(
            if x.child_width > 0.0 {
                x.width / x.child_width
            } else {
                1.0
            },
            if x.child_height > 0.0 {
                x.height / x.child_height
            } else {
                1.0
            },
        );
        let inner = context
            .multiply(&placement(&x))
            .multiply(&scale)
            .multiply(&Affine::translate(-x.child_x, -x.child_y));
        let elements = children(Some(group));
        self.walk(&elements, scope, place, &inner, depth + 1, list, seen)
    }

    fn shape(
        &mut self,
        sp: &Arc<Element>,
        scope: &Scope,
        context: &Affine,
    ) -> Result<Option<PptxShape>> {
        let sp_pr = sp.child(P, "spPr");
        let ph = placeholder_of(sp);
        let mut layout_ph: Option<&Placeholder> = None;
        let mut master_ph: Option<&Placeholder> = None;
        if let Some(ph) = ph {
            let kind = ph.attr("type");
            let index = placeholder_index(ph);
            layout_ph = scope
                .layout
                .and_then(|l| match_placeholder(&l.placeholders, kind, index, true));
            master_ph = match_placeholder(
                &scope.master.placeholders,
                layout_ph.and_then(|l| l.kind.as_deref()).or(kind),
                layout_ph.map_or(index, |l| l.index),
                false,
            );
        }
        let layout_pr = layout_ph.and_then(|l| l.shape.child(P, "spPr"));
        let master_pr = master_ph.and_then(|m| m.shape.child(P, "spPr"));

        let geometry = sp_pr
            .and_then(|s| s.child(A, "prstGeom"))
            .or_else(|| layout_pr.and_then(|s| s.child(A, "prstGeom")))
            .or_else(|| master_pr.and_then(|s| s.child(A, "prstGeom")));
        let mut preset = geometry.and_then(|g| g.attr("prst")).map(str::to_string);
        let text_box = sp
            .child(P, "nvSpPr")
            .and_then(|n| n.child(P, "cNvSpPr"))
            .and_then(|c| c.attr("txBox"))
            .is_some_and(|v| matches!(v, "1" | "true"));
        // A geometry that is not drawn still gives its shape a place for the text.
        let mut outline = true;
        if sp_pr.and_then(|s| s.child(A, "custGeom")).is_some() {
            self.skip(CUSTOM_GEOMETRY);
            outline = false;
            preset = Some("rect".to_string());
        } else {
            match preset.as_deref() {
                None => {
                    if ph.is_none() && !text_box {
                        self.skip(SHAPE);
                        return Ok(None);
                    }
                    preset = Some("rect".to_string());
                }
                Some(p) if !geometry::supports(p) => {
                    self.skip(SHAPE);
                    outline = false;
                    preset = Some("rect".to_string());
                }
                Some(_) => {}
            }
        }
        let preset = preset.unwrap_or_default();
        let is_line = geometry::is_line(&preset);

        let style = sp.child(P, "style");
        let fill = fill_of(sp_pr, scope.colors)
            .or_else(|| fill_of(layout_pr, scope.colors))
            .or_else(|| fill_of(master_pr, scope.colors));
        let mut fill_color = fill.as_ref().and_then(|f| f.color);
        if fill.is_none()
            && let Some(fill_ref) = style.and_then(|s| s.child(A, "fillRef"))
            && number(fill_ref.attr("idx")).is_some_and(|i| i > 0.0)
        {
            fill_color = scope.colors.first(Some(fill_ref), None);
        }
        if !outline || is_line {
            fill_color = None;
        }
        if fill.as_ref().is_some_and(|f| f.gradient) && fill_color.is_some() {
            self.skip(GRADIENT);
        }
        let line = if outline {
            line_of(sp_pr, layout_pr, master_pr, style, scope)
        } else {
            None
        };

        let body = match sp.child(P, "txBody") {
            Some(tx_body) => self.body(tx_body, ph, layout_ph, master_ph, scope, style)?,
            None => None,
        };
        if fill_color.is_none() && body.is_none() && line.is_none() {
            return Ok(None);
        }

        let xfrm = sp_pr
            .and_then(|s| s.child(A, "xfrm"))
            .or_else(|| layout_pr.and_then(|s| s.child(A, "xfrm")))
            .or_else(|| master_pr.and_then(|s| s.child(A, "xfrm")));
        let Some(x) = read_xfrm(xfrm) else {
            self.skip(SHAPE);
            return Ok(None);
        };
        if sp_pr
            .and_then(|s| s.child(A, "effectLst"))
            .is_some_and(|e| e.elements().next().is_some())
            || sp_pr.and_then(|s| s.child(A, "scene3d")).is_some()
            || sp_pr.and_then(|s| s.child(A, "sp3d")).is_some()
        {
            self.skip(EFFECT);
        }

        let matrix = context.multiply(&placement(&x));
        let frame = uncover(&matrix, x.width, x.height);
        if body.is_some() && frame.turned() {
            self.skip(TEXT_ROTATION);
        }

        // A rectangle with a plain fill, upright, is drawn as the box itself; anything else as an outline.
        let plain = preset == "rect"
            && line.is_none()
            && matrix.b == 0.0
            && matrix.c == 0.0
            && matrix.a > 0.0
            && matrix.d > 0.0;
        let mut paths = Vec::new();
        if !plain && (fill_color.is_some() || line.is_some()) {
            let mut commands: Vec<PathCommand> =
                geometry::build(&preset, x.width, x.height, &adjust(geometry))
                    .into_iter()
                    .map(|c| place(&matrix, c))
                    .collect();
            let stroked = line.as_ref().map(stroke);
            if is_line && let (Some(info), Some(stroked)) = (&line, &stroked) {
                arrowheads(&mut commands, info, stroked, &mut paths);
            }
            paths.insert(
                0,
                PlacedPath {
                    commands,
                    fill: fill_color,
                    stroke: stroked,
                },
            );
        }

        Ok(Some(PptxShape {
            x: frame.x,
            y: frame.y,
            width: frame.width,
            height: frame.height,
            fill: if plain { fill_color } else { None },
            paths,
            body,
            ..PptxShape::default()
        }))
    }
}

pub(super) fn placeholder_index(ph: &Element) -> i32 {
    number(ph.attr("idx"))
        .unwrap_or(0.0)
        .clamp(0.0, i32::MAX as f64) as i32
}

// The heads at the two ends of a line, which also shorten the line so that its stroke does not poke through them.
fn arrowheads(
    line: &mut [PathCommand],
    info: &LineInfo,
    stroke: &PathStroke,
    paths: &mut Vec<PlacedPath>,
) {
    let (PathCommand::Move(x0, y0), PathCommand::Line(x1, y1)) = (line[0], line[1]) else {
        return;
    };
    let length = Affine::length(x1 - x0, y1 - y0);
    if length < 0.01 {
        return;
    }
    let dx = (x1 - x0) / length;
    let dy = (y1 - y0) / length;
    let back0 = head(&info.head, x0, y0, -dx, -dy, stroke, paths);
    let back1 = head(&info.tail, x1, y1, dx, dy, stroke, paths);
    line[0] = PathCommand::Move(x0 + dx * back0, y0 + dy * back0);
    line[1] = PathCommand::Line(x1 - dx * back1, y1 - dy * back1);
}

// One head with its tip at (x, y) pointing along (dx, dy); returns how far the line has to stop short of the tip.
fn head(
    end: &(String, String, String),
    x: f64,
    y: f64,
    dx: f64,
    dy: f64,
    stroke: &PathStroke,
    paths: &mut Vec<PlacedPath>,
) -> f64 {
    let (kind, width_name, length_name) = (end.0.as_str(), end.1.as_str(), end.2.as_str());
    if !matches!(kind, "triangle" | "stealth" | "diamond" | "oval" | "arrow") {
        return 0.0;
    }
    let unit = stroke.width.max(2.0);
    let size = |name: &str| {
        (match name {
            "sm" => 2.0,
            "lg" => 5.0,
            _ => 3.0,
        }) * unit
    };
    let width = size(width_name);
    let length = size(length_name);
    // u is the distance back from the tip along the line, v the distance to the side.
    let at = |u: f64, v: f64| (x - dx * u - dy * v, y - dy * u + dx * v);
    let mv = |p: (f64, f64)| PathCommand::Move(p.0, p.1);
    let ln = |p: (f64, f64)| PathCommand::Line(p.0, p.1);
    let solid = PathStroke {
        width: stroke.width,
        color: stroke.color,
        dash: Vec::new(),
    };
    let filled = |commands: Vec<PathCommand>| PlacedPath {
        commands,
        fill: Some(stroke.color),
        stroke: None,
    };
    match kind {
        "triangle" => {
            paths.push(filled(vec![
                mv(at(0.0, 0.0)),
                ln(at(length, -width / 2.0)),
                ln(at(length, width / 2.0)),
                PathCommand::Close,
            ]));
            length
        }
        "stealth" => {
            paths.push(filled(vec![
                mv(at(0.0, 0.0)),
                ln(at(length, -width / 2.0)),
                ln(at(length * 0.65, 0.0)),
                ln(at(length, width / 2.0)),
                PathCommand::Close,
            ]));
            length * 0.5
        }
        "diamond" => {
            paths.push(filled(vec![
                mv(at(0.0, 0.0)),
                ln(at(length / 2.0, -width / 2.0)),
                ln(at(length, 0.0)),
                ln(at(length / 2.0, width / 2.0)),
                PathCommand::Close,
            ]));
            length / 2.0
        }
        "oval" => {
            let ka = length / 2.0 * 0.5522847498307936;
            let kb = width / 2.0 * 0.5522847498307936;
            let mid = length / 2.0;
            let side = width / 2.0;
            let curve = |a: (f64, f64), b: (f64, f64), to: (f64, f64)| PathCommand::Curve {
                x1: a.0,
                y1: a.1,
                x2: b.0,
                y2: b.1,
                x: to.0,
                y: to.1,
            };
            paths.push(filled(vec![
                mv(at(0.0, 0.0)),
                curve(at(0.0, kb), at(mid - ka, side), at(mid, side)),
                curve(at(mid + ka, side), at(length, kb), at(length, 0.0)),
                curve(at(length, -kb), at(mid + ka, -side), at(mid, -side)),
                curve(at(mid - ka, -side), at(0.0, -kb), at(0.0, 0.0)),
                PathCommand::Close,
            ]));
            length / 2.0
        }
        _ => {
            paths.push(PlacedPath {
                commands: vec![
                    mv(at(length, -width / 2.0)),
                    ln(at(0.0, 0.0)),
                    ln(at(length, width / 2.0)),
                ],
                fill: None,
                stroke: Some(solid),
            });
            0.0
        }
    }
}
