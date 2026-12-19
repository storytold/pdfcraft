//! A comment while it is moved, resized or reshaped, and until its page is drawn again after the
//! change (#9534): the page under where it was, rendered without it, laid over the page's own
//! raster, which still shows the comment there. The comment then shows once, where it goes: from
//! its own layer while it is moved or resized (`SignatureDrag::paint_move`), and by the comments
//! overlay while it is reshaped. Only the comment's box is rendered, so a page that takes seconds to
//! draw isn't drawn again for it; the box is rendered as soon as the comment is selected, so it is
//! usually in before a drag starts.

use craft::pages::ui::{PageRevision, PlacedPage};
use craft::review::{AnnotationEdit, AnnotationId};
use craft::ui::primitives::Draw;
use craft::ui::primitives::textures::{CachedTexture, Revision, TextureState, TextureStore, TextureStoreOptions, fit_rect};
use egui::Rect;
use pdfcraft_engine::{Document, Edit};
use pdfcraft_render::{RenderPool, RenderRequest, RenderWarning, device_pixels};

use super::PageXform;
use super::signature_drag::{SignatureDrag, stamp_tile};
use crate::comments::{CommentView, id_of, key_of};

/// A comment by the document's edit generation, its page and its index on that page.
type CoverKey = (u64, usize, usize);

/// The store of the covers' pictures.
fn cover_store(ctx: &egui::Context) -> TextureStore<CoverKey> {
    TextureStore::in_context(ctx, "comment-cover", TextureStoreOptions::frames())
}

/// How the comment is changed, which says what draws it where it goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    /// Moved or resized: its own layer is drawn where it goes, stretched to a resized box.
    Move,
    /// Reshaped (a line's end, a polygon's corner): the comments overlay draws it as it is going to be.
    Shape,
}

/// The page under a comment's box, as one tile of a raster of the whole page.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Tile {
    request: RenderRequest,
    /// The tile's edges as parts of the raster it is cut from: left, top, right, bottom.
    norm: [f32; 4],
}

#[derive(Default)]
pub(crate) struct CommentCover {
    /// The comment the cover is for.
    key: Option<CoverKey>,
    /// Its box where it was (user space, as it is drawn): what the cover covers, also once the
    /// change is applied and the document has it elsewhere.
    from: Option<[f32; 4]>,
    /// The page without the comment, rendered by tiles; `None` when the comment can't be left out.
    renderer: Option<RenderPool>,
    asked: Option<Tile>,
    /// The tile rendered, ready to lay over the page.
    pixels: Option<(CachedTexture, Tile)>,
    /// What the comment's change is, while it is dragged, released or applied and not yet drawn.
    change: Option<Change>,
    /// The change was applied: the cover stays until the page's raster is of this edit.
    settling: bool,
    /// The tile couldn't be rendered whole: the comment isn't covered.
    failed: bool,
    /// The cover is laid over the page in this pass: the page, and the screen rectangle its raster fills.
    shown: Option<(usize, Rect)>,
    /// Pictures of covers dropped where no context was at hand, freed by the next pass.
    retired: Vec<CoverKey>,
}

/// What the cover needs to know about the page view in one pass.
pub(crate) struct CoverCx<'a> {
    pub doc: &'a Document,
    pub comments: &'a CommentView,
    pub pending: Option<&'a Edit>,
    pub drag: &'a SignatureDrag,
    pub pages: &'a [PlacedPage],
    /// The page's revision as it is now: a raster of it has every applied edit.
    pub revision: &'a dyn Fn(usize) -> PageRevision,
    /// Comments are shown (View ▸ Hide all comments is off).
    pub shown: bool,
    /// The comment under the pointer, whose tile is rendered ahead of a press when none is selected.
    pub hovered: Option<(usize, usize)>,
}

impl CommentCover {
    /// Before the page's overlays are painted: which comment is covered, its tile rendered, and
    /// whether the cover is laid over its page in this pass.
    pub fn prepare(&mut self, ctx: &egui::Context, cx: &CoverCx<'_>) {
        self.forget_retired(ctx);
        self.shown = None;
        let generation = cx.doc.edit_generation();
        let drawn = |page: usize, index: usize| cx.drag.contains(page, index);
        let live = match cx.comments.tool.in_flight() {
            Some(AnnotationEdit::Move { ids, .. }) => ids.first().map(|id| (key_of(*id), Change::Move)),
            Some(AnnotationEdit::Resize { id, .. }) => Some((key_of(id), Change::Move)),
            Some(AnnotationEdit::Reshape { id, .. }) => Some((key_of(id), Change::Shape)),
            _ => None,
        };
        let released = match cx.pending {
            Some(Edit::MoveAnnotation { page, index, .. } | Edit::ResizeAnnotation { page, index, .. }) => Some(((*page, *index), Change::Move)),
            Some(Edit::ReshapeAnnotation { page, index, .. }) => Some(((*page, *index), Change::Shape)),
            _ => None,
        };
        // A stamp with layers of its own is drawn over the page without it already.
        let changing = live.or(released).filter(|((page, index), _)| cx.shown && !drawn(*page, *index));
        if self.settling {
            // Until the page's raster has the change: another change of the same comment meanwhile
            // goes on over the same cover, since that raster still has the comment where it was.
            let settled = self.key.is_none_or(|(g, page, _)| {
                g != generation
                    || !cx.shown
                    || cx
                        .pages
                        .iter()
                        .any(|p| p.page == page && matches!(p.picture, TextureState::Ready(_)) && p.picture_revision == Some((cx.revision)(page)))
            });
            if settled {
                self.reset();
            } else if let Some((_, change)) = changing.filter(|(at, _)| self.key.is_some_and(|(_, p, i)| (p, i) == *at)) {
                self.change = Some(change);
            }
        }
        if !self.settling {
            let usable = |(page, index): &(usize, usize)| {
                cx.shown && !drawn(*page, *index) && cx.doc.info.annotations.iter().any(|a| (a.page, a.index) == (*page, *index) && !a.locked)
            };
            // The one changed; else the selected one; else the one under the pointer, or the one
            // that last was, so its tile is ready when it is pressed.
            let kept = self.key.filter(|(g, ..)| *g == generation).map(|(_, page, index)| (page, index));
            let target = changing
                .map(|(key, _)| key)
                .filter(usable)
                .or_else(|| cx.comments.primary().filter(usable))
                .or_else(|| cx.hovered.filter(usable))
                .or_else(|| kept.filter(usable));
            let key = target.map(|(page, index)| (generation, page, index));
            if self.key != key {
                self.reset();
                self.key = key;
                if let Some((_, page, index)) = key
                    && let (Some(p), Some(a)) =
                        (cx.doc.info.pages.get(page), cx.doc.info.annotations.iter().find(|a| (a.page, a.index) == (page, index)))
                {
                    self.from = Some(a.shown_rect(p.rotation));
                    self.renderer = cx.doc.page_without_comment(page, index);
                }
            }
            self.change = changing.filter(|(at, _)| Some(*at) == target).map(|(_, change)| change);
        }
        // Rendered ahead of a change, and still asked for after release when it wasn't in by then.
        if !self.settling || self.pixels.is_none() {
            self.render(ctx, cx);
        }
        let (Some((_, page, index)), Some(change)) = (self.key, self.change) else { return };
        // Moved or resized: only while its own layer is drawn where it goes, or it would not show at all.
        if change == Change::Move && !cx.drag.moves_with_layer(page, index) {
            return;
        }
        // Laid where the page's picture is drawn now (the tile in hand may be of another zoom, until the next is in).
        if self.pixels.is_some()
            && let (Some(placed), Some(p), Some(from)) = (cx.pages.iter().find(|p| p.page == page), cx.doc.info.pages.get(page), self.from)
            && let Some((_, laid)) = tile_for(ctx, p, from, placed)
        {
            self.shown = Some((page, laid));
        }
    }

    /// Ask for the tile that fits the page as it is now drawn, and take it in when it is rendered.
    fn render(&mut self, ctx: &egui::Context, cx: &CoverCx<'_>) {
        let (Some(key @ (_, page, _)), Some(renderer)) = (self.key, self.renderer.as_ref()) else { return };
        let (Some(placed), Some(p), Some(from)) = (cx.pages.iter().find(|p| p.page == page), cx.doc.info.pages.get(page), self.from) else { return };
        let Some((tile, _)) = tile_for(ctx, p, from, placed) else {
            self.failed = true;
            return;
        };
        if self.asked != Some(tile) {
            self.asked = Some(tile);
            renderer.set_queue(vec![tile.request]);
        }
        if self.pixels.is_some_and(|(_, had)| had == tile) {
            return;
        }
        match renderer.try_recv() {
            Some(out) if out.request == tile.request => {
                let whole = out.request.tile.is_some_and(|t| (out.width, out.height) == (t.w, t.h));
                // A tile with content left out would show a hole where the comment was.
                if out.error.is_none() && whole && !out.warnings.contains(&RenderWarning::ContentTruncated) {
                    let image = crate::canvas::texture_image([out.width as usize, out.height as usize], out.rgba);
                    let texture = cover_store(ctx).put(ctx, key, Revision::new(out.request.tag), image);
                    self.pixels = Some((texture, tile));
                } else {
                    self.failed = true;
                }
            }
            _ => ctx.request_repaint_after(std::time::Duration::from_millis(16)),
        }
    }

    /// An edit was applied. The comment's own change keeps the cover until the page is drawn with
    /// it; any other edit ends it.
    pub fn committed(&mut self, edit: &Edit, generation: u64) {
        let own = matches!(edit,
            Edit::MoveAnnotation { page, index, .. } | Edit::ResizeAnnotation { page, index, .. } | Edit::ReshapeAnnotation { page, index, .. }
                if self.key.is_some_and(|(_, p, i)| (p, i) == (*page, *index)));
        match &mut self.key {
            // Its tile may still be on its way: the moved copy waits for it after release too.
            Some(key) if own && self.change.is_some() && self.renderer.is_some() && !self.failed => {
                key.0 = generation;
                self.settling = true;
            }
            _ => self.reset(),
        }
    }

    /// The comment being moved or resized whose old place is to be covered and isn't yet, while
    /// it is dragged or after release: its own layer waits for the cover, so it never shows twice. `None` when it can't be covered (its
    /// layer is drawn over the page that still shows it, as before).
    pub fn pending(&self) -> Option<(usize, usize)> {
        let (_, page, index) = self.key?;
        (self.change == Some(Change::Move) && self.renderer.is_some() && !self.failed && self.pixels.is_none()).then_some((page, index))
    }

    /// The comment the comments overlay draws as it is going to be: reshaped, while
    /// the cover hides it where it was.
    pub fn overlay_body(&self) -> Option<AnnotationId> {
        let (_, page, index) = self.key?;
        (self.shown.is_some() && self.change == Some(Change::Shape)).then(|| id_of(page, index))
    }

    /// Lays the tile over the page `placed`, under the comment drawn where it goes.
    pub fn paint(&self, draw: &Draw<'_>, xf: &PageXform, placed: &PlacedPage) {
        let (Some((page, raster)), Some((texture, tile))) = (self.shown, self.pixels.as_ref()) else { return };
        if page != placed.page {
            return;
        }
        // The view's turn applies to the tile as to the raster it is cut from.
        let on = PageXform { rect: raster, ..*xf };
        let [l, t, r, b] = tile.norm;
        let corners = [(l, t), (r, t), (r, b), (l, b)].map(|(u, v)| on.norm_to_screen(u, v));
        if corners.iter().all(|c| c.is_finite()) {
            draw.clipped(xf.rect, |draw| draw.texture_quad(corners, texture.id, texture.uv()));
        }
    }

    fn reset(&mut self) {
        self.retired.extend(self.key.filter(|_| self.pixels.is_some()));
        *self = Self { retired: std::mem::take(&mut self.retired), ..Self::default() };
    }

    fn forget_retired(&mut self, ctx: &egui::Context) {
        if self.retired.is_empty() {
            return;
        }
        let store = cover_store(ctx);
        for key in self.retired.drain(..) {
            store.forget(ctx, &key);
        }
    }
}

/// The picture a placed page shows: the page's raster, or the one it had while the next is on its way.
fn page_raster(placed: &PlacedPage) -> Option<&CachedTexture> {
    match &placed.picture {
        TextureState::Ready(texture) | TextureState::Loading { stand_in: Some(texture), .. } => Some(texture),
        _ => None,
    }
}

/// Where the page's raster is drawn on screen, as the page view draws it: texel for texel from
/// the page's corner on the pixel grid when it is the page's size in pixels, else fitted in the
/// page's box.
fn raster_rect(ctx: &egui::Context, placed: &PlacedPage) -> Option<Rect> {
    let texels = page_raster(placed)?.size_vec2();
    let (rect, ppp) = (placed.rect, ctx.pixels_per_point());
    let exact = matches!(placed.picture, TextureState::Ready(_)) && (texels - rect.size() * ppp).abs().max_elem() < 2.0;
    Some(if exact { Rect::from_min_size(snapped(rect.min, ppp), texels / ppp) } else { fit_rect(rect, texels) })
}

/// `at` moved onto the pixel grid.
fn snapped(at: egui::Pos2, ppp: f32) -> egui::Pos2 {
    egui::pos2((at.x * ppp).round() / ppp, (at.y * ppp).round() / ppp)
}

/// The tile of the page under `rect` (user space). Cut from the page raster's own pixel grid when
/// that raster is a whole page as sharp as the screen, so the two match pixel for pixel; else at
/// the screen's scale, laid on the page's box from its corner on the pixel grid.
fn tile_for(ctx: &egui::Context, p: &pdfcraft_render::PageInfo, rect: [f32; 4], placed: &PlacedPage) -> Option<(Tile, Rect)> {
    let (w, h, ppp) = (p.width, p.height, ctx.pixels_per_point());
    // Device pixels per page point on screen.
    let screen = placed.rect.width().max(placed.rect.height()) * ppp / w.max(h).max(1.0);
    let grid = page_raster(placed).zip(raster_rect(ctx, placed)).and_then(|(texture, laid)| {
        let shown = [texture.size.width, texture.size.height];
        let raster = shown[0].max(shown[1]) as f32 / w.max(h).max(1.0);
        let full = [device_pixels(w, raster), device_pixels(h, raster)];
        let whole = shown == full || shown == [full[1], full[0]];
        // A raster coarser than the screen has finer pictures drawn over it, which the tile matches instead.
        (whole && texture.page == texture.size && raster >= screen * 0.98).then_some((raster, full, laid))
    });
    let at = grid.map_or(screen, |(raster, ..)| raster);
    let (at_scale, mut tile) = stamp_tile(p, rect, at)?;
    let (full, laid) = match grid {
        Some((raster, full, laid)) if at_scale == raster => {
            tile.w = tile.w.min(full[0].saturating_sub(tile.x));
            tile.h = tile.h.min(full[1].saturating_sub(tile.y));
            ([full[0] as f32, full[1] as f32], laid)
        }
        _ => ([w * at_scale, h * at_scale], Rect::from_min_size(snapped(placed.rect.min, ppp), placed.rect.size())),
    };
    if tile.w == 0 || tile.h == 0 || !(full[0] > 0.0 && full[1] > 0.0) {
        return None;
    }
    let norm = [tile.x as f32 / full[0], tile.y as f32 / full[1], (tile.x + tile.w) as f32 / full[0], (tile.y + tile.h) as f32 / full[1]];
    let request = RenderRequest { page: placed.page, tile: Some(tile), scale: at_scale, tag: u64::from(at_scale.to_bits()), ..Default::default() };
    Some((Tile { request, norm }, laid))
}
