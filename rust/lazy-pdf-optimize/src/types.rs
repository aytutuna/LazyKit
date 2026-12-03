//! What the optimizer is asked and what it reports.

use std::collections::BTreeMap;
use std::sync::Arc;

use lazy_pdf_syntax::Security;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Small,
    Balanced,
    HighQuality,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Step {
    RemoveUnreferenced,
    ObjectStreams,
    RecompressStreams,
    ConvertOldFilters,
    RemoveDuplicates,
    StripThumbnails,
    StripPieceInfo,
    StripPrivateData,
    PruneResources,
    DownsampleImages,
    BilevelImages,
    SubsetFonts,
    Grayscale,
}

impl Step {
    pub fn name(self) -> &'static str {
        match self {
            Step::RemoveUnreferenced => "RemoveUnreferenced",
            Step::ObjectStreams => "ObjectStreams",
            Step::RecompressStreams => "RecompressStreams",
            Step::ConvertOldFilters => "ConvertOldFilters",
            Step::RemoveDuplicates => "RemoveDuplicates",
            Step::StripThumbnails => "StripThumbnails",
            Step::StripPieceInfo => "StripPieceInfo",
            Step::StripPrivateData => "StripPrivateData",
            Step::PruneResources => "PruneResources",
            Step::DownsampleImages => "DownsampleImages",
            Step::BilevelImages => "BilevelImages",
            Step::SubsetFonts => "SubsetFonts",
            Step::Grayscale => "Grayscale",
        }
    }
}

/// What the optimizer does. [`Options::preset`] gives the three presets.
#[derive(Clone)]
pub struct Options {
    pub object_streams: bool,
    pub recompress_streams: bool,
    pub convert_old_filters: bool,
    pub remove_duplicates: bool,
    pub strip_thumbnails: bool,
    pub strip_piece_info: bool,
    pub strip_private_data: bool,
    pub prune_resources: bool,
    /// The resolution images are brought down to; 0 leaves images alone.
    pub image_dpi: u32,
    /// Only images placed at more than this many dpi are touched.
    pub image_dpi_above: u32,
    /// Quality (1 to 100) of the JPEG data written when an image is downsampled.
    pub jpeg_quality: u8,
    /// Gray and colour images whose pixels are all within this many levels of black or white become 1-bit; negative
    /// leaves them.
    pub bilevel_tolerance: i32,
    pub subset_fonts: bool,
    /// Turns colour into gray: the colour operators and the pictures. Shadings, spot colours, Lab and patterns stay.
    pub grayscale: bool,
    /// Encrypts the new file; none writes it open, whatever the source was.
    pub security: Option<Arc<dyn Security>>,
    /// First string of the new /ID.
    pub document_id: Option<Vec<u8>>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            object_streams: true,
            recompress_streams: true,
            convert_old_filters: true,
            remove_duplicates: true,
            strip_thumbnails: true,
            strip_piece_info: true,
            strip_private_data: false,
            prune_resources: true,
            image_dpi: 0,
            image_dpi_above: 0,
            jpeg_quality: 75,
            bilevel_tolerance: -1,
            subset_fonts: false,
            grayscale: false,
            security: None,
            document_id: None,
        }
    }
}

impl Options {
    pub fn preset(preset: Preset) -> Options {
        match preset {
            Preset::Small => Options {
                strip_private_data: true,
                image_dpi: 96,
                image_dpi_above: 144,
                jpeg_quality: 50,
                bilevel_tolerance: 24,
                subset_fonts: true,
                ..Options::default()
            },
            Preset::Balanced => Options {
                image_dpi: 150,
                image_dpi_above: 225,
                jpeg_quality: 80,
                subset_fonts: true,
                ..Options::default()
            },
            Preset::HighQuality => Options {
                strip_piece_info: false,
                image_dpi: 300,
                image_dpi_above: 450,
                jpeg_quality: 92,
                bilevel_tolerance: 0,
                ..Options::default()
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SpaceKind {
    Images,
    Fonts,
    Content,
    Forms,
    Annotations,
    Metadata,
    Structure,
    Attachments,
    Overhead,
    Unreferenced,
}

impl SpaceKind {
    pub const ALL: [SpaceKind; 10] = [
        SpaceKind::Images,
        SpaceKind::Fonts,
        SpaceKind::Content,
        SpaceKind::Forms,
        SpaceKind::Annotations,
        SpaceKind::Metadata,
        SpaceKind::Structure,
        SpaceKind::Attachments,
        SpaceKind::Overhead,
        SpaceKind::Unreferenced,
    ];

    pub fn name(self) -> &'static str {
        match self {
            SpaceKind::Images => "Images",
            SpaceKind::Fonts => "Fonts",
            SpaceKind::Content => "Content",
            SpaceKind::Forms => "Forms",
            SpaceKind::Annotations => "Annotations",
            SpaceKind::Metadata => "Metadata",
            SpaceKind::Structure => "Structure",
            SpaceKind::Attachments => "Attachments",
            SpaceKind::Overhead => "Overhead",
            SpaceKind::Unreferenced => "Unreferenced",
        }
    }
}

/// Where the bytes of a file go. The kinds add up to `file_size`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceAudit {
    pub file_size: u64,
    pub bytes: BTreeMap<SpaceKind, u64>,
}

impl SpaceAudit {
    pub fn of(&self, kind: SpaceKind) -> u64 {
        self.bytes.get(&kind).copied().unwrap_or(0)
    }
}

/// What the run could not do, for the person to be told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    /// Pictures in JPEG need a codec and none was given.
    NeedsCodec,
    /// Fonts with uses that could not be traced were left whole.
    LeftPartialFonts,
    /// Pictures with uses that could not be traced were left at their size.
    LeftPartialImages,
    /// Colour was left as it was: a shading, a spot colour, Lab, a pattern, a picture that could not be read, or content that
    /// could not be traced.
    LeftColor,
}

#[derive(Debug, Clone)]
pub struct OptimizeResult {
    pub bytes: Vec<u8>,
    pub size_before: u64,
    pub size_after: u64,
    pub audit: SpaceAudit,
    pub steps: Vec<(Step, usize)>,
    pub notes: Vec<Note>,
    /// Objects the file lists that could not be read and were left out.
    pub dropped: usize,
}
