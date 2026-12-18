//! Scan & OCR ▸ Deskew pages: straighten a scanned page's skew by placing what the page draws
//! with a matrix about its centre. Nothing is re-encoded and nothing is replaced: the scan keeps
//! its pixels, the invisible text of an OCR layer turns with it and stays searchable, and the
//! page keeps its size.
//!
//! The angle comes from the same estimator OCR preprocessing uses (projection profile over row
//! bands), so the two agree; a page that is straight, blank, or unclear is left alone.

use std::sync::Arc;

use pdfcraft_render::{RenderConfig, RenderRequest};

use crate::{DocId, Edit, EditError, Session};

/// The densest a page is read at: 600 dpi, as for OCR.
const MAX_SCALE: f32 = 600.0 / 72.0;
/// The resolution a page without a picture is read at.
const DEFAULT_SCALE: f32 = 300.0 / 72.0;
/// The most pixels the page is rendered with.
const MAX_PIXELS: f64 = 40_000_000.0;
/// Beyond this the estimate is not a skew but a different orientation: leave the page alone.
const MAX_ANGLE: f64 = 10.0;

/// What [`Session::deskew_page`] did with one page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Deskewed {
    /// The page was rotated, by this many degrees (positive = counter-clockwise).
    Straightened(f64),
    /// Measured and already straight enough: untouched.
    AlreadyStraight,
    /// No skew could be measured (a full-page photograph, a drawing, a blank page): untouched,
    /// for the user to look at.
    Unmeasured,
}

/// The best angle within ±0.25° of `coarse`, scoring every offset from `coarse` itself: the
/// search base never moves, so a step that wins cannot shift the offsets still to be tried.
fn refine_angle(coarse: f64, coarse_score: f64, score: impl Fn(f64) -> f64) -> (f64, f64) {
    let mut best = (coarse, coarse_score);
    let mut d = -0.25;
    while d <= 0.25 + 1e-9 {
        let v = score(coarse + d);
        if v > best.1 {
            best = (coarse + d, v);
        }
        d += 0.05;
    }
    best
}

/// Skew from the strongest straight edges on the page (table rules, frames), for the pages whose
/// text is too sparse for [`pdfcraft_ocr::preprocess::estimate_skew_detail`] — a photograph
/// montage with a thin caption frame still has its rules, and a photograph's own edges spread
/// their votes evenly while a rule's do not.
///
/// Works on a Sobel edge map at about 200 dpi: each edge pixel votes, weighted by its gradient,
/// for the angle that would put its row on a common line. Returns the angle in the same
/// convention as the text estimator, and only when it beats 0° by `1.02`.
fn estimate_skew_by_edges(rgba: &[u8], w: u32, h: u32) -> Option<(f64, f64)> {
    let (w0, h0) = (w as usize, h as usize);
    if w0 < 64 || h0 < 64 || rgba.len() < w0 * h0 * 4 {
        return None;
    }
    // Down to about 200 dpi worth of pixels: enough for a rule, cheap enough to score many angles.
    let step = ((w0.max(h0) as f64 / 1700.0).ceil() as usize).max(1);
    let (w, h) = (w0 / step, h0 / step);
    if w < 64 || h < 64 {
        return None;
    }
    let mut gray = vec![0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let (sx, sy) = (x * step, y * step);
            let i = (sy * w0 + sx) * 4;
            let p = &rgba[i..i + 3];
            gray[y * w + x] = 0.299 * f32::from(p[0]) + 0.587 * f32::from(p[1]) + 0.114 * f32::from(p[2]);
        }
    }
    // Sobel: an edge pixel's weight, kept only when the gradient is worth trusting.
    let at = |x: usize, y: usize| gray[y * w + x];
    let mut pts: Vec<(f64, f64, f64)> = Vec::new();
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let gx = (at(x + 1, y - 1) + 2.0 * at(x + 1, y) + at(x + 1, y + 1)) - (at(x - 1, y - 1) + 2.0 * at(x - 1, y) + at(x - 1, y + 1));
            let gy = (at(x - 1, y + 1) + 2.0 * at(x, y + 1) + at(x + 1, y + 1)) - (at(x - 1, y - 1) + 2.0 * at(x, y - 1) + at(x + 1, y - 1));
            let mag = gx.abs() + gy.abs();
            if mag < 120.0 {
                continue;
            }
            pts.push((x as f64, y as f64, f64::from(mag)));
        }
    }
    if pts.len() < 500 {
        return None;
    }
    let cx = w as f64 / 2.0;
    let max_shift = (cx * 5f64.to_radians().tan()).ceil() as i64 + 2;
    let score = |phi_deg: f64| -> f64 {
        let slope = phi_deg.to_radians().tan();
        let mut profile = vec![0f64; h + 2 * max_shift as usize + 1];
        for &(x, y, m) in &pts {
            let r = y - (x - cx) * slope;
            let idx = r.round() as i64 + max_shift;
            if let Some(p) = profile.get_mut(idx as usize) {
                *p += m;
            }
        }
        profile.iter().map(|p| p * p).sum()
    };
    let flat = score(0.0);
    let mut best = (0.0f64, flat);
    let mut phi = -5.0;
    while phi <= 5.0 + 1e-9 {
        let v = score(phi);
        if v > best.1 {
            best = (phi, v);
        }
        phi += 0.25;
    }
    let (angle, best_score) = refine_angle(best.0, best.1, score);
    if angle.abs() < 0.05 || !best_score.is_finite() || !flat.is_finite() {
        return None;
    }
    Some((angle, best_score / flat))
}

/// What the text estimator had to say about a page.
#[derive(Clone, Copy, PartialEq, Debug)]
enum TextHint {
    /// No text ink at all (a page of rules, a photograph): the edges have to speak for themselves.
    None,
    /// Text ink, but no angle the estimator trusts.
    Unsure(f64),
    /// An angle it trusts.
    Sure(f64),
}

/// The page's skew as this module decides it.
///
/// Two independent readings — the text lines and the page's long edges — and the rule that where
/// the text reading is unsure the two must roughly agree before either is acted on: an angle two
/// methods reach on their own is far less likely to be a photograph's own tilt. A page with no text
/// ink is left to the edges alone, which is what a ruled scan looks like.
fn combine(text: TextHint, edges: Option<(f64, f64)>) -> Option<f64> {
    /// How far apart the two readings may be and still count as the same angle.
    const AGREEMENT: f64 = 0.5;
    /// What the edges' own score has to beat before its angle is worth anything.
    const EDGES_MARGIN: f64 = 1.02;
    match (text, edges) {
        (TextHint::Sure(a), _) => Some(a),
        (TextHint::Unsure(a), Some((e, m))) if m >= EDGES_MARGIN && (e - a).abs() <= AGREEMENT => Some(e),
        (TextHint::Unsure(_), _) => None,
        (TextHint::None, Some((e, m))) if m >= EDGES_MARGIN => Some(e),
        (TextHint::None, _) => None,
    }
}

fn measure(image: &pdfcraft_ocr::OcrImage) -> Option<f64> {
    let text = match pdfcraft_ocr::preprocess::estimate_skew_detail(image) {
        Some(skew) if skew.clear => TextHint::Sure(skew.angle),
        Some(skew) => TextHint::Unsure(skew.angle),
        None => TextHint::None,
    };
    combine(text, estimate_skew_by_edges(image.rgba(), image.width(), image.height()))
}

/// Everything one page needs, taken from the document without changing it. Plain data, so a
/// caller may hand it to another thread.
#[derive(Clone)]
pub struct DeskewInputs {
    pages: Vec<PageInputs>,
    min_angle: f64,
}

#[derive(Clone)]
struct PageInputs {
    page: usize,
    bytes: Arc<Vec<u8>>,
    password: Option<Arc<str>>,
    scale: f32,
}

/// A page measured: what to do with it is the outcome, and the angle it carries is the one to
/// place its content by.
pub struct Prepared {
    pub page: usize,
    pub outcome: Deskewed,
    /// Why the page could not be measured, when that is known.
    pub error: Option<String>,
}

impl DeskewInputs {
    /// Measure (and rotate, and encode) every page, in parallel. Nothing here touches a document.
    pub fn prepare(self, threads: usize) -> Vec<Prepared> {
        // On the web there are no threads to spawn: measure one page after another.
        #[cfg(target_arch = "wasm32")]
        let threads = 1;
        #[cfg(not(target_arch = "wasm32"))]
        let threads = threads.max(1).min(self.pages.len().max(1));
        let mut done: Vec<Prepared> = Vec::with_capacity(self.pages.len());
        if threads == 1 || self.pages.len() <= 1 {
            for input in &self.pages {
                done.push(prepare_page(input, self.min_angle));
            }
        } else {
            let next = std::sync::atomic::AtomicUsize::new(0);
            let slots: Vec<std::sync::Mutex<Option<Prepared>>> = (0..self.pages.len()).map(|_| std::sync::Mutex::new(None)).collect();
            std::thread::scope(|scope| {
                for _ in 0..threads {
                    scope.spawn(|| {
                        loop {
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some(input) = self.pages.get(i) else { return };
                            let prepared = prepare_page(input, self.min_angle);
                            *slots[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(prepared);
                        }
                    });
                }
            });
            for (input, slot) in self.pages.iter().zip(slots) {
                done.push(slot.into_inner().unwrap_or_else(|e| e.into_inner()).unwrap_or(Prepared {
                    page: input.page,
                    outcome: Deskewed::Unmeasured,
                    error: Some("the page was not prepared".into()),
                }));
            }
        }
        done.sort_by_key(|p| p.page);
        done
    }
}

/// How a page is read to measure it: comments are left out, so a markup's ink does not vote on
/// the skew of the text beneath it. Anything else about the render is the default.
fn deskew_render_config(password: &Option<std::sync::Arc<str>>) -> RenderConfig {
    RenderConfig { password: password.clone(), hide_comments: true, ..Default::default() }
}

/// Measure one page: how far it is turned, or why it cannot be judged. Touches nothing, so two
/// threads can run this on different pages of the same document.
fn prepare_page(input: &PageInputs, min_angle: f64) -> Prepared {
    let mut r = pdfcraft_render::PageRenderer::new(input.bytes.clone(), deskew_render_config(&input.password));
    let shot = r.render(RenderRequest { page: input.page, scale: input.scale, ..Default::default() });
    if let Some(e) = shot.error {
        return Prepared { page: input.page, outcome: Deskewed::Unmeasured, error: Some(format!("the page could not be rendered: {e}")) };
    }
    if shot.warnings.iter().any(|w| matches!(w, pdfcraft_render::RenderWarning::ContentTruncated)) {
        // Part of the page was left out of the raster, so the picture shows less than the page:
        // measuring it would measure an incomplete page, so it is left alone and says why.
        return Prepared {
            page: input.page,
            outcome: Deskewed::Unmeasured,
            error: Some("the page did not render completely, so it cannot be measured".into()),
        };
    }
    let image = match pdfcraft_ocr::OcrImage::new(shot.width, shot.height, shot.rgba.to_vec()) {
        Ok(image) => image,
        Err(e) => {
            return Prepared {
                page: input.page,
                outcome: Deskewed::Unmeasured,
                error: Some(format!("the page could not be read as a picture: {e}")),
            };
        }
    };
    let angle = match measure(&image) {
        Some(angle) if angle.abs() >= min_angle && angle.abs() <= MAX_ANGLE => angle,
        other => {
            // Nothing to act on. A hint of a real tilt without the confidence to act on it is
            // worth the user's eye; anything else is straight as far as this can tell.
            let hint = other.is_none() && hint_of_tilt(&image).is_some_and(|a| a.abs() >= 1.0);
            return Prepared { page: input.page, outcome: if hint { Deskewed::Unmeasured } else { Deskewed::AlreadyStraight }, error: None };
        }
    };
    // Check the correction before asking for it: a real one leaves less than 60% of the skew
    // behind, so a misread page is dropped rather than made worse.
    let (rotated, _) = pdfcraft_ocr::preprocess::deskew_rotate(&image, angle);
    if let Some(left) = measure(&rotated)
        && left.abs() > angle.abs() * 0.6
    {
        return Prepared { page: input.page, outcome: Deskewed::Unmeasured, error: None };
    }
    Prepared { page: input.page, outcome: Deskewed::Straightened(angle), error: None }
}

/// The angle an estimator would act on if it were sure, for a page it cannot judge.
fn hint_of_tilt(image: &pdfcraft_ocr::OcrImage) -> Option<f64> {
    let text = pdfcraft_ocr::preprocess::estimate_skew_detail(image).map(|s| s.angle);
    let edges = estimate_skew_by_edges(image.rgba(), image.width(), image.height()).map(|(a, _)| a);
    hint_of(text, edges)
}

/// The stronger hint of the two: a flat text angle (the estimator answers 0 when it has nothing
/// to go on) must not hide a rule that is visibly turned.
fn hint_of(text: Option<f64>, edges: Option<f64>) -> Option<f64> {
    match (text, edges) {
        (Some(t), Some(e)) if t.abs() >= e.abs() => Some(t),
        (_, Some(e)) => Some(e),
        (t, None) => t,
    }
}

impl Session {
    /// Gather what the deskew pass needs for `pages`, without changing the document. Plain data,
    /// so the measuring can happen on another thread.
    ///
    /// Every page is measured, including the ones that carry searchable text: what it draws is
    /// placed by a matrix, so the invisible text of an OCR layer turns with the scan and stays
    /// searchable.
    pub fn deskew_inputs(&self, id: DocId, pages: &[usize], min_angle: f64) -> Result<DeskewInputs, EditError> {
        let doc = self.get(id).ok_or(EditError::NoDocument)?;
        if let Some(why) = &doc.read_only_reason {
            return Err(EditError::ReadOnly(why.clone()));
        }
        let password: Option<Arc<str>> = doc.password.as_deref().map(Arc::from);
        let mut inputs = Vec::with_capacity(pages.len());
        for &page in pages {
            let info = doc.info.pages.get(page).ok_or_else(|| EditError::Invalid(format!("there is no page {}", page.saturating_add(1))))?;
            let native = doc
                .page_images(page)
                .iter()
                .filter(|i| i.width > 1 && i.height > 1)
                .map(|i| {
                    let m = i.matrix;
                    let (w, h) = (m[0].hypot(m[1]), m[2].hypot(m[3]));
                    (i.width as f64 / w.max(1e-6)).max(i.height as f64 / h.max(1e-6)) as f32
                })
                .filter(|s| s.is_finite())
                .reduce(f32::max);
            let area = (info.width.max(1.0) as f64) * (info.height.max(1.0) as f64);
            let cap = (MAX_PIXELS / area).sqrt() as f32;
            let scale = native.unwrap_or(DEFAULT_SCALE).clamp(1.0, MAX_SCALE).min(cap).max(0.01);
            inputs.push(PageInputs { page, bytes: doc.bytes.clone(), password: password.clone(), scale });
        }
        Ok(DeskewInputs { pages: inputs, min_angle })
    }

    /// Measure and rotate `pages` without touching the document; see [`Session::deskew_inputs`].
    pub fn prepare_deskew(&self, id: DocId, pages: &[usize], min_angle: f64, threads: usize) -> Result<Vec<Prepared>, EditError> {
        Ok(self.deskew_inputs(id, pages, min_angle)?.prepare(threads))
    }

    /// Put one measured page back: its content is placed by the angle the measurement found,
    /// about the page's centre. On its own it is one undoable step; inside an undo group opened
    /// with [`Session::begin_undo_group`] (as a run that applies pages one at a time does) it
    /// shares that group's step.
    pub fn apply_prepared(&mut self, id: DocId, prepared: Prepared) -> Result<Deskewed, EditError> {
        let Deskewed::Straightened(angle) = prepared.outcome else { return Ok(prepared.outcome) };
        // The matrix is a `cm` in user space, so the page turns about the centre of its crop box
        // there; the displayed width and height are after `/Rotate` and `/UserUnit` and would put
        // the centre somewhere else.
        let (cx, cy) = {
            let page = self
                .get(id)
                .and_then(|d| d.info.pages.get(prepared.page))
                .ok_or_else(|| EditError::Invalid(format!("there is no page {}", prepared.page.saturating_add(1))))?;
            let [x0, y0, x1, y1] = page.crop.map(f64::from);
            ((x0 + x1) / 2.0, (y0 + y1) / 2.0)
        };
        let transform = turn_about(angle, cx, cy);
        let turn = Edit::TransformPageContent { page: prepared.page, transform };
        self.apply_grouped(id, Edit::Batch { label: "Deskew page".into(), edits: vec![turn] })?;
        Ok(prepared.outcome)
    }

    /// Straighten `pages`: measure them all first, then put them back one by one. The whole run
    /// is one undo step, even when an error stops it after some pages were already applied.
    pub fn deskew_pages(
        &mut self,
        id: DocId,
        pages: &[usize],
        min_angle: f64,
        threads: usize,
    ) -> Result<Vec<(usize, Deskewed, Option<String>)>, EditError> {
        let prepared = self.prepare_deskew(id, pages, min_angle, threads)?;
        self.begin_undo_group(id);
        let result = (|| {
            let mut out = Vec::with_capacity(prepared.len());
            for page in prepared {
                let index = page.page;
                let error = page.error.clone();
                let outcome = self.apply_prepared(id, page)?;
                out.push((index, outcome, error));
            }
            Ok(out)
        })();
        // Close the group whether the run finished or stopped at an error: pages applied before
        // it stay undoable together as the one step they made.
        self.end_undo_group(id);
        result
    }

    /// Straighten page `page` (0-based) of document `id`: find the skew of its text lines and
    /// place what the page draws by it about the centre. The page keeps its size and its pixels.
    /// Skew under `min_angle` degrees leaves the page untouched.
    pub fn deskew_page(&mut self, id: DocId, page: usize, min_angle: f64) -> Result<Deskewed, EditError> {
        Ok(self.deskew_page_report(id, page, min_angle)?.0)
    }

    /// [`Session::deskew_page`], with the reason a page was left alone when there is one (a page
    /// that did not render completely, for instance).
    pub fn deskew_page_report(&mut self, id: DocId, page: usize, min_angle: f64) -> Result<(Deskewed, Option<String>), EditError> {
        let mut done = self.deskew_pages(id, &[page], min_angle, 1)?;
        Ok(done.pop().map_or((Deskewed::AlreadyStraight, None), |(_, d, why)| (d, why)))
    }
}

/// The matrix that turns points `degrees` about `(cx, cy)`, in PDF space: what the page draws is
/// placed by it, and the page's box is left where it was.
fn turn_about(degrees: f64, cx: f64, cy: f64) -> [f64; 6] {
    let (sin, cos) = degrees.to_radians().sin_cos();
    // A rotation about the origin, then the translation that puts `(cx, cy)` back on itself.
    [cos, sin, -sin, cos, cx - cos * cx + sin * cy, cy - sin * cx - cos * cy]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refinement_scores_the_window_around_the_coarse_angle() {
        let seen = std::cell::RefCell::new(Vec::new());
        let (angle, _) = refine_angle(1.0, 9.0, |a| {
            seen.borrow_mut().push(a);
            10.0 - (a - 1.2).abs()
        });
        let seen = seen.into_inner();
        assert_eq!(seen.len(), 11, "every offset in the window is scored once: {seen:?}");
        assert!(seen.iter().all(|a| (*a - 1.0).abs() <= 0.25 + 1e-9), "the base does not drift: {seen:?}");
        assert!((angle - 1.2).abs() < 0.06, "{angle}");
    }

    #[test]
    fn the_page_is_measured_without_its_comments() {
        let config = deskew_render_config(&None);
        assert!(config.hide_comments, "a markup's ink must not vote on the skew of the text under it");
    }

    #[test]
    fn the_two_readings_have_to_agree_when_the_text_is_unsure() {
        // A confident text reading stands on its own.
        assert_eq!(combine(TextHint::Sure(2.0), None), Some(2.0));
        assert_eq!(combine(TextHint::Sure(2.0), Some((7.0, 1.5))), Some(2.0));
        // Unsure text: the rules have to reach the same angle, and to be worth reading at all.
        assert_eq!(combine(TextHint::Unsure(1.9), Some((2.0, 1.5))), Some(2.0));
        assert_eq!(combine(TextHint::Unsure(0.0), Some((2.0, 1.5))), None);
        assert_eq!(combine(TextHint::Unsure(1.9), Some((2.0, 1.0))), None);
        assert_eq!(combine(TextHint::Unsure(1.9), None), None);
        // No text ink: a page of rules is read from its edges.
        assert_eq!(combine(TextHint::None, Some((2.0, 1.5))), Some(2.0));
        assert_eq!(combine(TextHint::None, Some((2.0, 1.0))), None);
        assert_eq!(combine(TextHint::None, None), None);
    }

    #[test]
    fn a_flat_text_angle_does_not_hide_the_rules() {
        assert_eq!(hint_of(Some(0.0), Some(2.0)), Some(2.0));
        assert_eq!(hint_of(Some(1.5), Some(0.4)), Some(1.5));
        assert_eq!(hint_of(None, Some(2.0)), Some(2.0));
        assert_eq!(hint_of(Some(0.0), None), Some(0.0));
        assert_eq!(hint_of(None, None), None);
    }
}
