//! Where fonts come from: the app finds the font files, this crate reads none itself.

/// The style of a font asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FontStyles(u8);

impl FontStyles {
    pub const REGULAR: FontStyles = FontStyles(0);
    pub const BOLD: FontStyles = FontStyles(1);
    pub const ITALIC: FontStyles = FontStyles(2);

    pub fn new(bold: bool, italic: bool) -> FontStyles {
        FontStyles(u8::from(bold) | u8::from(italic) << 1)
    }

    pub fn bold(self) -> bool {
        self.0 & 1 != 0
    }

    pub fn italic(self) -> bool {
        self.0 & 2 != 0
    }
}

/// Font file bytes and, for a .ttc collection, which font in it. `trusted`: the app ships this font and knows it to be
/// sound, which lets it be shaped on wasm32, where a damaged font could abort the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontFile {
    pub data: Vec<u8>,
    pub collection_index: i64,
    pub trusted: bool,
}

impl FontFile {
    pub fn new(data: Vec<u8>) -> FontFile {
        FontFile {
            data,
            collection_index: 0,
            trusted: false,
        }
    }

    pub fn trusted(data: Vec<u8>) -> FontFile {
        FontFile {
            trusted: true,
            ..FontFile::new(data)
        }
    }
}

pub trait FontSource: Send + Sync {
    /// The file of the closest font to `family` in `style`, or none when there is none.
    fn find(&self, family: &str, style: FontStyles) -> Option<FontFile>;
}
