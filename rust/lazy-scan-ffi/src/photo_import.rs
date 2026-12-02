//! Importing a photo of a page the way Lazy Scan's Windows and Mac apps do: the page looked for, then cut out along corners the
//! person may have moved, at Lazy Scan's sizes. The photo is held once, so a review that cuts it again does not copy it again.

use crate::{CutPage, LazyModel, ScanError, ScanImage, ScanQuad, Scanner, cut_page, rgba};
use lazy_image::Rgba;
use lazy_scan::{Action, Filter, PageSizing, Quad, Reason, corrected_page, plan, whole_photo_page};
use lazy_scan_model::CornerModel;
use std::sync::Arc;

/// Whether the page is cut out without asking, or the corner editor shows first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ImportAction {
    Correct,
    Review,
}

/// Why the corners are to be checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ImportReason {
    None,
    Unsure,
    CutOff,
    TwoPages,
    NothingFound,
}

/// What to do with the photo. `corners` are in its pixels; `model_failed` says the corner model did not load or run, so the page
/// search stood in.
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct ImportPlan {
    pub action: ImportAction,
    pub corners: ScanQuad,
    pub reason: ImportReason,
    pub confidence: f64,
    pub by_model: bool,
    pub model_failed: bool,
}

/// An upright photo to be imported.
#[derive(uniffi::Object)]
pub struct PhotoScan {
    scanner: Arc<Scanner>,
    photo: Rgba,
}

#[uniffi::export]
impl PhotoScan {
    #[uniffi::constructor]
    pub fn new(scanner: Arc<Scanner>, photo: ScanImage) -> Result<Arc<Self>, ScanError> {
        Ok(Arc::new(PhotoScan {
            scanner,
            photo: rgba(photo)?,
        }))
    }

    /// The corner model's page, else the page search's.
    pub fn plan(&self) -> Result<ImportPlan, ScanError> {
        let loaded = self.scanner.model.as_ref().map(LazyModel::get);
        let model = match &loaded {
            Some(Ok(model)) => Some(*model as &dyn CornerModel),
            _ => None,
        };
        let (found, failed) = plan(&self.photo, model);
        Ok(ImportPlan {
            action: match found.action {
                Action::Correct => ImportAction::Correct,
                Action::Review => ImportAction::Review,
            },
            corners: found.corners.into(),
            reason: match found.reason {
                Reason::None => ImportReason::None,
                Reason::Unsure => ImportReason::Unsure,
                Reason::CutOff => ImportReason::CutOff,
                Reason::TwoPages => ImportReason::TwoPages,
                Reason::NothingFound => ImportReason::NothingFound,
            },
            confidence: found.confidence,
            by_model: found.by_model,
            model_failed: failed || matches!(loaded, Some(Err(_))),
        })
    }

    /// The photo cut along `corners` with its perspective corrected, no filter, uncapped; `None` when they outline no page.
    /// `region` is the user's two-letter country code.
    pub fn page(
        &self,
        corners: ScanQuad,
        region: Option<String>,
    ) -> Result<Option<CutPage>, ScanError> {
        let quad: Quad = corners.into();
        let page = corrected_page(
            &self.photo,
            &quad,
            Filter::Original,
            PageSizing::SCAN,
            region.as_deref(),
        );
        Ok(page.map(cut_page))
    }

    /// The whole photo as the page.
    pub fn whole_page(&self, region: Option<String>) -> Result<Option<CutPage>, ScanError> {
        let page = whole_photo_page(
            &self.photo,
            Filter::Original,
            PageSizing::SCAN,
            region.as_deref(),
        );
        Ok(page.map(cut_page))
    }
}
