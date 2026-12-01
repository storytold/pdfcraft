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

use super::pictures::{DocPages, PageRevisions};
use craft::behavior::CanvasView;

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

fn opened_id() -> egui::Id {
    egui::Id::unique("pdfcraft-link-preview-opened")
}

/// The part of the destination page the preview shows, in fractions of the displayed page (y down): the full width
/// unless the page is wider than `width` points at `zoom`, and `height` points tall at `zoom`, starting just above the
/// destination.
fn region(page: &PageInfo, dest: &DestView, zoom: f32, width: f32, height: f32) -> Rect {
    let (pw, ph) = (page.width.max(1.0) * zoom, page.height.max(1.0) * zoom);
    let w = (width / pw).min(1.0);
    let h = (height / ph).min(1.0);
    let (left, top) = match *dest {
        DestView::Xyz { left, top, .. } => {
            let [x, y] = page.dest_fraction(left, top, 0);
            (x, y)
        }
        DestView::FitH { top } => (None, page.dest_fraction(None, top, 0)[1]),
        DestView::FitR { rect } => {
            let [x, y] = page.dest_fraction(Some(rect[0]), Some(rect[3]), 0);
            (x, y)
        }
        DestView::FitV { left } => (page.dest_fraction(left, None, 0)[0], None),
        DestView::Top | DestView::Fit => (None, None),
    };
    let lead = LEAD_POINTS * zoom / ph;
    let y0 = top.map_or(0.0, |t| (t - lead).clamp(0.0, 1.0 - h));
    // A page wider than the preview shows from the destination's left edge, else from the page's.
    let x0 = if w < 1.0 { left.map_or(0.0, |l| l.clamp(0.0, 1.0 - w)) } else { 0.0 };
    Rect::from_min_size(pos2(x0, y0), vec2(w, h))
}

/// Where the preview of `size` stands for a pointer at `pointer`: below it, or above it when the visible page area
/// `bounds` has no room below, and inside `bounds` across.
fn placement(pointer: Pos2, size: egui::Vec2, bounds: Rect) -> Pos2 {
    let below = pointer.y + GAP;
    let y = if below + size.y <= bounds.bottom() || pointer.y - GAP - size.y < bounds.top() { below } else { pointer.y - GAP - size.y };
    let x = (pointer.x - size.x / 2.0).clamp(bounds.left(), (bounds.right() - size.x).max(bounds.left()));
    pos2(x, y)
}

/// Shows the preview of the link `index` on `page` when it goes to a place in this document. Nothing for links that go
/// elsewhere (web addresses, other files, scripts): their tip says where they go.
pub(crate) fn show(
    ui: &egui::Ui,
    session: &Session,
    doc: DocId,
    revisions: &PageRevisions,
    info: &DocInfo,
    canvas: Option<CanvasView>,
    hovered: Option<(usize, usize)>,
) {
    let ctx = ui.ctx();
    let link = hovered.and_then(|(page, index)| info.links.iter().find(|l| l.page == page && l.index == index));
    let (Some(link), Some(view), Some(pointer)) = (link, canvas, ctx.pointer_hover_pos()) else {
        ctx.data_mut(|d| d.remove::<Opened>(opened_id()));
        return;
    };
    let LinkTarget::Page(target, dest) = &link.target else { return };
    let Some(page) = info.pages.get(*target) else { return };

    // The point where the preview of this link opened, kept while the pointer rests on it.
    let key = (link.page, link.index);
    let opened = ctx.data_mut(|d| {
        let slot = d.get_temp_mut_or_insert_with(opened_id(), || Opened { link: key, pointer });
        if slot.link != key {
            *slot = Opened { link: key, pointer };
        }
        *slot
    });

    // At the zoom the pages are read at: screen points per page point.
    let zoom = view.zoom as f32;
    let bounds = view.rect.shrink(8.0);
    if !zoom.is_finite() || zoom <= 0.0 || !bounds.is_positive() {
        return;
    }
    let ppp = ctx.pixels_per_point();
    let width = (page.width.max(1.0) * zoom).min(bounds.width() * MAX_WIDTH_SHARE);
    let height = (bounds.height() * MAX_HEIGHT_SHARE).min(page.height.max(1.0) * zoom);
    let region = region(page, dest, zoom, width, height);
    // The picture's longer side in device pixels, exactly: the region is that many pixels at the reading zoom, so the
    // texture is drawn without scaling.
    let side = (width.max(height) * ppp).round().max(1.0) as u32;
    let mut request = ThumbRequest::for_cell(width.max(height), ppp).region(region);
    request.side = side;
    let store = Thumbnails::<usize>::in_context(ctx, "link-preview", ThumbnailOptions::new().max_side(4096));
    let source = DocPages::new(session, doc).revisions(revisions);
    let texture = match store.state(ctx, &source, target, &request, Priority::VISIBLE) {
        TextureState::Ready(texture) => texture,
        // Nothing until the picture is drawn: no frame or progress mark flashes up over the page.
        _ => return,
    };
    let sized = texture.sized();
    let size = sized.size / ppp;
    let at = placement(opened.pointer, size, bounds);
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
        let r = region(&page, &dest, 1.5, 600.0, 300.0);
        let dest_y = (792.0 - 400.0) / 792.0;
        assert!(r.min.y < dest_y && dest_y < r.max.y, "{r:?} holds the destination");
        assert!(dest_y - r.min.y < 0.05, "{r:?} starts close above the destination");
    }

    /// A destination near the bottom keeps the strip on the page rather than past its edge.
    #[test]
    fn a_destination_near_the_foot_stays_on_the_page() {
        let page = letter();
        let dest = DestView::Xyz { left: None, top: Some(10.0), zoom: None };
        let r = region(&page, &dest, 1.5, 600.0, 300.0);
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
}
