//! A picture of where an in-document link goes, shown while the pointer rests on the link: the destination page drawn
//! from the destination down, at the zoom the pages are read at, so a cited reference, equation or figure reads at the
//! size of the text around the link. The picture is the page alone: no frame, title or progress mark. It appears
//! once it is drawn, one texture pixel to one screen pixel, and stays where it opened while the pointer rests on the
//! same link.

use craft::host::queue::Priority;
use craft::ui::primitives::textures::{TextureState, ThumbRequest, ThumbnailOptions, Thumbnails};
use craft::ui::style::StyleCx;
use egui::{Pos2, Rect, pos2, vec2};
use pdfcraft_engine::{DocId, Session};
use pdfcraft_render::{DestView, DocInfo, LinkTarget, PageInfo};

use super::DocView;
use super::pictures::DocPages;

/// The most of the visible page area's height the preview takes.
const MAX_HEIGHT_SHARE: f32 = 0.38;
/// The most of the visible page area's width the preview takes.
const MAX_WIDTH_SHARE: f32 = 0.92;
/// How far above the destination the picture begins, in page points: a line of context above a reference or an
/// equation whose destination sits on its first line.
const LEAD_POINTS: f32 = 12.0;
/// The gap between the pointer and the preview, in screen points.
const GAP: f32 = 18.0;

/// Where the preview of one link opened: kept while the pointer rests on that link, so the picture does not follow it.
#[derive(Clone, Copy, PartialEq)]
struct Opened {
    link: (usize, usize),
    pointer: Pos2,
}

/// The anchor of view `view`'s preview: one per view, so the other pane of split view or Compare, drawn in the same
/// frame without a hovered link, leaves it alone.
fn opened_id(view: u64) -> egui::Id {
    egui::Id::unique(("pdfcraft-link-preview-opened", view))
}

/// The point where view `view`'s preview of `link` opened: the pointer's place when the pointer came to that link.
fn anchor(ctx: &egui::Context, view: u64, link: (usize, usize), pointer: Pos2) -> Pos2 {
    ctx.data_mut(|d| {
        let slot = d.get_temp_mut_or_insert_with(opened_id(view), || Opened { link, pointer });
        if slot.link != link {
            *slot = Opened { link, pointer };
        }
        slot.pointer
    })
}

/// No link of view `view` is under the pointer: its next preview opens where the pointer is then.
fn forget(ctx: &egui::Context, view: u64) {
    ctx.data_mut(|d| d.remove::<Opened>(opened_id(view)));
}

/// The page's size in points as the view shows it: the view's quarter turns swap its sides.
fn displayed(page: &PageInfo, rotation: u16) -> (f32, f32) {
    if rotation % 180 == 90 { (page.height, page.width) } else { (page.width, page.height) }
}

/// `dest` with a null `/XYZ` coordinate taken from `corner`, the user-space point at the window's top-left now, as
/// following the link does (`DocView::go_to_dest`): the preview shows the place the click reaches.
fn resolved(dest: DestView, corner: Option<[f32; 2]>) -> DestView {
    match (dest, corner) {
        (DestView::Xyz { left, top, zoom }, Some([x, y])) if left.is_none() || top.is_none() => {
            DestView::Xyz { left: left.or(Some(x)), top: top.or(Some(y)), zoom }
        }
        (dest, _) => dest,
    }
}

/// The part of the destination page the preview shows, in fractions of the page as the view turned by `rotation`
/// displays it (y down): the full width unless the page is wider than `width` points at `zoom`, and `height` points
/// tall at `zoom`, starting just above the destination.
fn region(page: &PageInfo, dest: &DestView, rotation: u16, zoom: f32, width: f32, height: f32) -> Rect {
    let (dw, dh) = displayed(page, rotation);
    let (pw, ph) = (dw.max(1.0) * zoom, dh.max(1.0) * zoom);
    let w = (width / pw).min(1.0);
    let h = (height / ph).min(1.0);
    let fractions = |x: Option<f32>, y: Option<f32>| page.dest_fraction(x, y, rotation);
    let (left, top) = match *dest {
        DestView::Xyz { left, top, .. } => {
            let [x, y] = fractions(left, top);
            (x, y)
        }
        // Under a quarter turn the coordinate lands on the other axis, so both are kept.
        DestView::FitH { top } => {
            let [x, y] = fractions(None, top);
            (x, y)
        }
        DestView::FitR { rect } => {
            // The rectangle's corner at the top-left as displayed: under a turn either corner can be.
            let ([ax, ay], [bx, by]) = (fractions(Some(rect[0]), Some(rect[3])), fractions(Some(rect[2]), Some(rect[1])));
            let min = |a: Option<f32>, b: Option<f32>| match (a, b) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            (min(ax, bx), min(ay, by))
        }
        DestView::FitV { left } => {
            let [x, y] = fractions(left, None);
            (x, y)
        }
        DestView::Top | DestView::Fit => (None, None),
    };
    // At most a quarter of the strip, so at a high zoom the destination stays in it.
    let lead = (LEAD_POINTS * zoom / ph).min(h / 4.0);
    let y0 = top.map_or(0.0, |t| (t - lead).clamp(0.0, 1.0 - h));
    // A page wider than the preview shows from the destination's left edge, else from the page's.
    let x0 = if w < 1.0 { left.map_or(0.0, |l| l.clamp(0.0, 1.0 - w)) } else { 0.0 };
    Rect::from_min_size(pos2(x0, y0), vec2(w, h))
}

/// Where the preview of `size` stands for a pointer at `pointer`: below it, or above it when the visible page area
/// `bounds` has no room below, and inside `bounds` both ways (over the pointer when neither side has room).
fn placement(pointer: Pos2, size: egui::Vec2, bounds: Rect) -> Pos2 {
    let below = pointer.y + GAP;
    let y = if below + size.y <= bounds.bottom() || pointer.y - GAP - size.y < bounds.top() { below } else { pointer.y - GAP - size.y };
    let y = y.clamp(bounds.top(), (bounds.bottom() - size.y).max(bounds.top()));
    let x = (pointer.x - size.x / 2.0).clamp(bounds.left(), (bounds.right() - size.x).max(bounds.left()));
    pos2(x, y)
}

/// Shows the preview of the link `index` on `page` of `doc_view` when it goes to a place in this document, and returns
/// the destination page and where the preview was drawn. Nothing for links that go elsewhere (web addresses, other
/// files, scripts): their tip says where they go. `Err` names the link (page, annotation index) whose picture could
/// not be made, which shows its tip instead.
pub(crate) fn show(
    ui: &egui::Ui,
    session: &Session,
    doc: DocId,
    doc_view: &DocView,
    info: &DocInfo,
    hovered: Option<(usize, usize)>,
) -> Result<Option<(usize, Rect)>, (usize, usize)> {
    let ctx = ui.ctx();
    // Only a link to a page of this document has a preview; any other hover forgets where the last one opened, so
    // coming back to that link opens it at the pointer again.
    let found =
        hovered.and_then(|(page, index)| info.links.iter().find(|l| l.page == page && l.index == index)).and_then(|link| match &link.target {
            LinkTarget::Page(target, dest) => info.pages.get(*target).map(|page| (link, target, dest, page)),
            _ => None,
        });
    let (Some((link, target, dest, page)), Some(view), Some(pointer)) = (found, doc_view.canvas, ctx.pointer_hover_pos()) else {
        forget(ctx, doc_view.view_key());
        return Ok(None);
    };
    let rotation = doc_view.view.rotation;
    let dest = resolved(*dest, doc_view.place_at_corner(info));

    // The point where the preview of this link opened, kept while the pointer rests on it.
    let opened = anchor(ctx, doc_view.view_key(), (link.page, link.index), pointer);

    // At the zoom the pages are read at: screen points per page point.
    let zoom = view.zoom as f32;
    let bounds = view.rect.shrink(8.0);
    if !zoom.is_finite() || zoom <= 0.0 || !bounds.is_positive() {
        return Ok(None);
    }
    let ppp = ctx.pixels_per_point();
    let (dw, dh) = displayed(page, rotation);
    let width = (dw.max(1.0) * zoom).min(bounds.width() * MAX_WIDTH_SHARE);
    let height = (bounds.height() * MAX_HEIGHT_SHARE).min(dh.max(1.0) * zoom);
    let region = region(page, &dest, rotation, zoom, width, height);
    // The picture's longer side in device pixels, exactly: the region is that many pixels at the reading zoom, so the
    // texture is drawn without scaling.
    let side = (width.max(height) * ppp).round().max(1.0) as u32;
    let mut request = ThumbRequest::for_cell(width.max(height), ppp).region(region);
    request.side = side;
    // A store for each view: a picture is keyed by page, size and edit count, which a page of another document of the
    // same size can share.
    let store = Thumbnails::<usize>::in_context(ctx, ("link-preview", doc_view.view_key()), ThumbnailOptions::new().max_side(4096));
    let source = DocPages::new(session, doc).rotated(rotation).revisions(&doc_view.revisions);
    let texture = match store.state(ctx, &source, target, &request, Priority::VISIBLE) {
        TextureState::Ready(texture) => texture,
        // A picture that could not be made is not asked again: the link shows its tip instead.
        TextureState::Failed { .. } => return Err((link.page, link.index)),
        // Nothing until the picture is drawn: no frame or progress mark flashes up over the page.
        _ => return Ok(None),
    };
    let sized = texture.sized();
    let size = sized.size / ppp;
    let at = placement(opened, size, bounds);
    // On whole device pixels, so the texture's pixels meet the screen's.
    let at = pos2((at.x * ppp).round() / ppp, (at.y * ppp).round() / ppp);
    let rect = Rect::from_min_size(at, size);

    let shadow = StyleCx::with_root(ctx, |cx| {
        let e = cx.tokens.elevation.popup;
        egui::epaint::Shadow {
            offset: [e.offset[0].round() as i8, e.offset[1].round() as i8],
            blur: e.blur.round().clamp(0.0, 255.0) as u8,
            spread: e.spread.round().clamp(0.0, 255.0) as u8,
            // The theme's shadow colour at the elevation's opacity.
            color: {
                let [r, g, b, _] = cx.color(cx.tokens.color.surface.shadow).egui().to_srgba_unmultiplied();
                egui::Color32::from_rgba_unmultiplied(r, g, b, (e.alpha.clamp(0.0, 1.0) * 255.0).round() as u8)
            },
        }
    });
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("pdfcraft-link-preview")));
    painter.add(shadow.as_shape(rect, egui::CornerRadius::ZERO));
    painter.image(sized.id, rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), egui::Color32::WHITE);
    Ok(Some((*target, rect)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn letter() -> PageInfo {
        PageInfo { width: 612.0, height: 792.0, label: "1".into(), crop: [0.0, 0.0, 612.0, 792.0], rotation: 0 }
    }

    /// The strip must begin just above the destination, or a cited reference shows the lines before it instead.
    #[test]
    fn the_strip_starts_just_above_the_destination() {
        let page = letter();
        let dest = DestView::Xyz { left: None, top: Some(400.0), zoom: None };
        let r = region(&page, &dest, 0, 1.5, 600.0, 300.0);
        let dest_y = (792.0 - 400.0) / 792.0;
        assert!(r.min.y < dest_y && dest_y < r.max.y, "{r:?} holds the destination");
        assert!(dest_y - r.min.y < 0.05, "{r:?} starts close above the destination");
    }

    /// A destination near the bottom keeps the strip on the page rather than past its edge.
    #[test]
    fn a_destination_near_the_foot_stays_on_the_page() {
        let page = letter();
        let dest = DestView::Xyz { left: None, top: Some(10.0), zoom: None };
        let r = region(&page, &dest, 0, 1.5, 600.0, 300.0);
        assert!(r.max.y <= 1.0 && r.min.y >= 0.0, "{r:?} inside the page");
    }

    /// With no room below the pointer the preview opens above it, inside the visible area.
    #[test]
    fn the_preview_opens_above_when_there_is_no_room_below() {
        let bounds = Rect::from_min_max(pos2(0.0, 0.0), pos2(1000.0, 800.0));
        let size = vec2(500.0, 300.0);
        let low = placement(pos2(500.0, 700.0), size, bounds);
        assert!(low.y + size.y <= 700.0, "{low:?} above the pointer");
        let high = placement(pos2(500.0, 100.0), size, bounds);
        assert!(high.y >= 100.0, "{high:?} below the pointer");
        assert!(high.x >= bounds.left() && high.x + size.x <= bounds.right(), "{high:?} inside across");
    }

    /// When neither side of the pointer has room, the preview still stays inside the visible area.
    #[test]
    fn the_preview_stays_inside_when_neither_side_has_room() {
        let bounds = Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 100.0));
        let size = vec2(200.0, 38.0);
        let at = placement(pos2(200.0, 50.0), size, bounds);
        assert!(at.y >= bounds.top() && at.y + size.y <= bounds.bottom(), "{at:?} inside down");
    }

    /// In a view turned a quarter, the strip is measured across the turned page: a destination at user x 200 is a third
    /// of the way down the page as displayed.
    #[test]
    fn a_turned_view_finds_the_destination_on_the_turned_page() {
        let page = letter();
        let dest = DestView::Xyz { left: Some(200.0), top: Some(400.0), zoom: None };
        let r = region(&page, &dest, 90, 1.5, 600.0, 300.0);
        // Turned a quarter clockwise, the page's left-to-right runs top to bottom: x 200 is 200/612 of the way down.
        let down = 200.0 / 612.0;
        assert!(r.min.y <= down && down < r.max.y, "{r:?} holds the destination at {down}");
        assert!(down - r.min.y < 0.05, "{r:?} starts close above it");
    }

    /// Under a quarter turn a `/FitH` top lands across the turned page and a `/FitV` left down it; neither is lost.
    #[test]
    fn turned_fit_destinations_keep_their_coordinate() {
        let page = letter();
        // Turned 90°, user y 400 is (792 - 400) / 792 from the displayed right, and the page is 792 wide, wider than
        // the strip: the strip starts across at that coordinate.
        let fit_h = region(&page, &DestView::FitH { top: Some(400.0) }, 90, 1.5, 600.0, 300.0);
        assert!(fit_h.min.x > 0.4, "{fit_h:?} starts across at the /FitH top");
        // User x 200 is 200 / 612 down the turned page.
        let fit_v = region(&page, &DestView::FitV { left: Some(200.0) }, 90, 1.5, 600.0, 300.0);
        let down = 200.0 / 612.0;
        assert!(fit_v.min.y <= down && down < fit_v.max.y && down - fit_v.min.y < 0.05, "{fit_v:?} starts just above the /FitV left");
    }

    /// At a high zoom the lead above the destination is capped, so the strip still holds the destination.
    #[test]
    fn a_high_zoom_strip_still_holds_the_destination() {
        let page = letter();
        let dest = DestView::Xyz { left: None, top: Some(400.0), zoom: None };
        // 32x with an 800-point visible area: a strip 304 points tall, where a 12-point lead would be 384.
        let r = region(&page, &dest, 0, 32.0, 600.0, 304.0);
        let dest_y = (792.0 - 400.0) / 792.0;
        assert!(r.min.y < dest_y && dest_y < r.max.y, "{r:?} holds the destination");
    }

    /// Each view keeps its own anchor: the other pane, drawn without a hovered link, does not reset it.
    #[test]
    fn another_view_leaves_the_anchor_alone() {
        let ctx = egui::Context::default();
        let first = anchor(&ctx, 1, (0, 3), pos2(10.0, 20.0));
        forget(&ctx, 2);
        assert_eq!(anchor(&ctx, 1, (0, 3), pos2(90.0, 90.0)), first, "the preview stays where it opened");
        assert_eq!(anchor(&ctx, 1, (0, 4), pos2(90.0, 90.0)), pos2(90.0, 90.0), "another link opens afresh");
        forget(&ctx, 1);
        assert_eq!(anchor(&ctx, 1, (0, 3), pos2(50.0, 50.0)), pos2(50.0, 50.0), "after leaving the link, afresh");
    }

    /// A null `/XYZ` top keeps the reader's place, so the strip starts there, not at the page's top.
    #[test]
    fn a_null_top_starts_where_following_the_link_scrolls() {
        let page = letter();
        let dest = resolved(DestView::Xyz { left: None, top: None, zoom: None }, Some([0.0, 300.0]));
        let r = region(&page, &dest, 0, 1.5, 600.0, 300.0);
        let kept = (792.0 - 300.0) / 792.0;
        assert!(r.min.y < kept && kept < r.max.y, "{r:?} holds the kept place");
        assert!(r.min.y > 0.5, "{r:?} is not the page's top");
    }
}
