//! A comment while it is moved, resized or reshaped, and until its page is drawn again after the
//! change (#9534). Two pictures are laid over the page's raster, which still shows the comment
//! where it was: the page under its old box, rendered without it, and the comment alone as it is
//! going to be, rendered from a one-page copy of it moved, resized or reshaped by the code that
//! edits the document (`CommentShape`), so it keeps its own stroke, fill, dash and endings. Both
//! are cut from the page raster's pixel grid, so they are as sharp as the page. Only the box of the
//! comment is rendered from the page, so a page that takes seconds to draw isn't drawn again for a
//! drag; that box is rendered as soon as the comment is selected or under the pointer, so it is
//! usually in before a drag starts. Until both pictures are in, neither is shown: the comment
//! stays where it was, only its frame moves, and it never shows twice.

use craft::pages::ui::{PageRevision, PlacedPage};
use craft::ui::primitives::Draw;
use craft::ui::primitives::textures::{CachedTexture, Revision, TextureState, TextureStore, TextureStoreOptions, fit_rect};
use egui::{Pos2, Rect};
use pdfcraft_engine::{CommentShape, Document, Edit, ShapeChange};
use pdfcraft_render::{RenderPool, RenderRequest, RenderWarning, RenderedPage, device_pixels};

use super::PageXform;
use super::signature_drag::{SignatureDrag, stamp_tile};
use crate::comments::{CommentView, PageMap, change_edit};

/// A comment by the document's edit generation, its page and its index on that page.
type CoverKey = (u64, usize, usize);

/// A picture of the drag preview: the page under the comment's old box, or the comment as it goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Picture {
    Under,
    Comment,
}

/// The store of the preview's pictures.
fn cover_store(ctx: &egui::Context) -> TextureStore<(CoverKey, Picture)> {
    TextureStore::in_context(ctx, "comment-cover", TextureStoreOptions::frames())
}

/// A tile of a raster of the whole page.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Tile {
    request: RenderRequest,
    /// The tile's edges as parts of the raster it is cut from: left, top, right, bottom.
    norm: [f32; 4],
}

/// One picture rendered by tiles from one renderer at a time.
#[derive(Default)]
struct Rendered {
    renderer: Option<RenderPool>,
    asked: Option<Tile>,
    pixels: Option<(CachedTexture, Tile)>,
    failed: bool,
}

impl Rendered {
    /// Ask for `tile`, from `renderer` when one is given (else from the one it has), unless it
    /// is the one asked already.
    fn ask(&mut self, renderer: Option<RenderPool>, tile: Tile) {
        if self.asked == Some(tile) && renderer.is_none() {
            return;
        }
        if let Some(renderer) = renderer {
            self.renderer = Some(renderer);
        }
        let Some(r) = &self.renderer else { return };
        r.set_queue(vec![tile.request]);
        self.asked = Some(tile);
    }

    /// Takes the asked tile in when it is rendered, stored under `key`. `true` while it is on its way.
    fn receive(&mut self, ctx: &egui::Context, key: (CoverKey, Picture)) -> bool {
        let (Some(renderer), Some(tile)) = (&self.renderer, self.asked) else { return false };
        if self.pixels.is_some_and(|(_, had)| had == tile) {
            return false;
        }
        match renderer.try_recv() {
            Some(out) if out.request == tile.request => {
                match whole(out) {
                    Some(image) => self.pixels = Some((cover_store(ctx).put(ctx, key, Revision::new(tile.request.tag), image), tile)),
                    None => self.failed = true,
                }
                false
            }
            _ => true,
        }
    }

    /// The renderer is idle: what it was asked for is in, or failed.
    fn idle(&self) -> bool {
        self.failed || self.asked.is_none() || self.pixels.is_some_and(|(_, had)| Some(had) == self.asked)
    }
}

/// A rendered tile as a texture image, when it is whole: one with content left out would show a
/// hole where the comment was.
fn whole(out: RenderedPage) -> Option<egui::ColorImage> {
    let t = out.request.tile?;
    let ok = out.error.is_none() && (out.width, out.height) == (t.w, t.h) && !out.warnings.contains(&RenderWarning::ContentTruncated);
    ok.then(|| crate::canvas::texture_image([out.width as usize, out.height as usize], out.rgba))
}

/// The comment as it is going to be.
struct Going {
    shape: CommentShape,
    /// The change in hand: the comment is rendered with it, one render at a time; a move goes on
    /// meanwhile by shifting the last picture by whole pixels.
    change: ShapeChange,
    /// The picture of the comment.
    drawn: Rendered,
    /// The change asked to be rendered, and the one the picture in hand has.
    asked_change: Option<ShapeChange>,
    drawn_change: Option<ShapeChange>,
}

#[derive(Default)]
pub(crate) struct CommentCover {
    /// The comment the cover is for.
    key: Option<CoverKey>,
    /// Its box where it was (user space, as it is drawn): what the cover covers, also once the
    /// change is applied and the document has it elsewhere.
    from: Option<[f32; 4]>,
    /// The page without the comment, rendered by tiles (no renderer when the comment can't be
    /// left out).
    under: Rendered,
    /// The comment as it is going to be, while it is changed and until its page is drawn again.
    going: Option<Going>,
    /// The comment couldn't be made alone: the page shows it as before.
    no_shape: bool,
    /// Being changed, released, or applied and not yet drawn by the page.
    changing: bool,
    /// The change was applied: the pictures stay until the page's raster is of this edit.
    settling: bool,
    /// Laid over the page in this pass: the page, the screen rectangle the raster fills, and the
    /// moved picture's offset on screen.
    shown: Option<(usize, Rect, egui::Vec2)>,
    /// Pictures dropped where no context was at hand, freed by the next pass.
    retired: Vec<(CoverKey, Picture)>,
}

/// What the cover needs to know about the page view in one pass.
pub(crate) struct CoverCx<'a> {
    pub doc: &'a Document,
    pub comments: &'a CommentView,
    pub pending: Option<&'a Edit>,
    pub drag: &'a SignatureDrag,
    pub pages: &'a [PlacedPage],
    pub map: &'a PageMap<'a>,
    /// The page's revision as it is now: a raster of it has every applied edit.
    pub revision: &'a dyn Fn(usize) -> PageRevision,
    /// Comments are shown (View ▸ Hide all comments is off).
    pub shown: bool,
    /// The comment under the pointer, whose tile is rendered ahead of a press when none is selected.
    pub hovered: Option<(usize, usize)>,
}

/// The comment an engine edit moves, resizes or reshapes, and how.
fn change_of(edit: &Edit) -> Option<((usize, usize), ShapeChange)> {
    match edit {
        Edit::MoveAnnotation { page, index, dx, dy } => Some(((*page, *index), ShapeChange::Move { dx: *dx, dy: *dy })),
        Edit::ResizeAnnotation { page, index, rect } => Some(((*page, *index), ShapeChange::Resize { rect: *rect })),
        Edit::ReshapeAnnotation { page, index, points } => Some(((*page, *index), ShapeChange::Reshape { points: points.clone() })),
        Edit::Batch { edits, .. } => edits.first().and_then(change_of),
        _ => None,
    }
}

impl CommentCover {
    /// Before the page's overlays are painted: which comment is covered, its pictures rendered, and
    /// whether they are laid over its page in this pass.
    pub fn prepare(&mut self, ctx: &egui::Context, cx: &CoverCx<'_>) {
        self.forget_retired(ctx);
        self.shown = None;
        let generation = cx.doc.edit_generation();
        let drawn = |page: usize, index: usize| cx.drag.contains(page, index);
        let live = cx.comments.tool.in_flight().and_then(|e| change_edit(&e, cx.map, &cx.doc.info));
        // A stamp with layers of its own is drawn over the page without it already.
        let changing = live
            .as_ref()
            .or(cx.pending)
            .and_then(change_of)
            .filter(|((page, index), _)| cx.shown && !drawn(*page, *index))
            .map(|(at, change)| (at, self.as_moved(change)));
        if self.settling {
            // Until the page's raster has the change: another change of the same comment meanwhile
            // goes on over the same pictures, since that raster still has the comment where it was.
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
            } else if let Some((_, change)) = changing.clone().filter(|(at, _)| self.key.is_some_and(|(_, p, i)| (p, i) == *at))
                && let Some(going) = &mut self.going
            {
                going.change = change;
            }
        }
        if !self.settling {
            let usable = |(page, index): &(usize, usize)| {
                cx.shown && !drawn(*page, *index) && cx.doc.info.annotations.iter().any(|a| (a.page, a.index) == (*page, *index) && !a.locked)
            };
            // The one changed; else the selected one; else the one under the pointer, or the one
            // that last was, so the page under it is ready when it is pressed.
            let kept = self.key.filter(|(g, ..)| *g == generation).map(|(_, page, index)| (page, index));
            let target = changing
                .as_ref()
                .map(|(key, _)| *key)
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
                    self.under.renderer = cx.doc.page_without_comment(page, index);
                }
            }
            let change = changing.filter(|(at, _)| Some(*at) == target).map(|(_, change)| change);
            self.changing = change.is_some();
            // Made once per change: it copies the document.
            if let (Some(change), Some((_, page, index))) = (change, self.key) {
                if self.going.is_none() && !self.no_shape && self.under.renderer.is_some() {
                    match cx.doc.comment_shape(page, index) {
                        Ok(Some(shape)) => {
                            self.going =
                                Some(Going { shape, change: ShapeChange::None, drawn: Rendered::default(), asked_change: None, drawn_change: None })
                        }
                        _ => self.no_shape = true,
                    }
                }
                if let Some(going) = &mut self.going {
                    going.change = change;
                }
            }
        }
        let Some(key @ (_, page, _)) = self.key else { return };
        let (Some(placed), Some(p), Some(from)) = (cx.pages.iter().find(|p| p.page == page), cx.doc.info.pages.get(page), self.from) else {
            return;
        };
        let mut waiting = false;
        // The page under the old box: ahead of a change, and after release when it wasn't in by then.
        if let Some((tile, _)) = tile_for(ctx, p, from, placed)
            && (!self.settling || self.under.pixels.is_none())
        {
            self.under.ask(None, tile);
            waiting |= self.under.receive(ctx, (key, Picture::Under));
        }
        // The comment as it goes: drawn moved, or rendered changed, one render at a time.
        if (self.changing || self.settling)
            && let Some(going) = &mut self.going
        {
            let wanted = going.change.clone();
            if going.drawn.idle() && going.asked_change.as_ref() != Some(&wanted) && !going.drawn.failed {
                if let Ok((bytes, rect)) = going.shape.with(&wanted) {
                    // The box it is drawn in: a comment kept upright on a turned page isn't drawn in its /Rect.
                    let annotation = cx.doc.info.annotations.iter().find(|a| (a.page, a.index) == (key.1, key.2));
                    let rect = match (&wanted, annotation) {
                        (ShapeChange::None, _) | (_, None) => from,
                        // Shown as the comment it is now: a moved one is still where it was in the document.
                        (ShapeChange::Move { dx, dy }, _) => [from[0] + *dx as f32, from[1] + *dy as f32, from[2] + *dx as f32, from[3] + *dy as f32],
                        (_, Some(a)) => a.shown(rect, p.rotation).map(|v| v as f32),
                    };
                    if let Some((mut tile, _)) = tile_for(ctx, p, rect, placed) {
                        tile.request.page = 0;
                        going.drawn.ask(Some(going.shape.renderer(bytes)), tile);
                        going.asked_change = Some(wanted.clone());
                    }
                } else {
                    going.drawn.failed = true;
                }
            }
            let had = going.drawn.pixels.map(|(_, t)| t);
            waiting |= going.drawn.receive(ctx, (key, Picture::Comment));
            if going.drawn.pixels.map(|(_, t)| t) != had {
                going.drawn_change = going.asked_change.clone();
            }
            if !going.drawn.idle() || going.asked_change.as_ref() != Some(&wanted) {
                waiting = true;
            }
        }
        if waiting {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
        // Both pictures, or neither: the comment shows once, where it goes or where it was.
        let Some(going) = &self.going else { return };
        if !(self.changing || self.settling) || self.under.pixels.is_none() || going.drawn.pixels.is_none() {
            return;
        }
        // A move goes on while its picture at the last place asked is rendered: that picture is
        // shifted the rest of the way, by whole pixels when painted, so it stays as sharp as the page.
        let moved = |change: &Option<ShapeChange>| match change {
            Some(ShapeChange::Move { dx, dy }) => (*dx, *dy),
            _ => (0.0, 0.0),
        };
        let offset = match (&going.change, &going.drawn_change) {
            (ShapeChange::Move { dx, dy }, drawn @ (Some(ShapeChange::None) | Some(ShapeChange::Move { .. }))) => {
                let (ddx, ddy) = moved(drawn);
                let a = p.user_to_view(from[0], from[1]);
                let b = p.user_to_view(from[0] + (*dx - ddx) as f32, from[1] + (*dy - ddy) as f32);
                // As parts of the page's width and height.
                egui::vec2((b[0] - a[0]) / p.width.max(1.0), (b[1] - a[1]) / p.height.max(1.0))
            }
            _ => egui::Vec2::ZERO,
        };
        if let Some((_, laid)) = tile_for(ctx, p, from, placed) {
            self.shown = Some((page, laid, offset));
        }
    }
    /// A resize that keeps the comment's size (a box dragged by its frame) as the move it is.
    fn as_moved(&self, change: ShapeChange) -> ShapeChange {
        match (change, self.from) {
            (ShapeChange::Resize { rect }, Some(from))
                if ((rect[2] - rect[0]) - f64::from(from[2] - from[0])).abs() < 0.01
                    && ((rect[3] - rect[1]) - f64::from(from[3] - from[1])).abs() < 0.01 =>
            {
                ShapeChange::Move { dx: rect[0] - f64::from(from[0]), dy: rect[1] - f64::from(from[1]) }
            }
            (change, _) => change,
        }
    }

    /// An edit was applied. The comment's own change keeps the pictures until the page is drawn
    /// with it, also when they are still on their way; any other edit ends them.
    pub fn committed(&mut self, edit: &Edit, generation: u64) {
        let own = change_of(edit).is_some_and(|(at, _)| self.key.is_some_and(|(_, p, i)| (p, i) == at));
        let ready = self.under.renderer.is_some() && !self.under.failed && self.going.as_ref().is_some_and(|g| !g.drawn.failed);
        match &mut self.key {
            Some(key) if own && self.changing && ready => {
                key.0 = generation;
                self.settling = true;
            }
            _ => self.reset(),
        }
    }

    /// The comment drawn here while it is changed, which the drag layers leave alone.
    pub fn drawing(&self) -> Option<(usize, usize)> {
        let (_, page, index) = self.key?;
        (self.going.is_some() && (self.changing || self.settling)).then_some((page, index))
    }

    /// Lays the pictures over the page `placed`: the page under the old box, then the comment as
    /// it goes, on the raster's pixel grid (a moved one by whole pixels).
    pub fn paint(&self, draw: &Draw<'_>, xf: &PageXform, placed: &PlacedPage, ppp: f32) {
        let (Some((page, raster, offset)), Some((under, under_tile)), Some(going)) = (self.shown, self.under.pixels.as_ref(), self.going.as_ref())
        else {
            return;
        };
        let Some((comment, comment_tile)) = going.drawn.pixels.as_ref() else { return };
        if page != placed.page {
            return;
        }
        // The view's turn applies to the tiles as to the raster they are cut from.
        let on = PageXform { rect: raster, ..*xf };
        let corners = |norm: [f32; 4], shift: egui::Vec2| {
            let [l, t, r, b] = norm;
            [(l, t), (r, t), (r, b), (l, b)].map(|(u, v)| on.norm_to_screen(u, v) + shift)
        };
        // The move on screen in whole device pixels, so the moved picture stays as sharp as the page.
        let shift = {
            let [l, t, ..] = comment_tile.norm;
            let d = on.norm_to_screen(l + offset.x, t + offset.y) - on.norm_to_screen(l, t);
            egui::vec2((d.x * ppp).round() / ppp, (d.y * ppp).round() / ppp)
        };
        let quads = [(corners(under_tile.norm, egui::Vec2::ZERO), under), (corners(comment_tile.norm, shift), comment)];
        draw.clipped(xf.rect, |draw| {
            for (corners, texture) in quads {
                if corners.iter().all(|c: &Pos2| c.is_finite()) {
                    draw.texture_quad(corners, texture.id, texture.uv());
                }
            }
        });
    }

    fn reset(&mut self) {
        if let Some(key) = self.key {
            self.retired.extend([(key, Picture::Under), (key, Picture::Comment)]);
        }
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
