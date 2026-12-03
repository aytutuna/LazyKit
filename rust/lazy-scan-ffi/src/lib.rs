//! The UniFFI surface of lazy-scan for Kotlin: finding a page in a photo, cutting it out and cleaning it up, and following a
//! page through a camera's live frames. Pictures cross as RGBA byte buffers, one call a picture.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use lazy_image::Rgba;
use lazy_scan::{
    CapturePlacement as Placement, CaptureQuality as Quality, CaptureState as State, Detection,
    EnhanceMode, Filter, LiveFrame, LiveQuadTracker, LiveUpdate as Update, Page, PageSizing, Point,
    Quad, corrected_page, frame_found, locate, whole_photo_page,
};
use lazy_scan_model::OrtModel;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

mod book;
pub use book::BookAxis;
mod flatbed;
mod id_card;
mod page;
pub use page::{
    AdjustColor, BlankOptions, BlankReading, BlankSensitivity, EnhanceKind, EnhanceOptions,
    EnhancedPage, GlareFound, PageAdjustments, PageScan, PatchFound, SeparatorCode, SpineEdge,
    SpineSoftened, spine_gutter_edge,
};
mod photo_import;
pub use photo_import::{ImportAction, ImportPlan, ImportReason, PhotoScan};
mod pixels;
pub use pixels::Pixels;
mod receipt;

uniffi::setup_scaffolding!();

/// Every call can fail, even the ones that only compute: Swift turns a panic into an error only for a function that declares
/// one, and aborts the app for any other.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum ScanError {
    #[error("the corner model: {reason}")]
    Model { reason: String },
    #[error("invalid input: {reason}")]
    Invalid { reason: String },
}

#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct ScanPoint {
    pub x: f64,
    pub y: f64,
}

/// Four corners in the order of the page: top left, top right, bottom right, bottom left.
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct ScanQuad {
    pub top_left: ScanPoint,
    pub top_right: ScanPoint,
    pub bottom_right: ScanPoint,
    pub bottom_left: ScanPoint,
}

/// RGBA, four bytes a pixel, rows top to bottom.
#[derive(Debug, Clone, uniffi::Record)]
pub struct ScanImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Pixels,
}

/// The clean-up a page gets; Original leaves the pixels as cut out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ScanFilter {
    Original,
    Enhanced,
    Grayscale,
    BlackAndWhite,
    Whiteboard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CaptureState {
    NoPage,
    Moving,
    Steadying,
    Captured,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CaptureQuality {
    Good,
    Blurry,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CapturePlacement {
    Fine,
    Far,
    CutOff,
}

/// Where the page is in a photo, in the photo's pixels, and whether the model and the photo's edges are both sure of it. When
/// `clear` is false the corner editor starts from `corners`.
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct PageFound {
    pub corners: ScanQuad,
    pub clear: bool,
}

/// A page cut out of its photo. `gray` says it has no colour (gray or black and white).
#[derive(Debug, Clone, uniffi::Record)]
pub struct CutPage {
    pub image: ScanImage,
    pub dpi: u32,
    pub gray: bool,
    pub corners: ScanQuad,
}

/// What the tracker saw in a live frame. `outline` is the page to draw as shares (0 to 1) of the frame as the sensor gives it.
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct LiveUpdate {
    pub outline: Option<ScanQuad>,
    pub state: CaptureState,
    pub progress: f64,
    pub timestamp_ms: f64,
    pub is_steady: bool,
    pub should_capture: bool,
    pub quality: CaptureQuality,
    pub placement: CapturePlacement,
    pub suggests_shutter: bool,
}

impl From<ScanQuad> for Quad {
    fn from(q: ScanQuad) -> Quad {
        let p = |p: ScanPoint| Point::new(p.x, p.y);
        Quad([
            p(q.top_left),
            p(q.top_right),
            p(q.bottom_right),
            p(q.bottom_left),
        ])
    }
}

impl From<Quad> for ScanQuad {
    fn from(q: Quad) -> ScanQuad {
        let p = |p: Point| ScanPoint { x: p.x, y: p.y };
        ScanQuad {
            top_left: p(q.0[0]),
            top_right: p(q.0[1]),
            bottom_right: p(q.0[2]),
            bottom_left: p(q.0[3]),
        }
    }
}

impl From<ScanFilter> for Filter {
    fn from(f: ScanFilter) -> Filter {
        match f {
            ScanFilter::Original => Filter::Original,
            ScanFilter::Enhanced => Filter::Enhanced,
            ScanFilter::Grayscale => Filter::Grayscale,
            ScanFilter::BlackAndWhite => Filter::BlackAndWhite,
            ScanFilter::Whiteboard => Filter::Whiteboard,
        }
    }
}

impl From<State> for CaptureState {
    fn from(s: State) -> Self {
        match s {
            State::NoPage => CaptureState::NoPage,
            State::Moving => CaptureState::Moving,
            State::Steadying => CaptureState::Steadying,
            State::Captured => CaptureState::Captured,
        }
    }
}

impl From<Quality> for CaptureQuality {
    fn from(q: Quality) -> Self {
        match q {
            Quality::Good => CaptureQuality::Good,
            Quality::Blurry => CaptureQuality::Blurry,
            Quality::Dark => CaptureQuality::Dark,
        }
    }
}

impl From<Placement> for CapturePlacement {
    fn from(p: Placement) -> Self {
        match p {
            Placement::Fine => CapturePlacement::Fine,
            Placement::Far => CapturePlacement::Far,
            Placement::CutOff => CapturePlacement::CutOff,
        }
    }
}

impl From<Update> for LiveUpdate {
    fn from(u: Update) -> Self {
        LiveUpdate {
            outline: u.outline.map(Into::into),
            state: u.state.into(),
            progress: u.progress,
            timestamp_ms: u.timestamp_ms,
            is_steady: u.is_steady,
            should_capture: u.should_capture,
            quality: u.quality.into(),
            placement: u.placement.into(),
            suggests_shutter: u.suggests_shutter,
        }
    }
}

impl From<uniffi::UnexpectedUniFFICallbackError> for ScanError {
    fn from(error: uniffi::UnexpectedUniFFICallbackError) -> Self {
        ScanError::Model {
            reason: error.reason,
        }
    }
}

fn invalid(reason: &str) -> ScanError {
    ScanError::Invalid {
        reason: reason.to_string(),
    }
}

fn rgba(image: ScanImage) -> Result<Rgba, ScanError> {
    let (width, height) = (image.width as usize, image.height as usize);
    let size = width.checked_mul(height).and_then(|n| n.checked_mul(4));
    if width == 0 || height == 0 || size != Some(image.pixels.len()) {
        return Err(invalid("the pixels do not match the size"));
    }
    Ok(Rgba::new(width, height, image.pixels.0))
}

fn image(i: Rgba) -> ScanImage {
    ScanImage {
        width: i.width as u32,
        height: i.height as u32,
        pixels: i.data.into(),
    }
}

pub(crate) fn cut_page(page: Page) -> CutPage {
    let gray = matches!(
        page.mode,
        Some(EnhanceMode::Gray | EnhanceMode::BlackAndWhite)
    );
    CutPage {
        gray,
        dpi: page.dpi,
        corners: page.corners.into(),
        image: ScanImage {
            width: page.image.width as u32,
            height: page.image.height as u32,
            pixels: page.image.data.into(),
        },
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where the corner model's bytes come from, asked once, on the first photo or frame that needs the model, on whichever thread
/// that is: the file is 13 MB, which must not be read where the scanner is made.
#[uniffi::export(with_foreign)]
pub trait ModelSource: Send + Sync {
    fn model(&self) -> Result<Vec<u8>, ScanError>;
}

#[cfg(feature = "ort")]
fn load(
    library: &std::path::Path,
    onnx: &[u8],
    threads: usize,
    _source: &Arc<dyn ModelSource>,
) -> Result<OrtModel, lazy_scan_model::ModelError> {
    OrtModel::load(library, onnx, threads)
}

/// The library is linked in, so `library` names nothing.
#[cfg(feature = "ort-linked")]
fn load(
    _library: &std::path::Path,
    onnx: &[u8],
    threads: usize,
    source: &Arc<dyn ModelSource>,
) -> Result<OrtModel, lazy_scan_model::ModelError> {
    // Core ML does not keep the bytes; if the CPU has to take over, the source is asked again.
    let source = source.clone();
    OrtModel::load_linked(
        onnx,
        threads,
        Box::new(move || {
            source
                .model()
                .map_err(|e| lazy_scan_model::ModelError::Load(e.to_string()))
        }),
    )
}

/// The corner model, loaded on first use and not tried again if it fails.
pub(crate) struct LazyModel {
    source: Mutex<Option<Arc<dyn ModelSource>>>,
    library: PathBuf,
    threads: usize,
    loaded: OnceLock<Result<OrtModel, String>>,
}

impl LazyModel {
    pub(crate) fn get(&self) -> Result<&OrtModel, ScanError> {
        let loaded = self.loaded.get_or_init(|| {
            let source = locked(&self.source).clone().ok_or("no model source")?;
            let onnx = source.model().map_err(|e| e.to_string())?;
            load(&self.library, &onnx, self.threads, &source).map_err(|e| e.to_string())
        });
        loaded.as_ref().map_err(|reason| ScanError::Model {
            reason: reason.clone(),
        })
    }
}

/// Finds pages in photos and makes them. With the corner model it also finds the page by itself; without it a photo gets the
/// corner editor's start rectangle, and pages are still cut out along corners the caller gives.
#[derive(uniffi::Object)]
pub struct Scanner {
    pub(crate) model: Option<LazyModel>,
}

#[uniffi::export]
impl Scanner {
    /// A scanner with no corner model.
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Scanner { model: None })
    }

    /// `source` gives the DocAligner model file; `ort_library` names the ONNX Runtime library to load (the app ships it), `threads`
    /// 0 lets the runtime choose. Both are read when the first photo or frame needs the model; one that does not load fails
    /// `find_page` with a model error every time and leaves live frames without a page.
    #[uniffi::constructor]
    pub fn with_model(
        source: Arc<dyn ModelSource>,
        ort_library: String,
        threads: u32,
    ) -> Arc<Self> {
        Arc::new(Scanner {
            model: Some(LazyModel {
                source: Mutex::new(Some(source)),
                library: PathBuf::from(ort_library),
                threads: threads as usize,
                loaded: OnceLock::new(),
            }),
        })
    }

    /// Loads the corner model now if it is not loaded, so a start-up check can see the model and ONNX Runtime open.
    pub fn ready(&self) -> Result<(), ScanError> {
        match &self.model {
            Some(model) => model.get().map(|_| ()),
            None => Err(ScanError::Model {
                reason: "no model".into(),
            }),
        }
    }

    /// What runs the corner model once it is loaded: "Core ML" or "CPU". Loads it if it is not.
    pub fn engine(&self) -> Result<String, ScanError> {
        match &self.model {
            Some(model) => model.get().map(|m| m.engine().to_string()),
            None => Err(ScanError::Model {
                reason: "no model".into(),
            }),
        }
    }

    /// The page in `photo` (upright). A page the model is sure of is moved onto the photo's edges; anything less gives the corner
    /// editor's start, a rectangle inset from the edges.
    pub fn find_page(&self, photo: ScanImage) -> Result<PageFound, ScanError> {
        let photo = rgba(photo)?;
        let start = PageFound {
            corners: Quad::start(photo.width as f64, photo.height as f64).into(),
            clear: false,
        };
        let Some(model) = &self.model else {
            return Ok(start);
        };
        let found = locate(&photo, model.get()?).map_err(|e| ScanError::Model {
            reason: e.to_string(),
        })?;
        Ok(found.map_or(start, |f| PageFound {
            corners: f.quad.into(),
            clear: f.sure,
        }))
    }

    /// The page of `photo` cut along `corners`, its perspective corrected and cleaned up with `filter`, at most 3508 pixels long.
    /// `region` is the user's two-letter country code, which sizes a page that matches no paper. `None` when the corners outline
    /// no page.
    pub fn make_page(
        &self,
        photo: ScanImage,
        corners: ScanQuad,
        filter: ScanFilter,
        region: Option<String>,
    ) -> Result<Option<CutPage>, ScanError> {
        let photo = rgba(photo)?;
        let page = corrected_page(
            &photo,
            &corners.into(),
            filter.into(),
            PageSizing::SEND,
            region.as_deref(),
        );
        Ok(page.map(cut_page))
    }

    /// The whole photo as the page, with only the filter applied.
    pub fn make_whole_page(
        &self,
        photo: ScanImage,
        filter: ScanFilter,
        region: Option<String>,
    ) -> Result<Option<CutPage>, ScanError> {
        let photo = rgba(photo)?;
        let page = whole_photo_page(&photo, filter.into(), PageSizing::SEND, region.as_deref());
        Ok(page.map(cut_page))
    }
}

/// Follows the page through a camera's live frames for the outline drawn over the preview and the shutter's decision. Frames
/// are handled one at a time; the other calls may come from any thread and drop a frame being handled meanwhile.
#[derive(uniffi::Object)]
pub struct LiveScanner {
    scanner: Arc<Scanner>,
    tracker: Mutex<LiveQuadTracker>,
}

#[uniffi::export]
impl LiveScanner {
    #[uniffi::constructor]
    pub fn new(scanner: Arc<Scanner>) -> Arc<Self> {
        Arc::new(LiveScanner {
            scanner,
            tracker: Mutex::new(LiveQuadTracker::default()),
        })
    }

    /// Whether a frame taken at `timestamp_ms` is wanted: not when it comes too soon after the last one. `warm` says the phone is
    /// warm, which slows the frames down. Asked before the frame's bytes are copied.
    pub fn due(&self, timestamp_ms: f64, warm: bool) -> Result<bool, ScanError> {
        let mut tracker = locked(&self.tracker);
        tracker.set_reduced(warm);
        Ok(tracker.is_due(timestamp_ms))
    }

    /// One camera frame (`width` x `height` RGBA, rows `row_stride` bytes apart, as the sensor gives it) taken at `timestamp_ms`;
    /// `rotation_degrees` is the clockwise turn that makes it upright. `None` when the frame comes too soon after the last one
    /// or the tracker was reset while it was being handled.
    pub fn process(
        &self,
        frame: Vec<u8>,
        width: u32,
        height: u32,
        row_stride: u32,
        rotation_degrees: i32,
        timestamp_ms: f64,
    ) -> Result<Option<LiveUpdate>, ScanError> {
        let size = (width, height, row_stride);
        self.read_frame(&frame, size, rotation_degrees, timestamp_ms, false)
    }

    /// `process` for a frame whose bytes come blue first (an iPhone's camera).
    pub fn process_bgra(
        &self,
        frame: Vec<u8>,
        width: u32,
        height: u32,
        row_stride: u32,
        rotation_degrees: i32,
        timestamp_ms: f64,
    ) -> Result<Option<LiveUpdate>, ScanError> {
        let size = (width, height, row_stride);
        self.read_frame(&frame, size, rotation_degrees, timestamp_ms, true)
    }

    /// Judges the page afresh: how steady it is and whether it was taken start over with the next frame.
    pub fn reset(&self) -> Result<(), ScanError> {
        locked(&self.tracker).reset();
        Ok(())
    }

    /// A photo was taken of the page in view: it counts as taken, so it is not taken again until it moves away or goes.
    pub fn mark_captured(&self) -> Result<(), ScanError> {
        locked(&self.tracker).mark_captured();
        Ok(())
    }

    /// A photo can be taken again: a page counted as taken while no photo was taken of it is judged afresh.
    pub fn rearm(&self) -> Result<(), ScanError> {
        locked(&self.tracker).rearm();
        Ok(())
    }

    /// The camera stops for a while (the corner editor, the background): what is known of the page is kept, above all that it
    /// was taken.
    pub fn pause(&self) -> Result<(), ScanError> {
        locked(&self.tracker).pause();
        Ok(())
    }
}

impl LiveScanner {
    fn read_frame(
        &self,
        frame: &[u8],
        (width, height, row_stride): (u32, u32, u32),
        rotation_degrees: i32,
        timestamp_ms: f64,
        bgra: bool,
    ) -> Result<Option<LiveUpdate>, ScanError> {
        let small = lazy_scan::frame::downscaled(
            frame,
            width as usize,
            height as usize,
            row_stride as usize,
            lazy_scan::ANALYSIS_LONG_SIDE,
            bgra,
        )
        .ok_or_else(|| invalid("the frame does not match its size"))?;
        let mut live = LiveFrame {
            image: Arc::new(small),
            timestamp_ms,
            model: None,
        };
        let Some(ticket) = locked(&self.tracker).begin(&live) else {
            return Ok(None);
        };
        // The model runs outside the lock: a reset meanwhile makes the answer be dropped.
        if let Some(Ok(model)) = self.scanner.model.as_ref().map(LazyModel::get) {
            live.model = frame_found(&live.image, rotation_degrees.rem_euclid(360), model);
        }
        let read = ticket.read_page(&live, |_, _| Detection::default());
        let update = locked(&self.tracker).finish_page(&ticket, &live, read);
        Ok(update.map(Into::into))
    }
}
