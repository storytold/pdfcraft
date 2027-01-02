//! The sheet preview of the Print dialog: the laid-out sheet as `PrintSheet` rows, its pager and the page pictures it
//! asks `Thumbnails<PrintPage>` for.

use std::collections::HashMap;

use craft::print::ui::{PrintSheet, SheetPage};
use craft_ui::patterns::form_dialogs::{PagerUnit, PanePager};
use craft_ui::primitives::{Priority, TextureState, ThumbRequest, ThumbSource, Thumbnails};
use craft_ui::runtime::env::Label;
use egui::{Pos2, Rect, Vec2, pos2, vec2};
use pdfcraft_engine::print::{self, Sheet};
use pdfcraft_engine::{DocId, MarkedPage};

use super::draft::{Handling, PrintDraft};
use super::preview_rasters;
use crate::canvas::pictures::PrintPage;

fn lbl(text: impl AsRef<str>) -> Label {
    Label::from(text.as_ref().to_owned())
}

/// What the layout of this pass says, for [`build`].
#[derive(Clone, Copy)]
pub(super) struct SheetInput<'a> {
    /// The document being printed; its pictures are keyed by it.
    pub doc: DocId,
    /// The draft; `d.sheet` is already clamped to `sheets`.
    pub d: &'a PrintDraft,
    /// The document's page sizes.
    pub sizes: &'a [(f64, f64)],
    /// The pages with the room printer's marks add, when marks print; the sheets are laid out on these.
    pub marked: Option<&'a [MarkedPage]>,
    /// The document's page labels.
    pub labels: &'a [String],
    /// What the draft says to print, or why it can't.
    pub settings: &'a Result<print::Settings, String>,
    /// The laid-out sheets.
    pub sheets: &'a [Sheet],
    /// Creep within its field's range was still too much for the booklet.
    pub too_much_creep: bool,
    /// The page box the preview drew last pass, in physical pixels; `None` before it is drawn.
    pub paper_px: Option<[u32; 2]>,
}

/// The preview for the sheet `d.sheet` of `sheets`, and the pager under it.
///
/// `settings` is what the draft says to print; its error, or the creep being too much, replaces the sheet with a
/// message. Pages on the shown sheet are asked for first, the neighbours' after.
pub(super) fn build(
    input: SheetInput<'_>,
    thumbs: &Thumbnails<PrintPage>,
    source: &dyn ThumbSource<PrintPage>,
    ctx: &egui::Context,
) -> (PrintSheet, Option<PanePager>) {
    let SheetInput { doc: _, d, sizes: _, marked: _, labels: _, settings, sheets, too_much_creep, paper_px: _ } = input;
    let count = sheets.len();
    let pager =
        PanePager { shown: d.sheet + 1, count, shown_label: None, back: d.sheet > 0, next: d.sheet + 1 < count, unit: PagerUnit::Sheet, keys: None };
    let paper = vec2(d.paper_size().0 as f32, d.paper_size().1 as f32);
    let sheet = match (settings, sheets.get(d.sheet)) {
        (Err(e), _) => PrintSheet::message(paper, lbl(tl!(e.as_str())), Label::default()),
        (Ok(_), None) if too_much_creep => PrintSheet::message(
            paper,
            lbl(tl!("The creep moves the innermost sheet's pages too far for this many pages. Reduce Creep.")),
            Label::default(),
        ),
        (Ok(_), None) => PrintSheet::message(paper, lbl(tl!("No sheets")), Label::default()),
        (Ok(_), Some(shown)) => shown_sheet(input, shown, thumbs, source, ctx),
    };
    (sheet, Some(pager))
}

fn shown_sheet(
    input: SheetInput<'_>,
    shown: &Sheet,
    thumbs: &Thumbnails<PrintPage>,
    source: &dyn ThumbSource<PrintPage>,
    ctx: &egui::Context,
) -> PrintSheet {
    let SheetInput { doc, d, sizes, marked, labels, paper_px, .. } = input;
    let ppp = ctx.pixels_per_point();
    let on_sheet: Vec<usize> = shown.placed.iter().map(|p| p.page).collect();
    // The preview drew its page box in physical pixels; the rasters are sized from it in points.
    let pane = paper_px.map(|[w, h]| vec2(w as f32 / ppp, h as f32 / ppp));
    let rasters = preview_rasters(d, sizes, labels, ppp, ctx.input(|i| i.max_texture_side) as f32, pane);
    let mut states: HashMap<usize, TextureState> = HashMap::new();
    for (page, scale) in rasters {
        let Some(&size) = sizes.get(page) else { continue };
        let priority = if on_sheet.contains(&page) { Priority::VISIBLE } else { Priority::NEAR };
        let request = ThumbRequest::for_cell(size.0.max(size.1) as f32 * scale / ppp, ppp);
        let state = thumbs.state(ctx, source, &PrintPage { doc, page, grayscale: d.grayscale }, &request, priority);
        states.entry(page).or_insert(state);
    }

    // Sheet space runs up from the bottom-left corner; paper points run down from the top-left.
    let height = shown.size.1;
    let to_paper = |x: f64, y: f64| -> Pos2 { pos2(x as f32, (height - y) as f32) };
    let pages = shown
        .placed
        .iter()
        .filter_map(|pl| {
            let &(dw, dh) = sizes.get(pl.page)?;
            if !(dw > 0.0 && dh > 0.0) {
                return None;
            }
            let offset = marked.and_then(|m| m.get(pl.page)).map_or((0.0, 0.0), |m| m.offset);
            let ([x0, y0, x1, y1], uv) = picture_part(pl.clip, (dw, dh), offset)?;
            // The picture's top-left, top-right, bottom-right and bottom-left, turned with the placement.
            let corners = [(x0, y1), (x1, y1), (x1, y0), (x0, y0)].map(|(x, y)| {
                let (sx, sy) = pl.matrix.apply(x, y);
                to_paper(sx, sy)
            });
            let mut page = SheetPage::new(corners, (pl.page + 1).to_string());
            if let Some(texture) = states.get(&pl.page).and_then(TextureState::shown) {
                page = page.picture(texture.id, uv);
            }
            Some(page)
        })
        .collect();

    let paper = Vec2::new(shown.size.0 as f32, shown.size.1 as f32);
    let (w, h) = shown.size;
    let readout = lbl(d.units.size(w, h));
    let borders = shown.borders.iter().map(|b| Rect::from_two_pos(to_paper(b[0], b[1]), to_paper(b[2], b[3]))).collect();
    let cuts = shown.lines.iter().map(|l| [to_paper(l[0], l[1]), to_paper(l[2], l[3])]).collect();
    let mut notes = Vec::new();
    if marked.is_some() {
        notes.push(lbl(tl!("Printer's marks add room around each page. The marks themselves are not drawn in this preview.")));
        if shown.placed.iter().any(|p| runs_off_paper(p.matrix.bbox(p.clip), shown.size)) {
            notes.push(lbl(tl!(
                "The page with its marks is larger than this paper, so marks near its edges may be cut off. Choose Fit, Shrink or a larger paper."
            )));
        }
    }
    if d.handling == Handling::Size
        && let Some(p) = shown.placed.first()
    {
        let scale = p.matrix.0[0].hypot(p.matrix.0[1]) * 100.0;
        notes.push(lbl(crate::i18n::fmt(tl!("PDF scale: {scale}%"), &[("scale", &format!("{scale:.2}"))])));
        notes.push(lbl(tl!("Printer paper and scaling may differ. Check driver settings.")));
        if (scale - 100.0).abs() > 0.01 {
            notes.push(lbl(tl!("Drawing scale changes. Use Actual size for full-scale plans.")));
        }
    }
    PrintSheet::pages(paper, pages, readout).borders(borders).cuts(cuts).notes(notes)
}

/// Whether a placed page, `[x0, y0, x1, y1]` on the sheet, reaches past paper of `size`. The slack
/// covers paper sizes that differ from the page by rounding (A4 is 595.28 or 595.32 points wide).
fn runs_off_paper([x0, y0, x1, y1]: [f64; 4], (w, h): (f64, f64)) -> bool {
    const SLACK: f64 = 0.25;
    x0 < -SLACK || y0 < -SLACK || x1 > w + SLACK || y1 > h + SLACK
}

/// The part of a laid-out page its picture covers, and that part's place in the picture. `clip` is what of the page
/// prints, on the page as laid out; the picture is of a page of `size` whose bottom-left corner is at `offset` there
/// (the room printer's marks add is around it). `None` when none of the picture prints.
fn picture_part(clip: [f64; 4], size: (f64, f64), offset: (f64, f64)) -> Option<([f64; 4], Rect)> {
    let ((w, h), (ox, oy)) = (size, offset);
    let [x0, y0, x1, y1] = [clip[0].max(ox), clip[1].max(oy), clip[2].min(ox + w), clip[3].min(oy + h)];
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    // Texture y runs down from the page top.
    let at = |x: f64, y: f64| pos2(((x - ox) / w) as f32, (1.0 - (y - oy) / h) as f32);
    Some(([x0, y0, x1, y1], Rect::from_min_max(at(x0, y1), at(x1, y0))))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Marks that add room on the right and top only leave the page where it was.
    #[test]
    fn the_picture_sits_where_the_page_is_in_the_room_the_marks_add() {
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        let marked = [0.0, 0.0, 648.0, 828.0];
        assert_eq!(picture_part(marked, (612.0, 792.0), (0.0, 0.0)), Some(([0.0, 0.0, 612.0, 792.0], whole)));
        assert_eq!(picture_part(marked, (612.0, 792.0), (36.0, 0.0)), Some(([36.0, 0.0, 648.0, 792.0], whole)));
        // Half of the page's width prints.
        let half = Rect::from_min_max(pos2(0.0, 0.0), pos2(0.5, 1.0));
        assert_eq!(picture_part([0.0, 0.0, 342.0, 828.0], (612.0, 792.0), (36.0, 0.0)), Some(([36.0, 0.0, 342.0, 792.0], half)));
        assert_eq!(picture_part([0.0, 0.0, 30.0, 828.0], (612.0, 792.0), (36.0, 0.0)), None, "only the room prints");
    }

    #[test]
    fn a_page_past_any_edge_runs_off_the_paper() {
        let letter = (612.0, 792.0);
        assert!(!runs_off_paper([0.0, 0.0, 612.0, 792.0], letter));
        assert!(!runs_off_paper([-0.2, 0.0, 612.2, 792.0], letter), "rounding");
        for off in [[-1.0, 0.0, 600.0, 700.0], [0.0, -1.0, 600.0, 700.0], [0.0, 0.0, 613.0, 700.0], [0.0, 0.0, 600.0, 793.0]] {
            assert!(runs_off_paper(off, letter), "{off:?}");
        }
    }
}
