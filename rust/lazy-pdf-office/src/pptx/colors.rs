//! Turns DrawingML color elements into 0xRRGGBB against a theme and the color map of the master: srgbClr, schemeClr,
//! sysClr, prstClr, scrgbClr and hslClr with the transforms that change lightness, saturation, hue, tint and shade, in
//! the order they are written. Alpha is ignored.

use std::collections::HashMap;
use std::sync::Arc;

use crate::docx::styles::DocxTheme;
use crate::docx::{A, hex, number};
use crate::xml::Element;

const GAMMA: f64 = 2.2;

const MAP_KEYS: [&str; 12] = [
    "bg1", "tx1", "bg2", "tx2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6",
    "hlink", "folHlink",
];

fn named(name: &str) -> Option<i32> {
    Some(match name {
        "black" => 0x000000,
        "white" => 0xFFFFFF,
        "red" => 0xFF0000,
        "green" => 0x008000,
        "blue" => 0x0000FF,
        "yellow" => 0xFFFF00,
        "gray" | "grey" => 0x808080,
        "silver" => 0xC0C0C0,
        "maroon" => 0x800000,
        "purple" => 0x800080,
        "orange" => 0xFFA500,
        "lime" => 0x00FF00,
        "aqua" | "cyan" => 0x00FFFF,
        "fuchsia" | "magenta" => 0xFF00FF,
        "navy" => 0x000080,
        "teal" => 0x008080,
        "olive" => 0x808000,
        "darkBlue" => 0x00008B,
        "darkRed" => 0x8B0000,
        "darkGreen" => 0x006400,
        "darkGray" | "darkGrey" | "dkGray" => 0xA9A9A9,
        "lightGray" | "lightGrey" | "ltGray" => 0xD3D3D3,
        "pink" => 0xFFC0CB,
        "brown" => 0xA52A2A,
        "gold" => 0xFFD700,
        _ => return None,
    })
}

fn default_map() -> HashMap<String, String> {
    let mut map = HashMap::new();
    for (key, value) in [
        ("bg1", "lt1"),
        ("tx1", "dk1"),
        ("bg2", "lt2"),
        ("tx2", "dk2"),
    ] {
        map.insert(key.to_string(), value.to_string());
    }
    for key in &MAP_KEYS[4..] {
        map.insert(key.to_string(), key.to_string());
    }
    map
}

#[derive(Clone)]
pub struct PptxColors {
    theme: Arc<DocxTheme>,
    map: Arc<HashMap<String, String>>,
}

impl PptxColors {
    pub fn new(theme: DocxTheme, map: HashMap<String, String>) -> PptxColors {
        PptxColors {
            theme: Arc::new(theme),
            map: Arc::new(map),
        }
    }

    pub fn theme(&self) -> &DocxTheme {
        &self.theme
    }

    pub fn hyperlink(&self) -> Option<i32> {
        self.scheme(Some("hlink"))
    }

    /// The color map written as attributes (bg1="lt1" ...) of clrMap or overrideClrMapping.
    pub fn read_map(e: Option<&Arc<Element>>) -> HashMap<String, String> {
        let mut result = default_map();
        if let Some(e) = e {
            for name in MAP_KEYS {
                if let Some(value) = e.attr(name) {
                    result.insert(name.to_string(), value.to_string());
                }
            }
        }
        result
    }

    pub fn with_map(&self, other: HashMap<String, String>) -> PptxColors {
        PptxColors {
            theme: self.theme.clone(),
            map: Arc::new(other),
        }
    }

    /// The first color element inside `parent` (the color of a fill, line or font reference).
    pub fn first(&self, parent: Option<&Arc<Element>>, placeholder: Option<i32>) -> Option<i32> {
        parent?
            .elements()
            .filter(|e| &*e.uri == A)
            .find_map(|e| self.resolve(e, placeholder))
    }

    pub fn resolve(&self, e: &Element, placeholder: Option<i32>) -> Option<i32> {
        let mut rgb = match e.name.as_str() {
            "srgbClr" => unpack(hex(e.attr("val"))),
            "schemeClr" => {
                if e.attr("val") == Some("phClr") {
                    unpack(placeholder)
                } else {
                    unpack(self.scheme(e.attr("val")))
                }
            }
            "sysClr" => unpack(hex(e.attr("lastClr")).or(match e.attr("val") {
                Some("window") => Some(0xFFFFFF),
                Some("windowText") => Some(0),
                _ => None,
            })),
            "prstClr" => unpack(e.attr("val").and_then(named)),
            "scrgbClr" => Some([linear(e, "r"), linear(e, "g"), linear(e, "b")]),
            "hslClr" => Some(from_hsl(
                number(e.attr("hue")).unwrap_or(0.0) / 60000.0 % 360.0,
                percent(e.attr("sat")).clamp(0.0, 1.0),
                percent(e.attr("lum")).clamp(0.0, 1.0),
            )),
            _ => None,
        }?;
        for t in e.elements() {
            if &*t.uri == A {
                transform(
                    &mut rgb,
                    &t.name,
                    percent(t.attr("val")),
                    number(t.attr("val")).unwrap_or(0.0),
                );
            }
        }
        Some(pack(rgb))
    }

    fn scheme(&self, name: Option<&str>) -> Option<i32> {
        let name = name?;
        self.theme
            .color(self.map.get(name).map_or(name, String::as_str))
    }
}

fn percent(value: Option<&str>) -> f64 {
    (number(value).unwrap_or(0.0) / 100_000.0).clamp(-100.0, 100.0)
}

fn linear(e: &Element, name: &str) -> f64 {
    percent(e.attr(name)).clamp(0.0, 1.0)
}

fn unpack(rgb: Option<i32>) -> Option<[f64; 3]> {
    let c = rgb?;
    Some([
        ((c >> 16) & 0xFF) as f64 / 255.0,
        ((c >> 8) & 0xFF) as f64 / 255.0,
        (c & 0xFF) as f64 / 255.0,
    ])
}

fn pack(rgb: [f64; 3]) -> i32 {
    let channel = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as i32;
    (channel(rgb[0]) << 16) | (channel(rgb[1]) << 8) | channel(rgb[2])
}

fn transform(rgb: &mut [f64; 3], name: &str, fraction: f64, raw: f64) {
    match name {
        "lumMod" | "lumOff" | "lum" | "satMod" | "satOff" | "sat" | "hueMod" | "hueOff" | "hue" => {
            let (mut h, mut s, mut l) = to_hsl(rgb);
            match name {
                "lumMod" => l *= fraction,
                "lumOff" => l += fraction,
                "lum" => l = fraction,
                "satMod" => s *= fraction,
                "satOff" => s += fraction,
                "sat" => s = fraction,
                "hueMod" => h *= fraction,
                "hueOff" => h += raw / 60000.0,
                _ => h = raw / 60000.0,
            }
            *rgb = from_hsl(
                h - (h / 360.0).floor() * 360.0,
                s.clamp(0.0, 1.0),
                l.clamp(0.0, 1.0),
            );
        }
        "tint" => {
            for v in rgb.iter_mut() {
                *v = (1.0 - (1.0 - v.powf(GAMMA)) * fraction.clamp(0.0, 1.0)).powf(1.0 / GAMMA);
            }
        }
        "shade" => {
            for v in rgb.iter_mut() {
                *v = (v.powf(GAMMA) * fraction.clamp(0.0, 1.0)).powf(1.0 / GAMMA);
            }
        }
        "comp" => {
            let (h, s, l) = to_hsl(rgb);
            *rgb = from_hsl((h + 180.0) % 360.0, s, l);
        }
        "inv" => *rgb = [1.0 - rgb[0], 1.0 - rgb[1], 1.0 - rgb[2]],
        "gray" => {
            let y = 0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2];
            *rgb = [y, y, y];
        }
        _ => {}
    }
}

// Hue in degrees, saturation and lightness 0 to 1.
fn to_hsl(c: &[f64; 3]) -> (f64, f64, f64) {
    let max = c[0].max(c[1].max(c[2]));
    let min = c[0].min(c[1].min(c[2]));
    let l = (max + min) / 2.0;
    let d = max - min;
    if d == 0.0 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if max == c[0] {
        (c[1] - c[2]) / d + if c[1] < c[2] { 6.0 } else { 0.0 }
    } else if max == c[1] {
        (c[2] - c[0]) / d + 2.0
    } else {
        (c[0] - c[1]) / d + 4.0
    };
    (h * 60.0, s, l)
}

fn from_hsl(h: f64, s: f64, l: f64) -> [f64; 3] {
    if s == 0.0 {
        return [l, l, l];
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let part = |t: f64| {
        let t = t - t.floor();
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    [
        part(h / 360.0 + 1.0 / 3.0),
        part(h / 360.0),
        part(h / 360.0 - 1.0 / 3.0),
    ]
}
