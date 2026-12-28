//! First-page rendering for the preview pane (same bounds and white-paper compositing as thumbnails).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use pdfcraft_render::{PageRenderer, RenderConfig, RenderRequest, RenderWarning, RequestKind};

/// The largest width or height of a preview-pane bitmap.
pub const MAX_PREVIEW_SIDE: u32 = 4096;

/// Coverage values one page may keep while it renders, which bounds the preview host's memory: a
/// small file can decode to far more content than its size suggests.
const MAX_COVERAGE: usize = 1 << 28;

/// How long one page may render before the preview gives up on it.
pub const MAX_RENDER_TIME: Duration = Duration::from_secs(10);

/// A rendered page: top-down BGRA pixels (Windows 32-bit DIB), opaque.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewBitmap {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Renders the first page fitted into a rectangle of at most `max_width` × `max_height` pixels,
/// each clamped to `1..=MAX_PREVIEW_SIDE` (a zero side gets one pixel). A page that takes longer
/// than [`MAX_RENDER_TIME`] is an error. Never panics.
pub fn render_page_fit(bytes: impl Into<Arc<Vec<u8>>>, max_width: u32, max_height: u32) -> Result<PreviewBitmap, String> {
    render_page_until(bytes, max_width, max_height, &Arc::default(), MAX_RENDER_TIME)
}

/// [`render_page_fit`] that gives up once `cancelled` is set, and sets it itself after `limit`: a
/// page that took too long once isn't tried again with the same flag. Never panics.
pub fn render_page_until(
    bytes: impl Into<Arc<Vec<u8>>>,
    max_width: u32,
    max_height: u32,
    cancelled: &Arc<AtomicBool>,
    limit: Duration,
) -> Result<PreviewBitmap, String> {
    let max_width = max_width.clamp(1, MAX_PREVIEW_SIDE);
    let max_height = max_height.clamp(1, MAX_PREVIEW_SIDE);
    let bytes = bytes.into();
    let (finished, running) = channel::<()>();
    let flag = cancelled.clone();
    std::thread::Builder::new()
        .name("pdfcraft-preview-limit".into())
        .spawn(move || {
            // Dropping `finished` ends the wait early.
            if running.recv_timeout(limit) == Err(RecvTimeoutError::Timeout) {
                flag.store(true, Ordering::Release);
            }
        })
        .map_err(|e| format!("the time limit could not be started: {e}"))?;
    let page =
        catch_unwind(AssertUnwindSafe(|| render(bytes, max_width, max_height, cancelled))).unwrap_or_else(|_| Err("the renderer crashed".into()));
    drop(finished);
    page
}

fn render(bytes: Arc<Vec<u8>>, max_width: u32, max_height: u32, cancelled: &Arc<AtomicBool>) -> Result<PreviewBitmap, String> {
    let stopped = || if cancelled.load(Ordering::Acquire) { Err("the preview was stopped or took too long") } else { Ok(()) };
    stopped()?;
    // The pane is only shown, never saved, so installed CJK faces may draw unembedded CID fonts.
    let mut renderer = PageRenderer::new(bytes, RenderConfig { max_coverage: Some(MAX_COVERAGE), ..RenderConfig::default() }.on_screen());
    renderer.set_cancelled(cancelled.clone());
    if renderer.page_count() == 0 {
        return Err("the document could not be opened or has no pages".into());
    }
    let (w, h) = renderer.page_size(0).ok_or("the first page's size could not be read")?;
    if !w.is_finite() || !h.is_finite() || w < 0.5 || h < 0.5 {
        return Err(format!("the first page has an invalid size ({w}×{h} pt)"));
    }
    let scale = (max_width as f32 / w).min(max_height as f32 / h);
    let page = renderer.render(RenderRequest { page: 0, kind: RequestKind::Pixels, tile: None, scale, tag: 0, preview: true });
    // A stopped render returns a partly drawn page, which must not pass for the whole one.
    stopped()?;
    if let Some(e) = page.error {
        return Err(e);
    }
    if page.warnings.contains(&RenderWarning::ContentTruncated) {
        return Err("the first page has too much content for a preview".into());
    }
    let pixels =
        usize::try_from(page.width).ok().and_then(|w| w.checked_mul(usize::try_from(page.height).ok()?)).ok_or("the preview is too large")?;
    let rgba: &[u8] = &page.rgba;
    if pixels == 0 || rgba.len() != pixels.saturating_mul(4) {
        return Err("the renderer returned no pixels".into());
    }
    let mut bgra = Vec::with_capacity(rgba.len());
    for p in rgba.as_chunks::<4>().0 {
        let paper = 255 - p[3];
        bgra.extend_from_slice(&[p[2].saturating_add(paper), p[1].saturating_add(paper), p[0].saturating_add(paper), 255]);
    }
    Ok(PreviewBitmap { width: page.width, height: page.height, bgra })
}
