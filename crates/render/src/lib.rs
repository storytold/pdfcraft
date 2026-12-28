//! pdfcraft-render — page rasterization and document inspection.
//!
//! **Bootstrap status (see ADR-0004):** rasterization uses the shared `craft-pdf` facade over `hayro`
//! (hayro-interpret + vello_cpu). Inspection uses the lazy `cos` reader with a read-only lopdf
//! object adapter and retains `lopdf` loading for compatibility repairs. The renderer and that
//! adapter are replaced by `model` and the DisplayList design in M1–M2. The public API is what the engine and UI rely on, so
//! the swap stays internal to this crate.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod backend;
mod inspect;
mod link_area;
mod pixels;
mod raster;
mod reading;
mod separations;
mod structure;
mod system_font;
pub mod text;
pub mod transition;

pub use inspect::{
    Annot3d, Annotation, Attachment, AttachmentSource, DestView, Dimension3d, DocInfo, Field, FieldKind, FontInfo, Format3d, Layer, LayerItem,
    LayerOp, LayerRow, Link, LinkTarget, MAX_GROUP_DEPTH, OutlineItem, PageInfo, PageTransition, Popup, Portfolio, PortfolioView, Projection3d,
    RemoteDestination, ReviewStates, TransitionStyle, View3d, Xfa, annot_3d, attachment_data, check_pages, fill_group_text, group_primaries, inspect,
    inspect_fonts, link_replies, looks_like_pdf, named_destination, page_count, pretty_date, thread_tops, upright_rect,
};
pub use link_area::{MAX_LINK_QUADS, MAX_URI_BASE_BYTES, link_quads, quad_contains, resolve_uri};
pub use pixels::Pixels;
pub use raster::{
    MAX_PIXELS, MAX_SIDE, PRINT_TAG, PageRenderer, RenderConfig, RenderPool, RenderRequest, RenderStats, RenderWarning, RenderedPage, RequestKind,
    Retiring, Tile, device_pixels, effective_scale,
};
pub use reading::{ReadingColors, ReadingParams};
pub use separations::{
    Above, Coverage, InkInfo, InkStats, MAX_PLATE_PIXELS, MAX_PROFILE_BYTES, MAX_SPOT_INKS, Separations, Simulation, Stats, check_simulation_profile,
    check_simulation_profile_size,
};
pub use text::{PageText, TextGlyph};

/// Errors surfaced to the user when a document cannot be opened.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("the file is not a readable PDF: {0}")]
    Invalid(String),
    #[error("the document is protected by a password")]
    NeedsPassword,
    #[error("the password is incorrect")]
    WrongPassword,
    #[error("{0}")]
    Unsupported(String),
}

#[cfg(test)]
mod lab_bradford_tests;
