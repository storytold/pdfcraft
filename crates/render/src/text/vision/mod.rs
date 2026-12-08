//! Evidence from a bounded raster of a single displayed page.
//!
//! A layout provider supplies geometric hints. Text, offsets and highlights still come from
//! native PDF glyphs. The caller schedules detection off the UI thread and can keep the
//! deterministic layout whenever a detection is unavailable.

#[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
mod paddle;

#[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
mod reading_order;

mod codec;
mod table;

#[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
mod tatr;

#[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
pub use codec::{cache_key, document_digest};
#[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
pub use paddle::PpDocLayoutV4;
pub(crate) use table::{MAX_TABLE_CROPS, TABLE_EDGE, TABLE_MARGIN};
pub use table::{TableSpan, VisionTable};
#[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
pub use tatr::TableTransformer;

/// Largest width or height accepted by the layout detector or its render bridge.
pub(crate) const MAX_RASTER_SIDE: u32 = 1200;
pub(crate) const MAX_REGIONS: usize = 300;
/// Confidence a structural region (a table, a caption, a heading...) needs before it parts native text or is read as a
/// table; body text, which parts nothing, keeps the model's own threshold.
pub(crate) const STRUCTURAL_CONFIDENCE: f32 = 0.8;

/// Region classes in the pinned PP-DocLayoutV4 label map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutClass {
    Abstract,
    Algorithm,
    AsideText,
    Chart,
    Content,
    DisplayFormula,
    DocumentTitle,
    FigureTitle,
    Footer,
    FooterImage,
    Footnote,
    FormulaNumber,
    Header,
    HeaderImage,
    Image,
    InlineFormula,
    Number,
    ParagraphTitle,
    Reference,
    ReferenceContent,
    Seal,
    Table,
    Text,
    VerticalText,
    VisionFootnote,
}

impl LayoutClass {
    /// Every class, in the order of the pinned model's label map (and of the cache codec).
    pub(crate) const ALL: [Self; 25] = [
        Self::Abstract,
        Self::Algorithm,
        Self::AsideText,
        Self::Chart,
        Self::Content,
        Self::DisplayFormula,
        Self::DocumentTitle,
        Self::FigureTitle,
        Self::Footer,
        Self::FooterImage,
        Self::Footnote,
        Self::FormulaNumber,
        Self::Header,
        Self::HeaderImage,
        Self::Image,
        Self::InlineFormula,
        Self::Number,
        Self::ParagraphTitle,
        Self::Reference,
        Self::ReferenceContent,
        Self::Seal,
        Self::Table,
        Self::Text,
        Self::VerticalText,
        Self::VisionFootnote,
    ];
}

/// Top-down, tightly packed 8-bit RGB raster on white.
pub struct VisionImage<'a> {
    pub width: u32,
    pub height: u32,
    pub rgb: &'a [u8],
}

/// A candidate region with cyclic corners and confidence between 0 and 1.
#[derive(Clone, Debug, PartialEq)]
pub struct VisionRegion {
    pub class: LayoutClass,
    pub confidence: f32,
    pub quad: [[f32; 2]; 4],
}

/// Immediate successor evidence. Indices address the regions in this prediction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VisionSuccessor {
    pub from: usize,
    pub to: usize,
    pub probability: f32,
}

/// Regions in decoded reading order, with the direct edges retained after cycle removal.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VisionLayout {
    pub regions: Vec<VisionRegion>,
    pub successors: Vec<VisionSuccessor>,
    /// Rectifying roll, quadrant confidence, shear, and two perspective coefficients.
    /// The raster and the returned quadrilaterals are in the original coordinates.
    pub deformation: Option<[f32; 5]>,
    /// Grids recognized in table regions ([`TableProvider`]), in displayed page points.
    pub tables: Vec<VisionTable>,
}

/// Object classes of a PubTables-1M structure recognizer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableClass {
    Table,
    Column,
    Row,
    ColumnHeader,
    ProjectedRowHeader,
    SpanningCell,
}

/// A structure object with confidence between 0 and 1 and its box `[x0, y0, x1, y1]` in the crop's pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TableObject {
    pub class: TableClass,
    pub confidence: f32,
    pub bounds: [f32; 4],
}

/// Synchronous table structure recognition on one table crop, for a background worker. Text and its cells' contents
/// still come from the PDF's glyphs.
pub trait TableProvider: Send + Sync {
    /// Largest crop side this provider accepts, in pixels.
    fn max_input_side(&self) -> u32 {
        TABLE_EDGE
    }

    /// Change this key when the model or decoding policy changes so cached hints can be revised.
    fn revision(&self) -> &'static str;

    /// Rows, columns, spanning cells and headers on a crop whose longer side is at most the provider's input size.
    fn recognize(&self, image: VisionImage<'_>) -> Result<Vec<TableObject>, VisionError>;
}

#[derive(Debug, thiserror::Error)]
pub enum VisionError {
    #[error("layout detection requires a complete page raster within its size limits")]
    Raster,
    #[error("failed to read the layout model: {0}")]
    Read(#[from] std::io::Error),
    #[error("layout model size or SHA-256 differs from the supported release")]
    Integrity,
    #[error("failed to load or run the layout model: {0}")]
    Runtime(String),
    #[error("the layout model is already running")]
    Busy,
    #[error("the layout model returned an invalid tensor")]
    Output,
}

/// Synchronous detection primitive for a background worker; coordinates map to the supplied
/// raster (origin at top left, y down). Failures leave the caller's native layout available.
pub trait LayoutProvider: Send + Sync {
    /// Change this key when the model or decoding policy changes so cached hints can be revised.
    fn revision(&self) -> &'static str;

    fn detect(&self, image: VisionImage<'_>) -> Result<Vec<VisionRegion>, VisionError>;

    /// Providers without a reading-order head can return geometric evidence alone.
    fn analyze(&self, image: VisionImage<'_>) -> Result<VisionLayout, VisionError> {
        Ok(VisionLayout { regions: self.detect(image)?, ..VisionLayout::default() })
    }
}

pub(crate) fn raster_pixels(width: u32, height: u32) -> Result<usize, VisionError> {
    if width == 0 || height == 0 || width > MAX_RASTER_SIDE || height > MAX_RASTER_SIDE {
        return Err(VisionError::Raster);
    }
    Ok((width * height) as usize)
}

/// Composite a bounded premultiplied RGBA raster over white.
pub(crate) fn opaque_rgb(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, VisionError> {
    let pixels = raster_pixels(width, height)?;
    if rgba.len() != 4 * pixels {
        return Err(VisionError::Raster);
    }
    let mut rgb = Vec::with_capacity(3 * pixels);
    for [r, g, b, a] in rgba.as_chunks::<4>().0 {
        let white = u8::MAX - a;
        rgb.extend([r.saturating_add(white), g.saturating_add(white), b.saturating_add(white)]);
    }
    Ok(rgb)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{PageRenderer, RenderConfig};

    #[test]
    fn layout_raster_preserves_opaque_and_composites_premultiplied_pixels() {
        let input = [12, 34, 56, 255, 0, 0, 0, 0, 50, 20, 1, 100];
        let expected = [12, 34, 56, 255, 255, 255, 205, 175, 156];
        assert_eq!(opaque_rgb(3, 1, &input).ok().as_deref(), Some(expected.as_slice()));
        assert!(opaque_rgb(3, 2, &input).is_err());
        assert!(opaque_rgb(u32::MAX, 1, &input).is_err());
    }

    #[test]
    fn detected_pixels_map_to_displayed_crop_after_user_unit_and_rotation() -> Result<(), VisionError> {
        struct DetectBlackRectangle;

        impl LayoutProvider for DetectBlackRectangle {
            fn revision(&self) -> &'static str {
                "test"
            }

            fn detect(&self, image: VisionImage<'_>) -> Result<Vec<VisionRegion>, VisionError> {
                assert!(image.width > image.height);
                assert!(image.width <= MAX_RASTER_SIDE);
                let width = image.width as usize;
                let (mut x0, mut y0, mut x1, mut y1) = (image.width, image.height, 0, 0);
                for (i, pixel) in image.rgb.as_chunks::<3>().0.iter().enumerate() {
                    if *pixel == [0; 3] {
                        let (x, y) = ((i % width) as u32, (i / width) as u32);
                        x0 = x0.min(x);
                        y0 = y0.min(y);
                        x1 = x1.max(x + 1);
                        y1 = y1.max(y + 1);
                    }
                }
                assert!(x0 < x1 && y0 < y1);
                let [x0, y0, x1, y1] = [x0, y0, x1, y1].map(|n| n as f32);
                Ok(vec![VisionRegion { class: LayoutClass::Image, confidence: 1.0, quad: [[x0, y0], [x1, y0], [x1, y1], [x0, y1]] }])
            }
        }

        let pdf = pdfcraft_testkit::Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
            .obj(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 220] /CropBox [10 10 110 210] /UserUnit 2 /Rotate 90 /Resources << >> /Contents 4 0 R >>",
            )
            .stream("", "0 g 20 30 10 20 re f")
            .build();
        let mut renderer = PageRenderer::new(Arc::new(pdf), RenderConfig::default());
        let regions = renderer.detect_layout(0, &DetectBlackRectangle)?;
        assert_eq!(regions.len(), 1);
        for (observed, expected) in regions[0].quad.into_iter().zip([[40., 20.], [80., 20.], [80., 40.], [40., 40.]]) {
            assert!((observed[0] - expected[0]).abs() < 1.0 && (observed[1] - expected[1]).abs() < 1.0, "{observed:?} vs {expected:?}");
        }
        Ok(())
    }
}
