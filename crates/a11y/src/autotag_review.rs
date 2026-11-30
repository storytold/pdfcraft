//! What auto-tag decided by judgement, located so a person knows where to check it.
//!
//! Auto-tag ([`crate::autotag_text_with_review`]) pushes one [`ReviewItem`] for each call it makes
//! that a person should check: a heading chosen by weight, a heading level lowered or capped,
//! an image marked as an artifact, and running text marked as a header or footer artifact. Each
//! item has the place an accessibility check finding has: the page, the structure element (when
//! there is one) and the bounds in user space.

use std::borrow::Cow;

use pdfcraft_cos::ObjRef;

/// Why a person should check part of an auto-tag result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReviewKind {
    /// A heading chosen because it is bold, not because it is at least 1.15 times the body size.
    HeadingByWeight,
    /// A heading whose level was lowered so no level is skipped, or capped at H6.
    HeadingLevelAdjusted,
    /// An image outside text, marked as an artifact: it may need to be a figure with alternate text.
    ImageArtifact,
    /// Text marked as a running header or footer artifact because it repeats on the pages.
    PaginationGuess,
}

impl ReviewKind {
    /// The machine-readable id: `heading_by_weight`, `heading_level_adjusted`, `image_artifact`
    /// or `pagination_guess`.
    pub fn id(self) -> &'static str {
        match self {
            ReviewKind::HeadingByWeight => "heading_by_weight",
            ReviewKind::HeadingLevelAdjusted => "heading_level_adjusted",
            ReviewKind::ImageArtifact => "image_artifact",
            ReviewKind::PaginationGuess => "pagination_guess",
        }
    }
}

/// One auto-tag decision to check, and where.
#[derive(Clone, Debug, PartialEq)]
pub struct ReviewItem {
    pub kind: ReviewKind,
    /// 0-based page index.
    pub page: usize,
    /// The structure element written for it; `None` for an artifact, which has none.
    pub object: Option<ObjRef>,
    /// `[x0, y0, x1, y1]` in the page's user space, when known.
    pub bbox: Option<[f64; 4]>,
    /// One plain sentence saying why it needs checking; the same text is shared by the items
    /// whose message never varies.
    pub message: Cow<'static, str>,
}
