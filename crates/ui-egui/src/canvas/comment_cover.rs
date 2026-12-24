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

use std::collections::HashMap;
use std::sync::Arc;

use craft::host::queue::{JobQueue, Priority, QueueOptions};
use craft::host::{Jobs, Wake};
use craft::pages::ui::{PageRevision, PlacedPage};
use craft::review::AnnotationEdit;
use craft::ui::primitives::Draw;
use craft::ui::primitives::textures::{CachedTexture, Revision, TextureState, TextureStore, TextureStoreOptions, fit_rect};
use egui::{Pos2, Rect};
use pdfcraft_engine::{CommentShape, CommentUnder, Document, Edit, ShapeChange};
use pdfcraft_render::{RenderRequest, RenderWarning, RenderedPage, device_pixels};

use super::PageXform;
use super::signature_drag::{SignatureDrag, stamp_tile};
use crate::comments::{CommentView, PageMap, change_edit, key_of};

/// A comment by the document's edit generation, its page and its index on that page.
type CoverKey = (u64, usize, usize);

/// A picture of the drag preview: the page under the comment's old box, the page under a place it
/// was moved to since (by its order), or the comment as it goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Picture {
    Under,
    Later(usize),
    Comment,
}

/// Which previews have a box that meets another's on the same page (`Preview::boxes`).
fn crowded(boxes: &[(usize, Vec<[f32; 4]>)]) -> Vec<bool> {
    let meet = |a: &(usize, Vec<[f32; 4]>), b: &(usize, Vec<[f32; 4]>)| {
        a.0 == b.0 && a.1.iter().any(|x| b.1.iter().any(|y| x[0] <= y[2] && y[0] <= x[2] && x[1] <= y[3] && y[1] <= x[3]))
    };
    boxes.iter().enumerate().map(|(i, a)| !a.1.is_empty() && boxes.iter().enumerate().any(|(j, b)| i != j && meet(a, b))).collect()
}

/// What names a picture in the store: the preview's serial number, and which picture.
type StoreKey = (u64, Picture);

/// The serial number of the next preview: each keeps its pictures under its own.
static NEXT_SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// The store of the preview's pictures.
fn cover_store(ctx: &egui::Context) -> TextureStore<StoreKey> {
    TextureStore::in_context(ctx, "comment-cover", TextureStoreOptions::frames())
}

/// A tile of a raster of the whole page.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Tile {
    request: RenderRequest,
    /// The tile's edges as parts of the raster it is cut from: left, top, right, bottom.
    norm: [f32; 4],
}

/// A tile and what its job made of it: the picture, or `None` where the comment can't be left out.
type TileDone = (Tile, Option<egui::ColorImage>);

/// The jobs that render the page under a comment, by the picture they are for.
type TileQueue = JobQueue<StoreKey, TileDone>;

/// A picture of the page without a comment, rendered by tiles on a worker.
#[derive(Default)]
struct Rendered {
    /// What renders it (`None` for a comment that can't be left out).
    source: Option<CommentUnder>,
    asked: Option<Tile>,
    pixels: Option<(CachedTexture, Tile)>,
    /// The asked tile couldn't be made: it isn't asked again, and the page shows the comment as it is.
    failed: bool,
}

impl Rendered {
    /// Asks a worker for `tile`, stored under `key` once it is rendered, unless it is the one asked already.
    fn ask(&mut self, tile: Tile, key: StoreKey, queue: &TileQueue, priority: Priority) {
        if self.asked == Some(tile) {
            return;
        }
        let Some(source) = self.source.clone() else { return };
        self.asked = Some(tile);
        self.failed = false;
        queue.submit(key, priority, move |_| (tile, source.render(tile.request).and_then(whole)));
    }

    /// Takes in the asked tile when its job finished in this pass.
    fn receive(&mut self, ctx: &egui::Context, key: StoreKey, finished: &mut HashMap<StoreKey, TileDone>) {
        let Some((tile, image)) = finished.remove(&key) else { return };
        if self.asked != Some(tile) {
            return;
        }
        match image {
            Some(image) => self.pixels = Some((cover_store(ctx).put(ctx, key, Revision::new(tile.request.tag), image), tile)),
            // Not asked again, at any scale: the comment stays the drag layers' to draw, rather
            // than passing back and forth while a retry is on its way.
            None => {
                self.failed = true;
                self.source = None;
                self.pixels = None;
            }
        }
    }
}

/// A place the document has had the comment at since its preview began: where an applied change of
/// it left it, which the page's raster shows once it is drawn with that change.
struct Place {
    /// Its box there (user space, as it is drawn).
    rect: [f32; 4],
    /// The page's revision that has it there, once the change that puts it there is applied.
    revision: Option<PageRevision>,
    /// The page without the comment, under that box.
    under: Rendered,
}

/// A rendered tile as a texture image, when it is whole: one with content left out would show a
/// hole where the comment was.
fn whole(out: RenderedPage) -> Option<egui::ColorImage> {
    let t = out.request.tile?;
    let ok = out.error.is_none() && (out.width, out.height) == (t.w, t.h) && !out.warnings.contains(&RenderWarning::ContentTruncated);
    ok.then(|| crate::canvas::texture_image([out.width as usize, out.height as usize], out.rgba))
}

/// The comment rendered with a change, and that change; no texture for a comment wholly off its page.
type GoingPicture = (Option<(CachedTexture, Tile)>, ShapeChange);

/// The comment as it is going to be.
struct Going {
    shape: CommentShape,
    /// The comment's box in `shape` (user space, as it is drawn), and the document's edit
    /// generation `shape` was made at: a change is made from there.
    base: [f32; 4],
    generation: u64,
    /// The change in hand: what the pointer has made of the comment in this pass.
    change: ShapeChange,
    /// The comment rendered with a change, and that change: the picture is only shown for the
    /// change in hand, so it is never where the pointer was a frame ago. No texture for a comment
    /// moved wholly off its page: nothing of it shows.
    picture: Option<GoingPicture>,
    /// The box the picture shows the comment in (user space).
    drawn: Option<[f32; 4]>,
}

/// One comment's preview: from when it is selected or pointed at, through its change, until the
/// page is drawn with the change.
#[derive(Default)]
struct Preview {
    /// The serial number its pictures are stored under.
    serial: u64,
    /// The comment the cover is for.
    key: Option<CoverKey>,
    /// Its box where it was (user space, as it is drawn): what the cover covers, also once the
    /// change is applied and the document has it elsewhere.
    from: Option<[f32; 4]>,
    /// The page without the comment, rendered by tiles (no renderer when the comment can't be
    /// left out).
    under: Rendered,
    /// Where the comment was moved to since, as its changes were applied while the page's raster
    /// was still on its way: the raster that is drawn next may have it at any of them, so each has
    /// the page under it to lay there.
    later: Vec<Place>,
    /// The revision of the page's raster when it was last seen drawn whole: a stand-in shown while
    /// the next is on its way is that one.
    seen: Option<PageRevision>,
    /// The comment as it is going to be, while it is changed and until its page is drawn again.
    going: Option<Going>,
    /// The comment couldn't be made alone: the page shows it as before.
    no_shape: bool,
    /// Being changed, released, or applied and not yet drawn by the page.
    changing: bool,
    /// The change was applied: the pictures stay until the page's raster is of this edit.
    settling: bool,
    /// A comment was added since the page under it was rendered, so that picture may lack it.
    added: bool,
    /// Laid over the page in this pass: the page and the screen rectangle the raster fills.
    shown: Option<(usize, Rect)>,
    /// The place whose page under it is laid: where the page's raster has the comment (`None`:
    /// where it was, `Some(n)`: `later[n]`).
    laid: Option<usize>,
    /// Pictures dropped where no context was at hand, freed by the next pass.
    retired: Vec<StoreKey>,
    /// Pictures kept from before it settled, stored under an earlier serial number: freed with it.
    kept: Vec<StoreKey>,
}

/// The previews of the comments being changed, or changed and not yet drawn by their page.
#[derive(Default)]
pub(crate) struct CommentCover {
    /// The comment selected, pointed at or being changed.
    active: Preview,
    /// Comments changed whose page isn't drawn with the change yet: each keeps covering where it
    /// was and showing where it went, also while another comment is dragged.
    settling: Vec<Preview>,
    /// Pictures of previews dropped where no context was at hand, freed by the next pass.
    retired: Vec<StoreKey>,
    /// Renders the pages under the comments, made with the first pass.
    queue: Option<TileQueue>,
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
    /// The app's workers, and what wakes the window when a tile is rendered.
    pub jobs: &'a Arc<dyn Jobs>,
    pub wake: &'a Wake,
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

/// The comments whose text `edit` changes: their look (a text box's size) changes with it.
fn retexted(edit: &Edit) -> Vec<(usize, usize)> {
    match edit {
        Edit::SetAnnotationContents { page, index, .. } => vec![(*page, *index)],
        Edit::Batch { edits, .. } => edits.iter().flat_map(retexted).collect(),
        _ => Vec::new(),
    }
}

/// Whether `edit` leaves every comment where it is and how it is numbered: it adds comments, after
/// the others, or changes the text of one (a comment card posted as another comment is let go).
fn only_adds(edit: &Edit) -> bool {
    match edit {
        Edit::AddAnnotation(_) | Edit::ReplyToAnnotation { .. } | Edit::SetAnnotationContents { .. } | Edit::ReplaceText { .. } => true,
        Edit::Batch { edits, .. } => !edits.is_empty() && edits.iter().all(only_adds),
        _ => false,
    }
}

impl CommentCover {
    /// Before the page's overlays are painted: which comments are covered, their pictures rendered,
    /// and whether they are laid over their pages in this pass.
    pub fn prepare(&mut self, ctx: &egui::Context, cx: &CoverCx<'_>) {
        if !self.retired.is_empty() {
            let store = cover_store(ctx);
            for key in self.retired.drain(..) {
                store.forget(ctx, &key);
            }
        }
        // One preview per comment. The comment the pointer is changing, or would take, or that is
        // selected, is the active one's; a comment changed again before its page is drawn goes on
        // in its own settling preview, which still covers where it was in that page's raster; a
        // settling preview steps aside, still settling, for another comment.
        let next = cx
            .comments
            .tool
            .in_flight()
            .and_then(|e| match e {
                AnnotationEdit::Move { ids, .. } => ids.first().map(|id| key_of(*id)),
                AnnotationEdit::Resize { id, .. } | AnnotationEdit::Reshape { id, .. } => Some(key_of(id)),
                _ => None,
            })
            .or_else(|| cx.pending.and_then(change_of).map(|(at, _)| at))
            .or(cx.hovered)
            .or_else(|| cx.comments.primary());
        if self.active.settling && next.is_some_and(|n| self.active.comment() != Some(n)) {
            let aside = std::mem::take(&mut self.active);
            self.settling.push(aside);
        }
        if let Some(n) = next
            && let Some(i) = self.settling.iter().position(|p| p.comment() == Some(n))
        {
            let back = self.settling.remove(i);
            let was = std::mem::replace(&mut self.active, back);
            if was.settling {
                self.settling.push(was);
            } else {
                self.retired.extend(was.dropped());
            }
        }
        let queue = self.queue.get_or_insert_with(|| {
            // A few at once: the page under where a comment was and under where it went are asked
            // close together, and each starts as soon as it is asked, ahead of the page's own redraw.
            JobQueue::new(cx.jobs.clone(), cx.wake.clone(), QueueOptions { name: "comment-cover", lanes: 3, ..QueueOptions::default() })
        });
        let mut finished = HashMap::new();
        while let Some(done) = queue.try_recv() {
            finished.insert(done.key, done.result);
        }
        for preview in &mut self.settling {
            preview.prepare(ctx, cx, queue, &mut finished);
        }
        let (kept, done): (Vec<Preview>, Vec<Preview>) = std::mem::take(&mut self.settling).into_iter().partition(|p| p.settling);
        self.retired.extend(done.into_iter().flat_map(Preview::dropped));
        self.settling = kept;
        self.active.prepare(ctx, cx, queue, &mut finished);
        // Two previews whose boxes meet: the page under each was rendered with the other where it
        // was, so laid there it would show the other back at its old place. Neither is laid; both
        // show where the page has them, until it is drawn again.
        let boxes: Vec<(usize, Vec<[f32; 4]>)> = self.settling.iter().chain([&self.active]).map(Preview::boxes).collect();
        for (preview, crowded) in self.settling.iter_mut().chain([&mut self.active]).zip(crowded(&boxes)) {
            if crowded {
                preview.shown = None;
            }
        }
    }

    /// An edit was applied. The comment's own change keeps its preview until the page is drawn
    /// with it; another comment's move, resize or reshape, and a comment added, leave the others as
    /// they are; any other edit ends them.
    pub fn committed(&mut self, edit: &Edit, generation: u64) {
        if only_adds(edit) {
            // A comment whose text changed looks different now: its preview ends. The others have the
            // page under them rendered again.
            let retexted = retexted(edit);
            for preview in self.settling.iter_mut().chain([&mut self.active]) {
                if preview.comment().is_some_and(|c| retexted.contains(&c)) {
                    preview.reset();
                } else {
                    preview.added_to(generation);
                }
            }
            let (kept, done): (Vec<Preview>, Vec<Preview>) = std::mem::take(&mut self.settling).into_iter().partition(|p| p.settling);
            self.retired.extend(done.into_iter().flat_map(Preview::dropped));
            self.settling = kept;
            return;
        }
        let moved = change_of(edit).map(|(at, _)| at);
        for preview in &mut self.settling {
            match preview.key.as_mut() {
                Some(key) if moved.is_some_and(|at| at != (key.1, key.2)) => key.0 = generation,
                _ => preview.settling = false,
            }
        }
        self.active.committed(edit, generation);
        if self.active.settling {
            let settled = std::mem::take(&mut self.active);
            self.settling.push(settled);
        }
        let (kept, done): (Vec<Preview>, Vec<Preview>) = std::mem::take(&mut self.settling).into_iter().partition(|p| p.settling);
        self.retired.extend(done.into_iter().flat_map(Preview::dropped));
        self.settling = kept;
    }

    /// Whether a preview waits for its page to be drawn with an applied change.
    pub fn settling(&self) -> bool {
        self.active.settling || !self.settling.is_empty()
    }

    /// Ends the previews waiting for their page to be drawn: each comment shows where the page has it.
    pub fn end_settling(&mut self) {
        for preview in std::mem::take(&mut self.settling) {
            self.retired.extend(preview.dropped());
        }
        if self.active.settling {
            self.active.reset();
        }
    }

    /// The comments drawn here while they are changed, which the drag layers leave alone.
    pub fn drawing(&self) -> Vec<(usize, usize)> {
        self.settling.iter().chain([&self.active]).filter_map(Preview::drawing).collect()
    }

    /// Whether the comment is laid over its page in this pass, where it goes.
    pub fn shows(&self, comment: (usize, usize)) -> bool {
        self.settling.iter().chain([&self.active]).any(|p| p.shown.is_some() && p.comment() == Some(comment))
    }

    /// Lays the previews' pictures over the page `placed`.
    pub fn paint(&self, draw: &Draw<'_>, xf: &PageXform, placed: &PlacedPage) {
        for preview in self.settling.iter().chain([&self.active]) {
            preview.paint(draw, xf, placed);
        }
    }
}

impl Preview {
    /// The comment (page, index) it is for.
    fn comment(&self) -> Option<(usize, usize)> {
        self.key.map(|(_, page, index)| (page, index))
    }

    /// Its pictures' keys, to free once it is dropped.
    fn dropped(mut self) -> Vec<StoreKey> {
        self.reset();
        std::mem::take(&mut self.retired)
    }

    fn prepare(&mut self, ctx: &egui::Context, cx: &CoverCx<'_>, queue: &TileQueue, finished: &mut HashMap<StoreKey, TileDone>) {
        self.forget_retired(ctx);
        self.shown = None;
        // Tiles finished since the last pass, before anything is decided on what is in.
        self.under.receive(ctx, (self.serial, Picture::Under), finished);
        for (n, place) in self.later.iter_mut().enumerate() {
            place.under.receive(ctx, (self.serial, Picture::Later(n)), finished);
        }
        // Saving leaves the pictures as they are; reading colours or hidden comments make them out of date.
        if self.under.source.as_ref().is_some_and(|source| !source.displays_as(cx.doc)) {
            self.reset();
        }
        let generation = cx.doc.content_generation();
        let drawn = |page: usize, index: usize| cx.drag.contains(page, index);
        // The change in flight, as the edit it makes; a move back to where it started is still a
        // move (by nothing), so the comment stays in the preview's hands for the whole drag.
        let in_flight = cx.comments.tool.in_flight();
        let live = in_flight.as_ref().and_then(|edit| {
            let made = change_edit(edit, cx.map, &cx.doc.info).as_ref().and_then(change_of);
            match edit {
                AnnotationEdit::Move { ids, .. } => made.or_else(|| ids.first().map(|id| (key_of(*id), ShapeChange::Move { dx: 0.0, dy: 0.0 }))),
                _ => made,
            }
        });
        // A stamp with layers of its own is drawn over the page without it already.
        let changing = live.or_else(|| cx.pending.and_then(change_of)).filter(|((page, index), _)| cx.shown && !drawn(*page, *index));
        if self.settling {
            // Until the page's raster has the change: another change of the same comment meanwhile
            // goes on over the same pictures, since that raster still has the comment where it was;
            // and not while it is being changed again, also once the raster has caught up.
            let again = changing.as_ref().is_some_and(|(at, _)| self.comment() == Some(*at));
            let settled = self.key.is_none_or(|(g, page, _)| {
                g != generation
                    || !cx.shown
                    || !again
                        && cx
                            .pages
                            .iter()
                            .any(|p| p.page == page && matches!(p.picture, TextureState::Ready(_)) && p.picture_revision == Some((cx.revision)(page)))
            });
            if settled && self.key.is_some_and(|(g, ..)| g == generation) {
                self.settled(generation);
            } else if settled {
                self.reset();
            } else if let Some(((page, index), change)) = changing.clone().filter(|(at, _)| self.key.is_some_and(|(_, p, i)| (p, i) == *at)) {
                // Changed again after its change was applied: the change in flight is made from
                // where the document has it now, so the comment alone is taken from there again.
                if self.going.as_ref().is_some_and(|g| g.generation != generation)
                    && let (Some(p), Some(a)) =
                        (cx.doc.info.pages.get(page), cx.doc.info.annotations.iter().find(|a| (a.page, a.index) == (page, index)))
                {
                    self.going = match cx.doc.comment_shape(page, index) {
                        Ok(Some(shape)) => {
                            Some(Going { shape, base: a.shown_rect(p.rotation), generation, change: ShapeChange::None, picture: None, drawn: None })
                        }
                        _ => None,
                    };
                }
                let change = self.as_moved(change);
                if let Some(going) = &mut self.going {
                    going.change = change;
                }
            } else if let Some(going) = self.going.as_mut().filter(|g| g.generation == generation) {
                // Taken again and let go of with nothing applied (Escape): it is where the document has it.
                going.change = ShapeChange::None;
            }
        }
        if !self.settling {
            let usable = |(page, index): &(usize, usize)| {
                cx.shown && !drawn(*page, *index) && cx.doc.info.annotations.iter().any(|a| (a.page, a.index) == (*page, *index) && !a.locked)
            };
            // The one changed; else the one under the pointer, which a press takes; else the selected
            // one; else the one that last was: so the page under it is ready when it is pressed.
            let kept = self.key.filter(|(g, ..)| *g == generation).map(|(_, page, index)| (page, index));
            let target = changing
                .as_ref()
                .map(|(key, _)| *key)
                .filter(usable)
                .or_else(|| cx.hovered.filter(usable))
                .or_else(|| cx.comments.primary().filter(usable))
                .or_else(|| kept.filter(usable));
            let key = target.map(|(page, index)| (generation, page, index));
            if self.key != key || self.added && changing.is_none() {
                self.reset();
                self.key = key;
                self.serial = NEXT_SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if let Some((_, page, index)) = key
                    && let (Some(p), Some(a)) =
                        (cx.doc.info.pages.get(page), cx.doc.info.annotations.iter().find(|a| (a.page, a.index) == (page, index)))
                {
                    self.from = Some(a.shown_rect(p.rotation));
                    self.under.source = cx.doc.comment_under(page, index);
                }
            }
            // Classified against this comment's box, now that `from` is its.
            let change = changing.filter(|(at, _)| Some(*at) == target).map(|(_, change)| self.as_moved(change));
            self.changing = change.is_some();
            // Made once per change: it copies the document.
            if let (Some(change), Some((_, page, index))) = (change, self.key) {
                if self.going.is_none() && !self.no_shape && self.under.source.is_some() {
                    match cx.doc.comment_shape(page, index) {
                        Ok(Some(shape)) => {
                            let base = self.from.unwrap_or_default();
                            self.going = Some(Going { shape, base, generation, change: ShapeChange::None, picture: None, drawn: None });
                        }
                        _ => self.no_shape = true,
                    }
                }
                if let Some(going) = &mut self.going {
                    going.change = change;
                }
            }
        }
        let (Some((_, page, index)), serial) = (self.key, self.serial) else { return };
        let (Some(placed), Some(p), Some(from)) = (cx.pages.iter().find(|p| p.page == page), cx.doc.info.pages.get(page), self.from) else {
            return;
        };
        // The page under the old box: ahead of a change, and after release when it wasn't in by then.
        if let Some((tile, _)) = tile_for(ctx, p, from, placed)
            && (!self.settling || self.under.pixels.is_none())
        {
            // First: the page shows the comment there until it is drawn again.
            self.under.ask(tile, (serial, Picture::Under), queue, Priority::VISIBLE);
        }
        if let Some(seen) = placed.picture_revision.filter(|_| matches!(placed.picture, TextureState::Ready(_))) {
            self.seen = Some(seen);
        }
        // Let go, the comment is going to a new place in the next raster of the page: the page under
        // that place is asked for at once, from the page without the comment, before the change is
        // even applied and well ahead of that raster.
        let released = cx.pending.and_then(change_of).is_some_and(|(at, _)| at == (page, index));
        if released
            && let Some(rect) = self.going.as_ref().and_then(|g| g.drawn)
            && self.later.last().is_none_or(|l| l.revision.is_some() || differs(l.rect, rect))
            && differs(self.later.last().map_or(from, |l| l.rect), rect)
        {
            let under = Rendered { source: self.under.source.clone(), ..Rendered::default() };
            self.later.push(Place { rect, revision: None, under });
        }
        // Applied, the raster of the page's revision now has it at its new place: the place let go
        // at, or, where the document put it elsewhere, a place of its own.
        if self.settling
            && !released
            && self.key.is_some_and(|(g, ..)| g == generation)
            && let Some(a) = cx.doc.info.annotations.iter().find(|a| (a.page, a.index) == (page, index))
        {
            let rect = a.shown_rect(p.rotation);
            let revision = Some((cx.revision)(page));
            let added = std::mem::take(&mut self.added);
            if let Some(last) = self.later.last_mut().filter(|l| !added && l.revision.is_none() && !differs(l.rect, rect)) {
                last.revision = revision;
            } else if added || !self.later.iter().any(|l| l.revision == revision && !differs(l.rect, rect)) {
                // Also once a comment was added: the page under it is rendered again, with that one.
                let under = Rendered { source: cx.doc.comment_under(page, index), ..Rendered::default() };
                self.later.push(Place { rect, revision, under });
            }
        }
        for (n, place) in self.later.iter_mut().enumerate() {
            if let Some((tile, _)) = tile_for(ctx, p, place.rect, placed) {
                place.under.ask(tile, (serial, Picture::Later(n)), queue, Priority::NEAR);
            }
        }
        // The comment as it goes, rendered in this pass for the change in hand: the frame the
        // comments overlay draws later in this pass is of the same change.
        if (self.changing || self.settling)
            && let Some(going) = &mut self.going
            && going.picture.as_ref().is_none_or(|(_, had)| *had != going.change)
        {
            let annotation = cx.doc.info.annotations.iter().find(|a| (a.page, a.index) == (page, index));
            let made = render_going(ctx, going, serial, p, placed, annotation);
            going.drawn = made.as_ref().map(|(_, rect)| *rect);
            going.picture = made.map(|(picture, _)| picture);
        }
        // The place the page's raster has the comment at: where it was, or where a change the
        // raster is drawn with left it. The page under that place must be laid there, or the raster
        // shows the comment there too: until it is rendered, the preview isn't shown, and the
        // comment shows once, where the page has it.
        let at = self.later.iter().rposition(|l| l.revision.is_some() && l.revision == self.seen);
        let covered = match at {
            Some(n) => self.later[n].under.pixels.is_some(),
            None => self.under.pixels.is_some(),
        };
        // Both pictures, or neither: the comment shows once, where it goes or where it was.
        let Some(going) = &self.going else { return };
        let current = going.picture.as_ref().is_some_and(|(_, had)| *had == going.change);
        if self.paints()
            && covered
            && current
            && let Some((_, laid)) = tile_for(ctx, p, from, placed)
        {
            self.shown = Some((page, laid));
            self.laid = at;
        }
    }

    /// A resize that keeps the comment's size (a box dragged by its frame) as the move it is.
    fn as_moved(&self, change: ShapeChange) -> ShapeChange {
        match (change, self.going.as_ref().map(|g| g.base).or(self.from)) {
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
    fn committed(&mut self, edit: &Edit, generation: u64) {
        let own = change_of(edit).is_some_and(|(at, _)| self.key.is_some_and(|(_, p, i)| (p, i) == at));
        let ready = self.under.source.is_some() && !self.under.failed && self.going.is_some();
        match &mut self.key {
            Some(key) if own && self.changing && ready => {
                key.0 = generation;
                self.settling = true;
            }
            _ => self.reset(),
        }
    }

    /// An edit that only adds ([`only_adds`]) was applied: a comment being changed, or changed and
    /// not yet drawn by its page, keeps its pictures. One only pointed at or selected has its page
    /// rendered again, with what was added.
    fn added_to(&mut self, generation: u64) {
        match &mut self.key {
            Some(key) if self.changing || self.settling => {
                key.0 = generation;
                self.added = true;
            }
            _ => self.reset(),
        }
    }

    /// Its page and the boxes (user space) its pictures stand for, while it is changed or settling:
    /// where the comment was, the places it was put since, and where it goes; each with the margin
    /// its tiles take around it (two device pixels at the coarsest scale they were asked at, at
    /// least a point).
    fn boxes(&self) -> (usize, Vec<[f32; 4]>) {
        let (Some((_, page, _)), true) = (self.key, self.changing || self.settling) else { return (0, Vec::new()) };
        let going = self.going.as_ref().and_then(|g| g.drawn);
        let asked = std::iter::once(&self.under).chain(self.later.iter().map(|l| &l.under)).filter_map(|r| r.asked);
        let scale = asked.map(|t| t.request.scale).filter(|s| *s > 0.0).fold(f32::INFINITY, f32::min);
        let m = (2.0 / scale).max(1.0);
        let boxes = self.from.into_iter().chain(self.later.iter().map(|l| l.rect)).chain(going);
        (page, boxes.map(|[l, t, r, b]| [l - m, t - m, r + m, b + m]).collect())
    }

    /// The comment drawn here while it is changed, which the drag layers leave alone.
    fn drawing(&self) -> Option<(usize, usize)> {
        let (_, page, index) = self.key?;
        self.paints().then_some((page, index))
    }

    /// Whether it paints the comment, which the drag layers then leave alone: while it is changed
    /// or settling, and not once a picture of the page under any of its places couldn't be made,
    /// whichever place's picture the page's raster calls for.
    fn paints(&self) -> bool {
        let lost = self.under.failed || self.later.iter().any(|l| l.under.failed);
        self.going.is_some() && (self.changing || self.settling) && !lost
    }

    /// Lays the pictures over the page `placed`: the page under the old box, then the comment as
    /// it goes, both on the raster's pixel grid.
    fn paint(&self, draw: &Draw<'_>, xf: &PageXform, placed: &PlacedPage) {
        let (Some((page, raster)), Some(going)) = (self.shown, self.going.as_ref()) else {
            return;
        };
        let Some((comment, _)) = going.picture.as_ref() else { return };
        if page != placed.page {
            return;
        }
        // The view's turn applies to the tiles as to the raster they are cut from.
        let on = PageXform { rect: raster, ..*xf };
        let corners = |norm: [f32; 4]| {
            let [l, t, r, b] = norm;
            [(l, t), (r, t), (r, b), (l, b)].map(|(u, v)| on.norm_to_screen(u, v))
        };
        draw.clipped(xf.rect, |draw| {
            // Only where the raster has the comment: elsewhere the page may have changed since (a comment
            // added or moved there), which an older picture would hide.
            let under = match self.laid {
                Some(n) => self.later.get(n).map(|l| &l.under),
                None => Some(&self.under),
            };
            let unders = under.and_then(|r| r.pixels.as_ref()).map(|(texture, tile)| (corners(tile.norm), texture));
            let comment = comment.as_ref().map(|(texture, tile)| (corners(tile.norm), texture));
            for (corners, texture) in unders.into_iter().chain(comment) {
                if corners.iter().all(|c: &Pos2| c.is_finite()) {
                    draw.texture_quad(corners, texture.id, texture.uv());
                }
            }
        });
    }

    fn reset(&mut self) {
        if self.key.is_some() {
            self.retired.extend([(self.serial, Picture::Under), (self.serial, Picture::Comment)]);
            self.retired.extend((0..self.later.len()).map(|n| (self.serial, Picture::Later(n))));
        }
        let kept = std::mem::take(&mut self.kept);
        self.retired.extend(kept);
        *self = Self { retired: std::mem::take(&mut self.retired), ..Self::default() };
    }

    /// The page is drawn with the change. The pictures go, except the page under where the
    /// change left the comment, rendered while the page caught up: the comment's next change is
    /// covered from its first frame with it, rather than waiting for it to be rendered again.
    fn settled(&mut self, generation: u64) {
        let last = self.later.len().checked_sub(1).filter(|n| !self.added && self.later[*n].under.pixels.is_some());
        let (Some(n), Some((_, page, index))) = (last, self.key) else {
            self.reset();
            return;
        };
        let place = self.later.remove(n);
        let mut kept = std::mem::take(&mut self.kept);
        kept.push((self.serial, Picture::Later(n)));
        // `later` now ends before it: the others are dropped, it isn't.
        self.reset();
        // Its own serial number: the pictures just dropped are freed under the old one.
        self.serial = NEXT_SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.key = Some((generation, page, index));
        self.from = Some(place.rect);
        self.under = place.under;
        self.kept = kept;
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

/// Whether two boxes (user space) are apart by more than a rounding.
fn differs(a: [f32; 4], b: [f32; 4]) -> bool {
    a.iter().zip(b).any(|(a, b)| (a - b).abs() > 0.25)
}

/// The comment of `going` with its change in hand, rendered now on the page raster's grid, stored
/// under `serial`. `None` when that change can't be made (a box dragged smaller than a comment can
/// be): the page then shows the comment as it is, until the pointer makes a change that can.
fn render_going(
    ctx: &egui::Context,
    going: &Going,
    serial: u64,
    p: &pdfcraft_render::PageInfo,
    placed: &PlacedPage,
    annotation: Option<&pdfcraft_render::Annotation>,
) -> Option<(GoingPicture, [f32; 4])> {
    let (bytes, rect) = going.shape.with(&going.change).ok()?;
    // The box it is drawn in: a comment kept upright on a turned page isn't drawn in its /Rect.
    let rect = match (&going.change, annotation) {
        (ShapeChange::None, _) | (_, None) => going.base,
        // Shown as the comment it is now: a moved one is still where it was in the document.
        (ShapeChange::Move { dx, dy }, _) => {
            let b = going.base;
            [b[0] + *dx as f32, b[1] + *dy as f32, b[2] + *dx as f32, b[3] + *dy as f32]
        }
        (_, Some(a)) => a.shown(rect, p.rotation).map(|v| v as f32),
    };
    // Wholly off its page (dragged past its edge): nothing of it is drawn on the page.
    let [a, b] = [p.user_to_view(rect[0], rect[1]), p.user_to_view(rect[2], rect[3])];
    let (x0, y0, x1, y1) = (a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1]));
    if x1 <= 0.0 || y1 <= 0.0 || x0 >= p.width || y0 >= p.height {
        return Some(((None, going.change.clone()), rect));
    }
    let (mut tile, _) = tile_for(ctx, p, rect, placed)?;
    tile.request.page = 0;
    let image = whole(going.shape.render(bytes, tile.request))?;
    let texture = cover_store(ctx).put(ctx, (serial, Picture::Comment), Revision::new(tile.request.tag), image);
    Some(((Some((texture, tile)), going.change.clone()), rect))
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A preview of a comment on page 0 changed from `from`, its page under it asked at `scale`.
    fn changing(from: [f32; 4], scale: f32) -> Preview {
        let request = RenderRequest { scale, ..Default::default() };
        let under = Rendered { asked: Some(Tile { request, norm: [0.0; 4] }), ..Rendered::default() };
        Preview { key: Some((1, 0, 0)), changing: true, from: Some(from), under, ..Preview::default() }
    }

    /// A tile takes two device pixels around its box: zoomed out, that reaches past a comment a
    /// few points away, whose old place it would show; zoomed in, it doesn't.
    #[test]
    fn previews_meet_where_their_tiles_reach_each_other() {
        let (a, b) = ([0.0, 0.0, 50.0, 50.0], [53.0, 0.0, 100.0, 50.0]);
        let far = [changing(a, 0.5), changing(b, 0.5)].iter().map(Preview::boxes).collect::<Vec<_>>();
        assert_eq!(crowded(&far), [true, true], "3 pt apart, tiles at half a pixel a point");
        let near = [changing(a, 4.0), changing(b, 4.0)].iter().map(Preview::boxes).collect::<Vec<_>>();
        assert_eq!(crowded(&near), [false, false], "3 pt apart, tiles at four pixels a point");
    }

    /// A preview of the one comment of a small page, being changed, its page under it asked for as `tile`.
    fn changing_one(tile: Tile) -> Preview {
        let ap = "1 0 0 rg 0 0 50 50 re f";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [4 0 R] >>".to_owned(),
            "<< /Type /Annot /Subtype /Square /Rect [50 50 100 100] /C [1 0 0] /AP << /N 5 0 R >> >>".to_owned(),
            format!("<< /Type /XObject /Subtype /Form /BBox [0 0 50 50] /Length {} >>\nstream\n{ap}\nendstream", ap.len()),
        ];
        let mut pdf = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (n, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", n + 1).as_bytes());
        }
        let xref = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for offset in offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(format!("trailer << /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
        let mut session = pdfcraft_engine::Session::new();
        let id = session.open("one.pdf", None, Arc::new(pdf), None).expect("opens");
        let doc = session.get(id).expect("open");
        let shape = doc.comment_shape(0, 0).expect("copies").expect("has a copy");
        let going = Going { shape, base: [50.0, 50.0, 100.0, 100.0], generation: 1, change: ShapeChange::None, picture: None, drawn: None };
        let under = Rendered { source: doc.comment_under(0, 0), asked: Some(tile), ..Rendered::default() };
        Preview {
            key: Some((1, 0, 0)),
            serial: 7,
            changing: true,
            from: Some([50.0, 50.0, 100.0, 100.0]),
            under,
            going: Some(going),
            ..Preview::default()
        }
    }

    /// The page under a comment that can't be rendered whole: the comment is left to the drag
    /// layers, which move its look, and stays theirs when its page is asked for at another zoom,
    /// rather than passing back and forth.
    #[test]
    fn a_comment_whose_page_under_it_fails_is_left_to_the_drag_layers() {
        let tile = |scale: f32| Tile { request: RenderRequest { scale, ..Default::default() }, norm: [0.0; 4] };
        let mut preview = changing_one(tile(1.0));
        assert_eq!(preview.drawing(), Some((0, 0)), "drawn here while its page under it is on its way");
        let ctx = egui::Context::default();
        let key = (preview.serial, Picture::Under);
        let mut finished = HashMap::from([(key, (tile(1.0), None))]);
        preview.under.receive(&ctx, key, &mut finished);
        assert_eq!(preview.drawing(), None, "its page under it failed");
        let jobs: Arc<dyn Jobs> = Arc::new(craft::host::ManualJobs::new());
        let queue: TileQueue = JobQueue::new(jobs, Wake::none(), QueueOptions::default());
        preview.under.ask(tile(2.0), key, &queue, Priority::VISIBLE);
        assert_eq!(preview.drawing(), None, "asked for at another zoom");
        assert!(!preview.paints(), "nor laid by it");
        // The page under where it was is in, the page under a place it was put at failed: neither
        // painted here nor named, whichever of them the page's raster calls for.
        let mut preview = changing_one(tile(1.0));
        preview.under.failed = false;
        let later = Rendered { failed: true, ..Rendered::default() };
        preview.later.push(Place { rect: [120.0, 50.0, 170.0, 100.0], revision: None, under: later });
        assert!(!preview.paints() && preview.drawing().is_none(), "a picture of the page under a later place failed");
    }
}
