//! Same-page mixed selection in Edit a PDF. Source references belong to one document
//! generation; a drag previews geometry and commits one engine edit on release.

use std::collections::HashMap;

use craft::behavior::CursorIcon;
use craft::behavior::hit::HitShape;
use craft::behavior::item_marquee::MarqueeSelect;
use craft::behavior::kurbo::BezPath;
use craft::behavior::press::{PressPhase, PressStart};
use craft::keymap::Mods;
use craft::pages::ui::{PageBody, PlacedPage};
use craft::ui::canvas_controls::SelectionOutline;
use craft::ui::contract::Show as _;
use egui::{Pos2, Rect, Ui, Vec2};
use pdfcraft_engine::{Document, Edit, EditableObject, MAX_MOVE_OBJECTS, ObjectKind, ObjectTarget, Restack, RestackOutcome};
use pdfcraft_render::DocInfo;

use crate::canvas::page_parts::{Owner, PageLayer, PagePart, PagePress};
use crate::canvas::{DocView, PageGeometry, PageSession, PageXform};

/// The most pages whose inventories are kept outside those placed in the current pass: a few screens
/// of a zoomed-out document. Pages placed together are retained even when there are more than this,
/// so a pass showing many small pages does not evict and rebuild the next page it needs.
const CACHED_PAGES: usize = 32;
/// A page narrower than this on screen shows no faint graphic outlines: they would be specks.
const MIN_OUTLINE_PAGE_WIDTH: f32 = 160.0;

/// A page's listing: the document and layer-visibility generation it was listed at, the
/// inventory, and whether the page's vector graphics were left out.
type CachedInventory = ((u64, u64), Result<Vec<EditableObject>, String>, bool);

struct LevelCache {
    page: usize,
    generation: u64,
    result: Result<(Vec<EditableObject>, HashMap<usize, usize>), String>,
}

struct RestackCache {
    doc: pdfcraft_engine::DocId,
    generation: u64,
    modification: bool,
    page: usize,
    targets: Vec<ObjectTarget>,
    outcomes: [RestackOutcome; 4],
}

#[derive(Default)]
pub(crate) struct ObjectSelection {
    generation: Option<(u64, u64)>,
    /// Per page: the document and layer-visibility generation it was listed at, its inventory,
    /// and whether the page's vector graphics were left out.
    cache: HashMap<usize, CachedInventory>,
    /// Whether each page's latest inventory omitted vector graphics, kept apart from the cache so
    /// evicting the inventory does not hide the page's warning for the current generation.
    omitted: HashMap<usize, ((u64, u64), bool)>,
    /// The cached pages, least recently used first.
    recent: Vec<usize>,
    /// The pages placed by the last Edit Text pass, kept in the cache while they remain in view.
    placed_pages: Vec<usize>,
    page: Option<usize>,
    /// A graphic press refused at Down because the text draft held an undrawable character, so its
    /// Release does nothing.
    refused_graphic_press: bool,
    selected: Vec<EditableObject>,
    /// Expected geometry after our own edit, for remapping indexes that grouping can change.
    pending: Option<Vec<EditableObject>>,
    /// The full object-inventory generation that produced the pending references, when they were
    /// read after the edit.
    pending_generation: Option<(u64, u64)>,
    /// The pending graphic comes from a handoff around a text edit: find it again by its unchanged
    /// geometry, never by its old index.
    pending_by_geometry: bool,
    /// The page object that handoff was made on: pages another pane deleted or reordered meanwhile
    /// leave the stored page index on a different page, where the handoff must not apply.
    pending_page_object: Option<pdfcraft_cos::ObjRef>,
    /// The pending graphic is found again by its place in the drawing order, not by its box: a
    /// resize past the crop box is listed clipped to it.
    pending_by_index: bool,
    /// The pending objects come from a move: moved graphics are remapped by the verified identities
    /// the move left, and clear the selection when one was not found.
    pending_move: bool,
    /// Where a restack put each object of `pending`, as `(before, after)`: pictures that look
    /// alike are told apart by this, not by their geometry.
    moved: Vec<(ObjectTarget, ObjectTarget)>,
    /// The document content generation the saved restack mapping belongs to.
    moved_generation: Option<u64>,
    pub notice: Option<String>,
    input_blocked: bool,
    /// A paragraph (page, block) to select once the document is at hand: Esc in the inline
    /// editor asks for it, and the next `prepare` selects it.
    select_paragraph: Option<(usize, usize)>,
    /// Modifiers held when a marquee drag started, so releasing Shift before the mouse button still extends.
    marquee_mods: Mods,
    /// The editable objects and the image-to-added mapping of one page at one edit generation,
    /// for callers that ask on every repaint (the level buttons): rebuilding the inventory per
    /// frame parses the page again.
    level_cache: Option<LevelCache>,
    /// The four level directions' availability for the last selection, so a repaint does not
    /// clone the document and try each restack again.
    restack_cache: Option<RestackCache>,
}

impl ObjectSelection {
    pub fn count(&self) -> usize {
        self.selected.len()
    }

    /// The page and index of the one picture selected as an object, the way a single picture is selected.
    pub(crate) fn single_image(&self) -> Option<(usize, usize)> {
        if self.pending.is_some() {
            return None;
        }
        match (self.page, self.selected.as_slice()) {
            (Some(page), [only]) if only.target.kind == ObjectKind::Image => Some((page, only.target.index)),
            _ => None,
        }
    }

    pub(crate) fn target_at(&self, index: usize) -> Option<ObjectTarget> {
        self.selected.get(index).map(|o| o.target)
    }

    /// Select the inline vector graphic `index` of `page` alone, as a press on it does: it has no
    /// single-object tool of its own. Nothing changes when the page's objects can't be listed.
    pub(crate) fn select_graphic(&mut self, doc: &Document, page: usize, index: usize) {
        let Ok(objects) = self.inventory(doc, page) else { return };
        let Some(object) = objects.into_iter().find(|o| o.target == ObjectTarget { kind: ObjectKind::Graphic, index }) else { return };
        self.clear();
        self.page = Some(page);
        self.selected.push(object);
    }

    /// Select the objects of `page` that `keep` takes as the current selection, for a test of what
    /// Copy and Cut do with it.
    #[cfg(test)]
    pub(crate) fn select_for_test(&mut self, doc: &Document, page: usize, keep: impl Fn(&EditableObject) -> bool) {
        let Ok(objects) = self.inventory(doc, page) else { return };
        self.clear();
        self.page = Some(page);
        self.selected = objects.into_iter().filter(|o| keep(o)).collect();
        self.generation = Some(doc.object_inventory_generation());
    }

    pub(crate) fn page(&self) -> Option<usize> {
        self.page
    }

    /// Keep the selection across a restack: the edit only moves the drawings in the page's paint
    /// order, so the same objects are remapped by their unchanged geometry and text. `moved` says
    /// where the engine put each one, which decides between objects that look alike.
    pub(crate) fn keep_after_restack(&mut self, moved: &[(ObjectTarget, ObjectTarget)], generation: u64) {
        if !self.selected.is_empty() {
            self.pending = Some(self.selected.clone());
            self.moved = moved.to_vec();
            self.moved_generation = Some(generation);
        }
    }

    /// The page and references of the objects selected together, if any: what Copy and Cut take.
    /// While a remap is pending, the old targets must not reach commands before `prepare` applies it.
    pub(crate) fn selection(&self) -> Option<(usize, Vec<ObjectTarget>)> {
        if self.pending.is_some() {
            return None;
        }
        self.page.filter(|_| !self.selected.is_empty()).map(|page| (page, self.selected.iter().map(|o| o.target).collect()))
    }

    /// [`Self::selection`] only when the stored references still belong to the document's current
    /// object-inventory generation: a layer change or edit after the listing makes their indexes
    /// stale.
    pub(crate) fn current_selection(&self, doc: &Document) -> Option<(usize, Vec<ObjectTarget>)> {
        if self.pending.is_some() || self.generation != Some(doc.object_inventory_generation()) {
            return None;
        }
        self.selection()
    }

    /// Select what a paste added to `page`, as Acrobat selects pasted objects: the objects of
    /// `after` (the page's inventory with the paste) that `before` (without it) didn't have. They
    /// are taken at the next `prepare`, which sees the new document generation.
    pub(crate) fn select_pasted(&mut self, page: usize, before: &[EditableObject], after: Vec<EditableObject>, generation: (u64, u64)) {
        let same = |a: &EditableObject, b: &EditableObject| {
            a.target.kind == b.target.kind
                && a.content_type == b.content_type
                && a.text == b.text
                && a.rect.iter().zip(b.rect).all(|(x, y)| (x - y).abs() < 0.01)
        };
        let mut old: Vec<&EditableObject> = before.iter().collect();
        let added: Vec<_> = after
            .into_iter()
            .filter(|o| match old.iter().position(|b| same(b, o)) {
                Some(i) => {
                    old.swap_remove(i);
                    false
                }
                None => true,
            })
            .collect();
        self.clear();
        if !added.is_empty() && added.len() <= MAX_MOVE_OBJECTS {
            self.page = Some(page);
            self.pending = Some(added);
            self.pending_generation = Some(generation);
        }
    }

    /// The pictures the menu of picture `hit` on `page` acts on: all those selected together when it
    /// is one of them, else it alone.
    pub(crate) fn pictures_selected(&self, images: &[pdfcraft_engine::PageImage], page: usize, hit: usize) -> Vec<usize> {
        let selected: Vec<usize> = self
            .selection()
            .filter(|(on, _)| *on == page)
            .map(|(_, targets)| targets.into_iter().filter(|t| t.kind == ObjectKind::Image && t.index < images.len()).map(|t| t.index).collect())
            .unwrap_or_default();
        if selected.contains(&hit) { selected } else { vec![hit] }
    }

    /// Edit text's input is blocked: a dialog, the palette, another window or another tab has it.
    pub(crate) fn input_blocked(&self) -> bool {
        self.input_blocked
    }

    /// The objects selected together are on `page`: the hover outlines of what lies under them wait.
    pub(crate) fn holds(&self, page: usize) -> bool {
        self.page == Some(page) && !self.selected.is_empty()
    }

    /// A preview belongs to the active, focused document. Returning from another tab or a
    /// modal must not turn a release that happened elsewhere into a document edit.
    pub fn set_input_blocked(&mut self, blocked: bool) {
        self.input_blocked = blocked;
    }

    /// Forget the selection.
    pub(crate) fn clear(&mut self) {
        self.page = None;
        self.selected.clear();
        self.pending = None;
        self.pending_generation = None;
        self.pending_by_geometry = false;
        self.pending_page_object = None;
        self.pending_by_index = false;
        self.pending_move = false;
        self.moved.clear();
        self.moved_generation = None;
        self.select_paragraph = None;
    }

    /// Select paragraph `block` of `page` as an object at the next `prepare`, as Acrobat does
    /// when Esc leaves a text box: the box is then selected, so Delete removes it, the arrow keys
    /// move it and its frame drags it, without aiming for the frame.
    pub(crate) fn select_paragraph_next(&mut self, page: usize, block: usize) {
        self.select_paragraph = Some((page, block));
    }

    pub fn prepare(&mut self, doc: &Document, enabled: bool) {
        if !enabled {
            self.clear();
            return;
        }
        let key = doc.object_inventory_generation();
        if self.generation != Some(key) || self.pending_by_geometry {
            self.cache.clear();
            self.recent.clear();
            self.placed_pages.clear();
            self.level_cache = None;
            self.restack_cache = None;
            let expected = self.pending.take();
            let pending_generation = self.pending_generation.take();
            let pending_by_geometry = std::mem::take(&mut self.pending_by_geometry);
            let pending_page_object = self.pending_page_object.take();
            let _ = std::mem::take(&mut self.pending_by_index);
            let _ = std::mem::take(&mut self.pending_move);
            let mapping_generation = self.moved_generation.take();
            let mapping_expired = mapping_generation.is_some() && mapping_generation != Some(doc.content_generation());
            let moved = if mapping_generation == Some(doc.content_generation()) {
                std::mem::take(&mut self.moved)
            } else {
                self.moved.clear();
                Vec::new()
            };
            let remapped = self.page.zip(expected).and_then(|(page, expected)| {
                if mapping_expired {
                    return None;
                }
                if pending_by_geometry && doc.page_objects().and_then(|objects| objects.get(page).copied()) != pending_page_object {
                    return None;
                }
                let inventory = doc.editable_objects(page).ok()?;
                let moved_graphics = self.generation.and_then(|(source, source_visibility)| doc.moved_graphics(page, source, source_visibility));
                let mut out = Vec::new();
                for old in expected {
                    let moved_target = (old.target.kind == ObjectKind::Graphic).then(|| {
                        moved_graphics
                            .and_then(|map| map.iter().find(|(old_index, _)| *old_index == old.target.index))
                            .and_then(|(_, new_index)| *new_index)
                    });
                    // Where a restack put it, when that is still what it looks like.
                    let placed = moved.iter().find(|(from, _)| *from == old.target).and_then(|(_, to)| {
                        inventory.iter().find(|o| {
                            o.target == *to
                                && o.content_type == old.content_type
                                && o.text == old.text
                                && o.rect.iter().zip(old.rect).all(|(a, b)| (a - b).abs() < 0.01)
                        })
                    });
                    if let Some(object) = placed {
                        if out.iter().any(|o: &EditableObject| o.target == object.target) {
                            return None;
                        }
                        out.push(object.clone());
                        continue;
                    }
                    let mut matches = inventory.iter().filter(|o| {
                        let near = |r: [f64; 4]| o.rect.iter().zip(r).all(|(a, b)| (a - b).abs() < 0.01);
                        if old.target.kind == ObjectKind::Graphic {
                            // Post-paste references belong to this exact inventory generation.
                            if pending_generation == Some(key) {
                                return o.target == old.target && o.content_type == old.content_type && near(old.rect);
                            }
                            // A handoff around a text edit has no move report: only unchanged
                            // geometry can find the clicked graphic, never its old index.
                            if pending_by_geometry {
                                return o.target.kind == ObjectKind::Graphic
                                    && o.content_type == old.content_type
                                    && o.text == old.text
                                    && near(old.rect);
                            }
                            // A graphic is found again only through the verified report of the edit:
                            // its index, or the box it was listed with, is not its identity.
                            return moved_target.flatten().is_some_and(|index| o.target == ObjectTarget { kind: ObjectKind::Graphic, index });
                        }
                        o.target.kind == old.target.kind && o.content_type == old.content_type && o.text == old.text && near(old.rect)
                    });
                    let object = matches.next()?;
                    if matches.next().is_some() || out.iter().any(|o: &EditableObject| o.target == object.target) {
                        return None;
                    }
                    out.push(object.clone());
                }
                Some(out)
            });
            if let Some(objects) = remapped {
                self.selected = objects;
            } else {
                self.clear();
            }
            self.generation = Some(key);
        } else {
            // A refused edit keeps the generation and the original selection.
            self.pending = None;
            self.pending_generation = None;
            self.pending_by_geometry = false;
            self.pending_page_object = None;
            self.pending_by_index = false;
            self.pending_move = false;
            self.moved.clear();
            self.moved_generation = None;
        }
        if let Some((page, block)) = self.select_paragraph.take()
            && let Ok(objects) = self.inventory(doc, page)
            && let Some(object) = objects.into_iter().find(|o| o.target == ObjectTarget { kind: ObjectKind::Text, index: block })
        {
            self.clear();
            self.page = Some(page);
            self.selected.push(object);
        }
    }

    /// The move of the whole selection by `offset` (user space). The selection follows it.
    fn move_by(&mut self, doc: &Document, page: usize, offset: [f64; 2]) -> Edit {
        let crop = doc.info.pages.get(page).map(|p| p.crop.map(f64::from));
        let mut expected = self.selected.clone();
        for object in &mut expected {
            object.rect = [object.rect[0] + offset[0], object.rect[1] + offset[1], object.rect[2] + offset[0], object.rect[3] + offset[1]];
            // A graphic is listed cut to the crop box.
            if object.target.kind == ObjectKind::Graphic
                && let Some(crop) = crop
            {
                let r = object.rect;
                let cut = [r[0].max(crop[0]), r[1].max(crop[1]), r[2].min(crop[2]), r[3].min(crop[3])];
                if cut[2] > cut[0] && cut[3] > cut[1] {
                    object.rect = cut;
                }
            }
        }
        self.pending_generation = None;
        self.pending_by_geometry = false;
        self.pending_by_index = false;
        self.pending_move = true;
        self.pending = Some(expected);
        Edit::MoveObjects { page, objects: self.selected.iter().map(|o| o.target).collect(), offset }
    }

    /// The objects of `page` that can be selected together, as `doc.editable_objects` lists them,
    /// and the page's image-to-added mapping, or why they can't be.
    /// [`Self::inventory`] for a caller that is not the selection: cached by page and edit
    /// generation, so a repaint does not read the page again and an edit still refreshes it.
    pub(crate) fn level_inventory(&mut self, doc: &Document, page: usize) -> Result<(Vec<EditableObject>, HashMap<usize, usize>), String> {
        let generation = doc.edit_generation();
        if let Some(cache) = &self.level_cache
            && cache.page == page
            && cache.generation == generation
        {
            return cache.result.clone();
        }
        let result = doc.editable_objects(page).map(|objects| {
            let added_images: HashMap<usize, usize> = doc.added_image_indexes(page).into_iter().collect();
            (objects, added_images)
        });
        self.level_cache = Some(LevelCache { page, generation, result: result.clone() });
        result
    }

    /// What restacking `targets` of `page` in each level direction would do, cached
    /// by document, edit generation, modification permission, page and targets.
    pub(crate) fn restack_outcomes(&mut self, doc: &Document, page: usize, targets: &[ObjectTarget]) -> [RestackOutcome; 4] {
        let generation = doc.edit_generation();
        let modification = doc.allows_modification();
        if let Some(cache) = &self.restack_cache
            && cache.doc == doc.id
            && cache.generation == generation
            && cache.modification == modification
            && cache.page == page
            && cache.targets == targets
        {
            return cache.outcomes;
        }
        let outcomes =
            [Restack::Front, Restack::Forward, Restack::Backward, Restack::Back].map(|direction| doc.restack_outcome(page, targets, direction));
        self.restack_cache = Some(RestackCache { doc: doc.id, generation, modification, page, targets: targets.to_vec(), outcomes });
        outcomes
    }

    pub(crate) fn inventory(&mut self, doc: &Document, page: usize) -> Result<Vec<EditableObject>, String> {
        let key = doc.object_inventory_generation();
        self.recent.retain(|p| *p != page);
        self.recent.push(page);
        if self.cache.get(&page).is_none_or(|(at, ..)| *at != key) {
            // The page scrolled into view, or the document or layer visibility changed since it
            // was listed.
            while self.recent.len() > CACHED_PAGES {
                let Some(index) = self.recent.iter().position(|p| *p != page && !self.placed_pages.contains(p)) else { break };
                let oldest = self.recent.remove(index);
                self.cache.remove(&oldest);
            }
            let inventory = doc.object_inventory(page);
            let omitted = inventory.as_ref().is_ok_and(|inventory| inventory.graphics_omitted);
            let objects = inventory.map(|inventory| inventory.objects).map_err(|e| e.to_string());
            self.omitted.insert(page, (key, omitted));
            self.cache.insert(page, (key, objects, omitted));
        }
        self.cache.get(&page).map(|(_, inventory, _)| inventory.clone()).unwrap_or_else(|| Err("the page's objects can't be listed".into()))
    }

    /// Keep this pass's placed pages in the inventory cache even when there are more than
    /// [`CACHED_PAGES`], so walking them in order does not evict the next page each pass.
    pub(crate) fn set_placed_pages(&mut self, pages: &[PlacedPage]) {
        self.placed_pages.clear();
        self.placed_pages.extend(pages.iter().map(|placed| placed.page));
        self.placed_pages.sort_unstable();
        self.placed_pages.dedup();
    }

    /// Whether the cached inventory of `page` for `key` omits its vector graphics.
    pub(crate) fn graphics_omitted(&self, page: usize, key: (u64, u64)) -> bool {
        self.omitted.get(&page).is_some_and(|(at, omitted)| *at == key && *omitted)
    }
}

fn screen(xf: &PageXform, info: &DocInfo, page: usize, object: &EditableObject) -> Rect {
    xf.user_rect(info, page, object.rect.map(|v| v as f32))
}

fn single(session: &PageSession, page: usize) -> Option<ObjectTarget> {
    if let Some((_, index)) = session.content.selected.filter(|(p, _)| *p == page) {
        Some(ObjectTarget { kind: ObjectKind::Added, index })
    } else if let Some(s) = session.image_selection.as_ref().filter(|s| s.page == page) {
        Some(ObjectTarget { kind: ObjectKind::Image, index: s.index })
    } else {
        session.line_editor.as_ref().filter(|e| e.page == page).map(|e| ObjectTarget { kind: ObjectKind::Text, index: e.block })
    }
}

fn leave_single(session: &mut PageSession) {
    session.content.selected = None;
    session.image_selection = None;
    session.line_editor = None;
}

/// ⌘A in Edit a PDF: every object on the current page selected together, as Acrobat selects
/// them (paragraphs, pictures and added content), instead of the page's text. A page whose
/// objects can't be selected together, or has too many, says so and keeps what was selected.
pub(crate) fn select_all(view: &mut DocView, doc: &Document) {
    let page = view.current();
    let session = &mut view.session;
    let inventory = session.objects.inventory(doc, page);
    if session.objects.graphics_omitted(page, doc.object_inventory_generation()) {
        session.objects.notice =
            Some(tl!("Some vector artwork on this page could not be listed, so only its text and images can be selected.").into());
        return;
    }
    match inventory {
        Ok(objects) if objects.len() > MAX_MOVE_OBJECTS => session.objects.notice = Some(tl!("Select at most 10000 objects at a time.").into()),
        Ok(objects) => {
            session.objects.clear();
            if !objects.is_empty() {
                leave_single(session);
                session.objects.page = Some(page);
                session.objects.selected = objects;
            }
        }
        Err(_) => session.objects.notice = Some(tl!("This page contains objects that cannot be selected together.").into()),
    }
}

/// The object under `p` among the page's `objects`: added content over text over pictures, so a
/// page-sized background picture does not hide editable labels or added notes, and within each
/// kind the last, as the single-item tools take it. Inline vector graphics come after those three,
/// and the smallest of them holding the point is taken, an icon before the group around it.
fn object_at(xf: &PageXform, info: &DocInfo, page: usize, objects: &[EditableObject], p: Pos2) -> Option<ObjectTarget> {
    [ObjectKind::Added, ObjectKind::Text, ObjectKind::Image]
        .into_iter()
        .find_map(|kind| objects.iter().rev().find(|o| o.target.kind == kind && screen(xf, info, page, o).expand(2.0).contains(p)))
        .map(|o| o.target)
        .or_else(|| {
            selectable_graphics(info, page, objects)
                .enumerate()
                .filter(|(_, o)| screen(xf, info, page, o).expand(2.0).contains(p))
                .min_by(|(ia, a), (ib, b)| user_area(a.rect).total_cmp(&user_area(b.rect)).then_with(|| ib.cmp(ia)))
                .map(|(_, o)| o.target)
        })
}

/// The page's inline vector graphics a press may select. The engine's inventory already leaves out
/// solid page-sized backgrounds, so a graphic it lists is selectable even when its box spans the
/// page (a diagonal rule, say); a click on blank space still reaches nothing.
fn selectable_graphics<'a>(_info: &'a DocInfo, _page: usize, objects: &'a [EditableObject]) -> impl Iterator<Item = &'a EditableObject> {
    objects.iter().filter(|o| o.target.kind == ObjectKind::Graphic)
}

/// A user-space box's area, to pick the smallest graphic under a point.
fn user_area(rect: [f64; 4]) -> f64 {
    (rect[2] - rect[0]).max(0.0) * (rect[3] - rect[1]).max(0.0)
}

/// A press with Shift or ⌘ at `p` on `page`, whatever lies there: the object under it among the
/// page's objects joins the objects selected together or leaves them. Returns whether the press was
/// taken: by that toggle, by the notice that text being typed must be finished first, or by the
/// notice that the page's objects can't be selected together. `false` where no object lies (the
/// press starts an area selection that adds to them) and off the page.
pub(crate) fn modified_press_at(session: &mut PageSession, doc: &Document, info: &DocInfo, page: usize, xf: &PageXform, p: Pos2) -> bool {
    let objects = match modified_target(session, doc, page, xf, p) {
        ModifiedTarget::None => return false,
        ModifiedTarget::Refused(notice) => {
            session.objects.notice = Some(notice.into());
            return true;
        }
        ModifiedTarget::Objects(objects) => objects,
    };
    let Some(object) = object_at(xf, info, page, &objects, p).and_then(|t| objects.iter().find(|o| o.target == t)) else {
        return false;
    };
    if session.objects.page != Some(page) {
        let single = single(session, page).and_then(|t| objects.iter().find(|o| o.target == t)).cloned();
        session.objects.clear();
        session.objects.page = Some(page);
        session.objects.selected.extend(single);
    }
    let s = &mut session.objects;
    if let Some(index) = s.selected.iter().position(|o| o.target == object.target) {
        s.selected.remove(index);
    } else if s.selected.len() < MAX_MOVE_OBJECTS {
        s.selected.push(object.clone());
    } else {
        s.notice = Some(tl!("Select at most 10000 objects at a time.").into());
    }
    leave_single(session);
    session.pending_page = Some((page, None));
    true
}

/// A press with Shift or ⌘ on an object of its page: the object joins the selection or leaves it.
/// Called before the families' handlers, since a modified press is the objects' whatever lies under it.
/// Returns whether the press was taken.
// PLAN: contract A-6 gives `Option<Edit>`; a modified press never makes an edit and the caller needs to know it was taken
pub(crate) fn modified_press(session: &mut PageSession, doc: &Document, info: &DocInfo, press: &PagePress, geo: PageGeometry<'_>) -> bool {
    let Some(xf) = session.page_xform(press.page, geo) else { return false };
    match press.phase {
        PressPhase::Down { start, .. } => modified_press_at(session, doc, info, press.page, &xf, start.origin),
        // The rest of a press its Down took is the toggle's too: its release is no click on what lies under it
        // (a click on added text would open it for typing).
        _ => press.phase.start().is_some_and(|start| match modified_target(session, doc, press.page, &xf, start.origin) {
            ModifiedTarget::None => false,
            ModifiedTarget::Refused(_) => true,
            ModifiedTarget::Objects(objects) => object_at(&xf, info, press.page, &objects, start.origin).is_some(),
        }),
    }
}

/// What a modified press at `p` on `page` meets: nothing it takes (off the page), a refusal with its
/// notice, or the page's objects to toggle one of.
enum ModifiedTarget {
    None,
    Refused(&'static str),
    Objects(Vec<EditableObject>),
}

fn modified_target(session: &mut PageSession, doc: &Document, page: usize, xf: &PageXform, p: Pos2) -> ModifiedTarget {
    if !xf.rect.contains(p) {
        return ModifiedTarget::None;
    }
    if session.content.draft.is_some() || session.line_editor.as_ref().is_some_and(|e| e.has_changes()) {
        return ModifiedTarget::Refused(tl!("Finish or discard the text being edited before selecting several objects."));
    }
    match session.objects.inventory(doc, page) {
        Ok(objects) => ModifiedTarget::Objects(objects),
        Err(_) => ModifiedTarget::Refused(tl!("This page contains objects that cannot be selected together.")),
    }
}

/// An area selection begins: the single selections of the families let go. The sweep itself is the
/// press's span, read from each pass's press phase.
pub(crate) fn begin_marquee(session: &mut PageSession, mods: Mods) -> Option<Edit> {
    let edit = super::edit_text_ui::take_paragraph_edit(session);
    leave_single(session);
    session.objects.marquee_mods = mods;
    edit
}

/// The swept rectangle on screen while the press `phase` drags, whatever it started from.
pub(crate) fn marquee_rect(phase: &PressPhase) -> Option<Rect> {
    match phase {
        PressPhase::DragStart { start, pos, .. } | PressPhase::Drag { start, pos, .. } => Some(Rect::from_two_pos(start.origin, *pos)),
        _ => None,
    }
}

/// The area selection that began at `start` ends at `pos`: what it swept becomes the selection as its mode
/// says (Shift adds, ⌘ or Ctrl toggles, none replaces), when it is over 3 points each way. A smaller sweep
/// (a click) sweeps nothing: it clears the selection, or with Shift or ⌘ leaves it as it was. A double click
/// within 3 points clears. More than [`MAX_MOVE_OBJECTS`] keeps the selection and says so.
pub(crate) fn end_marquee(
    session: &mut PageSession,
    doc: &Document,
    info: &DocInfo,
    start: PressStart,
    mods: Mods,
    pos: Pos2,
    geo: PageGeometry<'_>,
) {
    let Some((page, xf)) = session.page_xforms(geo).into_iter().find(|(_, xf)| xf.rect.contains(start.origin)) else { return };
    let start_mods = std::mem::take(&mut session.objects.marquee_mods);
    let mods = Mods {
        shift: start_mods.shift || mods.shift,
        cmd: start_mods.cmd || mods.cmd,
        ctrl: start_mods.ctrl || mods.ctrl,
        alt: start_mods.alt || mods.alt,
    };
    let base = session.objects.selection().filter(|(on, _)| *on == page).map(|(_, targets)| targets).unwrap_or_default();
    let mut sweep = MarqueeSelect::begin(start.origin, mods, base);
    sweep.update(pos);
    let rect = sweep.rect();
    if start.clicks >= 2 && rect.min.distance(rect.max) <= 3.0 {
        session.objects.clear();
        return;
    }
    let Ok(objects) = session.objects.inventory(doc, page) else {
        session.objects.clear();
        return;
    };
    let area = rect.intersect(xf.rect);
    let sweeps = area.width() > 3.0 && area.height() > 3.0;
    let items = objects.iter().filter(|_| sweeps).map(|o| (o.target, screen(&xf, info, page, o)));
    let targets = sweep.selection(items);
    if targets.len() > MAX_MOVE_OBJECTS {
        session.objects.notice = Some(tl!("Select at most 10000 objects at a time.").into());
        return;
    }
    let selected: Vec<EditableObject> = targets.iter().filter_map(|t| objects.iter().find(|o| o.target == *t).cloned()).collect();
    session.objects.clear();
    if !selected.is_empty() {
        session.objects.page = Some(page);
        session.objects.selected = selected;
    }
}

/// The four strips round `r` (screen, a paragraph open for typing) where a press would otherwise
/// close the paragraph: just outside the text, up to the frame's reach.
fn frame_band(r: Rect) -> [Rect; 4] {
    let inner = r.expand(2.0);
    let outer = r.expand(2.0 + crate::edit_text_ui::FRAME_REACH);
    [
        Rect::from_min_max(outer.min, Pos2::new(outer.max.x, inner.min.y)),
        Rect::from_min_max(Pos2::new(outer.min.x, inner.max.y), outer.max),
        Rect::from_min_max(Pos2::new(outer.min.x, inner.min.y), Pos2::new(inner.min.x, inner.max.y)),
        Rect::from_min_max(Pos2::new(inner.max.x, inner.min.y), Pos2::new(outer.max.x, inner.max.y)),
    ]
}

/// `rect` (screen) as a closed path in document units, through the canvas's view.
fn outline_path(body: &PageBody<'_>, rect: Rect) -> BezPath {
    let [a, b, c, d] = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()].map(|p| body.view.to_doc(p));
    let mut path = BezPath::new();
    path.move_to(a);
    path.line_to(b);
    path.line_to(c);
    path.line_to(d);
    path.close_path();
    path
}

/// The paragraph open for typing on `page` with no changes yet: its frame takes hold of the box.
fn open_block(session: &PageSession, page: usize) -> Option<usize> {
    session.line_editor.as_ref().filter(|e| e.page == page && !e.has_changes()).map(|e| e.block)
}

/// The controls of the objects selected together on each page shown: an outline per object (and one
/// round them all when there are several), a part per object that a drag moves, and the frame band
/// of the paragraph open for typing, and with `graphics` (the document, under Edit text & images on a page that may change) the faint
/// outlines of the inline vector graphics. A drag shows the outlines offset by this pass's `presses` of the parts;
/// its release is [`objects_press`]'s.
// PLAN: contract A-6 has no `presses` parameter; the live drag offset is read from the pass's presses of the
// parts (pdf-canvas-w9 calls this with the `PagePress`es `PageParts` reported)
pub(crate) fn object_controls(
    ui: &mut Ui,
    body: &PageBody<'_>,
    session: &mut PageSession,
    graphics: Option<&Document>,
    info: &DocInfo,
    presses: &[PagePress],
    geo: PageGeometry<'_>,
) -> Option<Edit> {
    for placed in body.pages {
        let page = placed.page;
        let xf = geo.xform_of(placed);
        if let Some(doc) = graphics {
            graphic_outlines(ui, body, session, doc, info, placed, geo);
        }
        let s = &session.objects;
        if s.page != Some(page) || s.selected.is_empty() {
            continue;
        }
        let offset = presses
            .iter()
            .filter(|p| p.page == page && matches!(p.owner, Owner::Objects { .. } | Owner::Frame { .. } | Owner::Graphic { .. }))
            .find_map(|p| match &p.phase {
                PressPhase::DragStart { start, pos, .. } | PressPhase::Drag { start, pos, .. } => Some(*pos - start.origin),
                _ => None,
            })
            .unwrap_or(Vec2::ZERO);
        let rects: Vec<Rect> = s.selected.iter().map(|o| screen(&xf, info, page, o)).collect();
        let shown: Vec<BezPath> = rects.iter().map(|r| outline_path(body, r.translate(offset))).collect();
        selected_outline(ui, body.rect, tl!("Selected object"), &shown);
        if rects.len() > 1 {
            let union = rects.iter().fold(Rect::NOTHING, |u, r| u.union(*r)).translate(offset).expand(4.0);
            let group = [outline_path(body, union)];
            SelectionOutline::faint(tl!("Selected objects"), &group).color(accent_ink(ui, 1.0)).show_at(ui, body.rect);
        }
        // One inline vector graphic selected alone resizes by its handles, as a picture does: the corners keep its
        // proportions and a side stretches its one axis. Moving stays the selection's drag.
        let single = match s.selected.as_slice() {
            [object] if object.target.kind == ObjectKind::Graphic => Some(object.clone()),
            _ => None,
        };
        if offset == Vec2::ZERO
            && !session.objects.input_blocked()
            && let Some(object) = single
        {
            let (edit, discard) = graphic_box(ui, body, placed, &xf, info, &object);
            if discard {
                session.objects.selected.clear();
                session.objects.pending = None;
                return None;
            }
            if let Some(edit) = edit {
                // The resized graphic stays selected: it is found again by its new box.
                let mut expected = object;
                if let Edit::ResizePageGraphic { rect, .. } = &edit {
                    expected.rect = *rect;
                }
                session.objects.pending = Some(vec![expected]);
                session.objects.pending_generation = None;
                session.objects.pending_by_geometry = false;
                session.objects.pending_by_index = true;
                return Some(edit);
            }
        }
    }
    None
}

/// The faint outlines of the inline vector graphics `placed` shows, as the pictures beside them have: they say a
/// graphic is there to select, though it has no tool of its own. Past `MAX_OUTLINES` graphics only the selected ones
/// are boxed, by their selection outline.
fn graphic_outlines(
    ui: &mut Ui,
    body: &PageBody<'_>,
    session: &mut PageSession,
    doc: &Document,
    info: &DocInfo,
    placed: &PlacedPage,
    geo: PageGeometry<'_>,
) {
    let page = placed.page;
    let xf = &geo.xform_of(placed);
    let clip = xf.rect.intersect(geo.viewport);
    if xf.rect.width() < MIN_OUTLINE_PAGE_WIDTH {
        return;
    }
    let Ok(objects) = session.objects.inventory(doc, page) else { return };
    let selected = |o: &EditableObject| session.objects.page == Some(page) && session.objects.selected.iter().any(|s| s.target == o.target);
    let graphics: Vec<&EditableObject> = selectable_graphics(info, page, &objects).collect();
    if graphics.is_empty() || graphics.len() > crate::tools::edit_text_ui::MAX_OUTLINES {
        return;
    }
    let paths: Vec<BezPath> = graphics.into_iter().filter(|o| !selected(o)).map(|o| outline_path(body, screen(xf, info, page, o))).collect();
    if !paths.is_empty() {
        // The colour and clip the paragraphs' faint outlines have, so every unselected object reads the same.
        let _ = SelectionOutline::faint(tl!("Graphics"), &paths).color(neutral_ink(ui)).show_at(ui, clip);
    }
}

/// The resize box of the one selected inline vector graphic `object` on `placed`: its corner and side handles, no
/// rotation, no inside move. The resize it commits, as one edit.
fn graphic_box(
    ui: &mut Ui,
    body: &PageBody<'_>,
    placed: &PlacedPage,
    xf: &PageXform,
    info: &DocInfo,
    object: &EditableObject,
) -> (Option<Edit>, bool) {
    use craft::behavior::EditEvent;
    use craft::behavior::geometry::{BoxAllow, BoxRules, BoxState, ScaleRule, TransformMode};
    use craft::behavior::kurbo::{Point, Rect as DocRect};
    use craft::draw::ui::transform::{RotateZone, TransformBox};
    use craft::ui::contract::Bind;
    let page = placed.page;
    let view = &body.view;
    // A corner resize preserves the proportions of the effective painted geometry: clips that
    // move with the graphic limit it, while a fixed crop keeps the full painted bounds.
    let painted = object.resize_rects.iter().copied().reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
    let box_rect = painted.unwrap_or(object.rect);
    let r = xf.user_rect(info, page, box_rect.map(|v| v as f32));
    let quad = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()].map(|p| view.to_doc(p));
    let bounds = |q: &[Point; 4]| {
        let (xs, ys) = (q.iter().map(|p| p.x), q.iter().map(|p| p.y));
        DocRect::new(
            xs.clone().fold(f64::INFINITY, f64::min),
            ys.clone().fold(f64::INFINITY, f64::min),
            xs.fold(f64::NEG_INFINITY, f64::max),
            ys.fold(f64::NEG_INFINITY, f64::max),
        )
    };
    let start = bounds(&quad);
    // A side may not shrink past a screen pixel, so a handle cannot turn the box inside out.
    let least = 1.0 / (placed.scale.max(1e-6) * f64::from(ui.ctx().pixels_per_point()).max(1e-6));
    let rules = BoxRules::in_mode(TransformMode::Free)
        .with_scale(ScaleRule::Corners)
        .with_allow(BoxAllow::new(false, false, false).with_warp(false))
        .with_min_side(least);
    let shown = TransformBox::new(tl!("Graphic"), Bind::given(BoxState::new(quad, start.center())), start, 0.0)
        .rules(rules)
        .reference_point(false)
        .rotate_zone(RotateZone::Knob)
        .inside_moves(false)
        .session_arrows(false)
        .show_at(ui, body.rect);
    let Some(after) = shown.edit.events.iter().find_map(|event| match event {
        EditEvent::Commit { after, .. } => Some(after.quad),
        _ => None,
    }) else {
        return (None, shown.discard);
    };
    let b = bounds(&after);
    let (a, c) = (view.to_screen(Point::new(b.x0, b.y0)), view.to_screen(Point::new(b.x1, b.y1)));
    let rect = user_box(xf, info, page, Rect::from_two_pos(a, c));
    // The handles were drawn from `box_rect` (the painted members), so a drag back to the
    // cropped visible box is still a real change.
    let moved = rect.iter().zip(box_rect).any(|(x, y)| (x - y).abs() > 1e-3);
    ((moved && rect[2] > rect[0] && rect[3] > rect[1]).then_some(Edit::ResizePageGraphic { page, index: object.target.index, rect }), shown.discard)
}

/// A screen rectangle as a user-space box on `page` (the page's own axes; crop, rotation and UserUnit handled by the
/// page info).
fn user_box(xf: &PageXform, info: &DocInfo, page: usize, r: Rect) -> [f64; 4] {
    let Some(p) = info.pages.get(page) else { return [0.0; 4] };
    let (a, b) = (xf.screen_to_view(r.min), xf.screen_to_view(r.max));
    let (u, v) = (p.view_to_user(a.0, a.1), p.view_to_user(b.0, b.1));
    [f64::from(u[0].min(v[0])), f64::from(u[1].min(v[1])), f64::from(u[0].max(v[0])), f64::from(u[1].max(v[1]))]
}

/// The parts of the objects selected together on each page shown: one per object that a drag moves, and the frame
/// band of the paragraph open for typing. [`object_controls`] draws their outlines and [`objects_press`] takes their
/// presses.
pub(crate) fn page_parts(
    out: &mut Vec<PagePart>,
    session: &mut PageSession,
    doc: &Document,
    info: &DocInfo,
    pages: &[PlacedPage],
    geo: PageGeometry<'_>,
) {
    session.objects.set_placed_pages(pages);
    for placed in pages {
        let page = placed.page;
        let xf = geo.xform_of(placed);
        // A frame press selects the paragraph on Down. Keep the same parts available until its
        // release so the press machine can deliver the rest of the drag to its original owner.
        let selected_block = (session.objects.page == Some(page) && session.objects.selected.len() == 1)
            .then(|| session.objects.selected.first())
            .flatten()
            .filter(|object| object.target.kind == ObjectKind::Text)
            .map(|object| object.target.index);
        if let Some(block) = open_block(session, page).or(selected_block)
            && let Ok(objects) = session.objects.inventory(doc, page)
            && let Some(object) = objects.iter().find(|o| o.target == ObjectTarget { kind: ObjectKind::Text, index: block })
        {
            out.extend(frame_band(screen(&xf, info, page, object)).into_iter().enumerate().filter_map(|(side, band)| {
                let band = band.intersect(placed.rect);
                band.is_positive()
                    .then(|| PagePart::new(Owner::Frame { block, side }, page, HitShape::Rect(band), PageLayer::Handle).cursor(CursorIcon::Move))
            }));
        }
        // The page's inline vector graphics, under its text and pictures: the larger first, so a small icon stacks
        // over the group around it and takes the press.
        if let Ok(objects) = session.objects.inventory(doc, page) {
            let mut graphics: Vec<&EditableObject> = selectable_graphics(info, page, &objects).collect();
            graphics.sort_by(|a, b| user_area(b.rect).total_cmp(&user_area(a.rect)));
            out.extend(graphics.into_iter().filter_map(|o| {
                let r = screen(&xf, info, page, o).expand(2.0).intersect(placed.rect);
                r.is_positive().then(|| {
                    PagePart::new(Owner::Graphic { index: o.target.index }, page, HitShape::Rect(r), PageLayer::Graphic).cursor(CursorIcon::Move)
                })
            }));
        }
        let s = &session.objects;
        if s.page != Some(page) || s.selected.is_empty() {
            continue;
        }
        out.extend(s.selected.iter().enumerate().map(|(index, o)| {
            PagePart::new(Owner::Objects { index }, page, HitShape::Rect(screen(&xf, info, page, o)), PageLayer::Placed).cursor(CursorIcon::Move)
        }));
    }
}

/// A press of a part [`object_controls`] registered: the objects selected together, or the frame of
/// the paragraph open for typing, which selects its box and moves it. The drag shows the move; the
/// release past 3 points returns it as one edit, and one within 3 changes nothing.
pub(crate) fn objects_press(session: &mut PageSession, doc: &Document, _info: &DocInfo, press: &PagePress, geo: PageGeometry<'_>) -> Option<Edit> {
    let page = press.page;
    match press.phase {
        PressPhase::Down { .. } => {
            // A press on an inline vector graphic selects it alone; a drag from there moves it.
            if let Owner::Graphic { index } = press.owner {
                session.objects.refused_graphic_press = false;
                // A paragraph or added-text box open for typing is applied before the graphic takes
                // the press; simply dropping its editor would lose the passage typed so far.
                // `take_paragraph_edit` keeps the draft for restoration if the engine refuses the edit.
                if session.content.hold_blocked() {
                    session.objects.refused_graphic_press = true;
                    return None;
                }
                let paragraph = if session.line_editor.as_ref().is_some_and(|ed| ed.has_changes()) {
                    super::edit_text_ui::take_paragraph_edit(session)
                } else {
                    None
                };
                let saved_draft = session.content.draft.clone();
                let saved_select_added = session.content.select_added;
                let saved_identity = saved_draft.as_ref().and_then(|saved| {
                    let index = saved.index?;
                    doc.added()
                        .iter()
                        .filter(|a| a.page == saved.page)
                        .nth(index)
                        .filter(|a| matches!(a.content, pdfcraft_engine::AddedContent::Text(_)))
                        .map(|a| a.obj)
                });
                // A paragraph edit is returned for this press alone, so an open draft stays open for its own commit.
                let draft = if paragraph.is_none() && session.content.draft.is_some() { session.content.queue_draft(doc.added()) } else { None };
                if paragraph.is_none()
                    && draft.is_some()
                    && let Some(saved) = saved_draft
                {
                    let page_object = doc.page_objects().and_then(|objects| objects.get(saved.page).copied());
                    session.applied_draft = Some((saved, saved_select_added, saved_identity, page_object));
                }
                let commit = paragraph.or(draft);
                leave_single(session);
                // The deferred selection of a newly finished text belongs to the text editor,
                // not to the graphic that now takes selection; `applied_draft` keeps the saved
                // value for restoration if the commit fails.
                session.content.select_added = None;
                if commit.is_some() {
                    // The edit changes the generation and can insert graphics before the clicked
                    // one: remap by the clicked graphic's geometry, not its old index.
                    let object = session
                        .objects
                        .inventory(doc, page)
                        .ok()
                        .and_then(|objects| objects.into_iter().find(|o| o.target == ObjectTarget { kind: ObjectKind::Graphic, index }));
                    session.objects.clear();
                    if let Some(object) = object {
                        session.objects.page = Some(page);
                        session.objects.pending = Some(vec![object]);
                        session.objects.pending_generation = None;
                        session.objects.pending_by_geometry = true;
                        session.objects.pending_page_object = doc.page_objects().and_then(|objects| objects.get(page).copied());
                    }
                    session.pending_page = Some((page, None));
                    return commit;
                }
                session.objects.select_graphic(doc, page, index);
                session.pending_page = Some((page, None));
            }
            if let Owner::Frame { block, .. } = press.owner {
                let object = session
                    .objects
                    .inventory(doc, page)
                    .ok()
                    .and_then(|objects| objects.into_iter().find(|o| o.target == ObjectTarget { kind: ObjectKind::Text, index: block }));
                let object = object?;
                session.objects.clear();
                session.objects.page = Some(page);
                session.objects.selected.push(object);
                leave_single(session);
                session.pending_page = Some((page, None));
            }
            None
        }
        PressPhase::Release { start, pos, .. } => {
            if start.origin.distance(pos) <= 3.0 || session.pending_edit.is_some() {
                return None;
            }
            // The Down on a graphic was refused while the draft is blocked, so the earlier selection must not move.
            if matches!(press.owner, Owner::Graphic { .. }) && std::mem::take(&mut session.objects.refused_graphic_press) {
                return None;
            }
            let xf = session.page_xform(page, geo)?;
            let (a, b) = (xf.screen_to_view(start.origin), xf.screen_to_view(pos));
            match doc.object_move_offset(page, [f64::from(b.0 - a.0), f64::from(b.1 - a.1)]) {
                Ok(offset) => Some(session.objects.move_by(doc, page, offset)),
                Err(_) => {
                    session.objects.notice = Some(tl!("These objects could not be moved. Select them again and try a smaller move.").into());
                    None
                }
            }
        }
        _ => None,
    }
    // `info` is the page geometry every press handler takes; the move itself needs none.
}

/// An arrow key moves the selected objects, else the selected picture, a point (`far`: ten points), as
/// in Acrobat. `direction` is a unit vector on screen. Nothing while an edit waits to be applied.
pub(crate) fn nudge(session: &mut PageSession, doc: &Document, direction: Vec2, far: bool, geo: PageGeometry<'_>) -> Option<Edit> {
    if session.pending_edit.is_some() {
        return None;
    }
    let image = session.image_selection.as_ref().map(|s| (s.page, s.index));
    let objects = session.objects.page.filter(|_| !session.objects.selected.is_empty());
    if objects.is_some() && session.objects.generation != Some(doc.object_inventory_generation()) {
        return None;
    }
    let page = objects.or(image.map(|(page, _)| page))?;
    let xf = session.page_xform(page, geo)?;
    let step = direction * if far { 10.0 } else { 1.0 };
    // A point on screen, whatever the zoom and the view's rotation: one screen pixel's step in
    // view space, at unit length.
    let c = xf.rect.center();
    let unit = |d: Vec2| {
        let (a, b) = (xf.screen_to_view(c), xf.screen_to_view(c + d));
        let v = egui::vec2(b.0 - a.0, b.1 - a.1);
        if v.length() > 0.0 { v / v.length() } else { Vec2::ZERO }
    };
    let delta = unit(egui::vec2(1.0, 0.0)) * step.x + unit(egui::vec2(0.0, 1.0)) * step.y;
    let offset = doc.object_move_offset(page, [f64::from(delta.x), f64::from(delta.y)]).ok()?;
    if objects.is_some() {
        return Some(session.objects.move_by(doc, page, offset));
    }
    let (page, index) = image?;
    let r = doc.page_images(page).get(index).map(|im| im.rect)?;
    let rect = [r[0] + offset[0], r[1] + offset[1], r[2] + offset[0], r[3] + offset[1]];
    Some(Edit::EditPageImage { page, index, change: pdfcraft_engine::ImageEdit::Move(rect) })
}

/// Delete removes the selected objects, as in Acrobat: a paragraph selected by its frame, or
/// everything an area selection took, goes at once instead of one typed character at a time.
pub(crate) fn delete(session: &PageSession) -> Option<Edit> {
    if session.pending_edit.is_some() {
        return None;
    }
    let (page, targets) = session.objects.selection()?;
    // The selection stays until the edit applies: `prepare` clears it when the document changes,
    // and a refused delete (text used as a clipping path) leaves it selected.
    Edit::delete_objects(page, targets)
}

/// Keep the UI refusal actionable and translated; headless callers retain the detailed error.
pub(crate) fn move_error(error: &pdfcraft_engine::EditError) -> String {
    let detail = error.to_string();
    match detail.as_str() {
        "vertical text cannot be moved in a group" => tl!("Vertical text cannot be moved with this selection.").into(),
        "text used as a clipping path cannot be moved in a group" => tl!("Text used as a clipping path cannot be moved with this selection.").into(),
        _ => tl!("These objects could not be moved. Select them again and try a smaller move.").into(),
    }
}

/// The one edit that gives the pictures `indexes` of `page` their own proportions back; `None` when
/// none of them is out of them.
pub(crate) fn restore_proportions(page: usize, images: &[pdfcraft_engine::PageImage], indexes: &[usize]) -> Option<Edit> {
    let edits: Vec<Edit> = indexes
        .iter()
        .filter_map(|&index| {
            let change = pdfcraft_engine::ImageEdit::Transform(images.get(index)?.restore_proportions()?);
            Some(Edit::EditPageImage { page, index, change })
        })
        .collect();
    (!edits.is_empty()).then(|| Edit::Batch { label: "Restore original proportions".into(), edits })
}

/// The heavy accent outline round each selected object, which sets it apart from the thin neutral boxes of
/// the others. All of `rects` make one path, so one or several selected objects look the same.
pub(crate) fn selected_outline(ui: &mut Ui, area: Rect, label: &str, rects: &[BezPath]) {
    let mut key = BezPath::new();
    for rect in rects {
        key.extend(rect.iter());
    }
    SelectionOutline::solid(label.to_owned(), &[]).key(&key).color(accent_ink(ui, 1.0)).show_at(ui, area);
}

/// The ink of the thin box round an editable object that is not selected: the theme's picture frame grey.
pub(crate) fn neutral_ink(ui: &egui::Ui) -> craft::ui::style::DataColor {
    let [r, g, b, a] = craft::ui::runtime::env::Env::of(ui).tokens.color.line.frame.0;
    craft::ui::style::DataColor::new(egui::Color32::from_rgba_unmultiplied(r, g, b, a))
}

/// The accent as outline ink, for the selection.
pub(crate) fn accent_ink(ui: &egui::Ui, share: f32) -> craft::ui::style::DataColor {
    let [r, g, b, a] = craft::ui::runtime::env::Env::of(ui).tokens.color.accent.indicator.0;
    craft::ui::style::DataColor::new(egui::Color32::from_rgba_unmultiplied(r, g, b, a).gamma_multiply(share))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(kind: ObjectKind, index: usize) -> ObjectTarget {
        ObjectTarget { kind, index }
    }

    /// Several objects are one step, each object once (the engine orders the deletions).
    #[test]
    fn several_objects_delete_in_one_step() {
        let targets = vec![t(ObjectKind::Added, 0), t(ObjectKind::Text, 1), t(ObjectKind::Image, 0), t(ObjectKind::Text, 1)];
        let edit = Edit::delete_objects(0, targets).unwrap();
        let once = [t(ObjectKind::Added, 0), t(ObjectKind::Text, 1), t(ObjectKind::Image, 0)];
        assert!(matches!(&edit, Edit::DeleteObjects { page: 0, objects } if *objects == once), "{edit:?}");
        assert_eq!(edit.label().wording, "Delete content");
    }

    /// Enlarging a graphic past the crop box lists it clipped to the crop box: the selection still
    /// finds it, and the next `prepare` keeps it.
    #[test]
    fn a_graphic_resized_past_the_crop_box_stays_selected() {
        use pdfcraft_cos::{Document as Cos, Object, SaveOptions, write_full};
        let mut session = pdfcraft_engine::Session::new();
        let blank = session.create_blank(300.0, 300.0, 1).unwrap();
        let mut cos = Cos::open(blank).unwrap();
        let page = pdfcraft_model::pages(&cos)[0].obj;
        let content = cos.add(Object::Stream(pdfcraft_cos::Stream::flate(pdfcraft_cos::Dict::new(), b"q 150 150 40 40 re f Q")));
        cos.update_dict(page, |d| {
            d.set(b"Contents".to_vec(), Object::Ref(content));
            d.set(b"CropBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 200.into(), 200.into()]));
        })
        .unwrap();
        let id = session.open_new("crop.pdf", std::sync::Arc::new(write_full(&cos, &SaveOptions::default()).unwrap())).unwrap();

        let mut selection = ObjectSelection::default();
        selection.prepare(session.get(id).unwrap(), true);
        selection.select_graphic(session.get(id).unwrap(), 0, 0);
        assert_eq!(selection.count(), 1);
        let mut expected = selection.selected[0].clone();
        expected.rect = [150.0, 150.0, 210.0, 210.0];
        selection.pending = Some(vec![expected]);
        selection.pending_by_index = true;
        session.apply(id, Edit::ResizePageGraphic { page: 0, index: 0, rect: [150.0, 150.0, 210.0, 210.0] }).unwrap();
        selection.prepare(session.get(id).unwrap(), true);
        assert_eq!(selection.count(), 1, "the resized graphic is still selected");
        assert!(selection.selected[0].rect[2] <= 200.01, "it is listed cut to the crop box: {:?}", selection.selected[0].rect);
        selection.prepare(session.get(id).unwrap(), true);
        assert_eq!(selection.count(), 1, "and the next prepare keeps it");
    }

    /// Moving a graphic partly past the crop box lists it cut to it: the selection finds it, so
    /// the next nudge moves it again.
    #[test]
    fn a_graphic_moved_past_the_crop_box_stays_selected() {
        use pdfcraft_cos::{Document as Cos, Object, SaveOptions, write_full};
        let mut session = pdfcraft_engine::Session::new();
        let blank = session.create_blank(300.0, 300.0, 1).unwrap();
        let mut cos = Cos::open(blank).unwrap();
        let page = pdfcraft_model::pages(&cos)[0].obj;
        let content = cos.add(Object::Stream(pdfcraft_cos::Stream::flate(pdfcraft_cos::Dict::new(), b"q 150 150 40 40 re f Q")));
        cos.update_dict(page, |d| {
            d.set(b"Contents".to_vec(), Object::Ref(content));
            d.set(b"CropBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 200.into(), 200.into()]));
        })
        .unwrap();
        let id = session.open_new("crop.pdf", std::sync::Arc::new(write_full(&cos, &SaveOptions::default()).unwrap())).unwrap();

        let mut selection = ObjectSelection::default();
        selection.prepare(session.get(id).unwrap(), true);
        selection.select_graphic(session.get(id).unwrap(), 0, 0);
        assert_eq!(selection.count(), 1);
        for (step, dx) in [20.0, 5.0].into_iter().enumerate() {
            let edit = selection.move_by(session.get(id).unwrap(), 0, [dx, 0.0]);
            session.apply(id, edit).unwrap();
            selection.prepare(session.get(id).unwrap(), true);
            assert_eq!(selection.count(), 1, "still selected after move {step}");
        }
        assert_eq!(selection.selected[0].target.index, 0);
        assert!((selection.selected[0].rect[2] - 200.0).abs() < 0.01, "listed cut to the crop box: {:?}", selection.selected[0].rect);
        // Moving back reveals the edge the crop hid: the selection follows the same graphic by its
        // identity, not by the clipped box it was listed with.
        let edit = selection.move_by(session.get(id).unwrap(), 0, [-25.0, 0.0]);
        session.apply(id, edit).unwrap();
        selection.prepare(session.get(id).unwrap(), true);
        assert_eq!(selection.count(), 1, "still selected after moving back: {:?}", selection.selected);
        assert!((selection.selected[0].rect[2] - 190.0).abs() < 0.01, "the revealed edge is listed whole: {:?}", selection.selected[0].rect);
    }

    /// A move that hides the graphic behind a clip that stays put clears the selection: the
    /// graphic that takes its index is another one.
    #[test]
    fn a_move_that_hides_the_graphic_does_not_select_another() {
        let (mut session, id) = two_graphics(b"q 0 0 30 300 re W n BT ET q 10 10 10 10 re f Q Q q 110 10 10 10 re f Q");
        let mut selection = ObjectSelection::default();
        selection.prepare(session.get(id).unwrap(), true);
        let listed = session.get(id).unwrap().editable_objects(0).unwrap();
        assert_eq!(listed.len(), 2, "{listed:?}");
        assert!(listed.iter().all(|o| o.target.kind == ObjectKind::Graphic));
        assert_eq!(listed[0].rect, [10.0, 10.0, 20.0, 20.0]);
        assert_eq!(listed[1].rect, [110.0, 10.0, 120.0, 20.0]);
        selection.select_graphic(session.get(id).unwrap(), 0, 0);
        assert_eq!(selection.count(), 1);
        let edit = selection.move_by(session.get(id).unwrap(), 0, [100.0, 0.0]);
        session.apply(id, edit).unwrap();
        selection.prepare(session.get(id).unwrap(), true);
        assert_eq!(selection.count(), 0, "{:?}", selection.selected);
        // The graphic that took the moved one's index sits where it was expected.
        let now = session.get(id).unwrap().editable_objects(0).unwrap();
        assert_eq!(now.len(), 1, "{now:?}");
        assert_eq!(now[0].target.index, 0);
        assert_eq!(now[0].rect, [110.0, 10.0, 120.0, 20.0]);
    }

    /// A page with two graphics, the second inside the first's enlarged box.
    fn two_graphics(content: &[u8]) -> (pdfcraft_engine::Session, pdfcraft_engine::DocId) {
        use pdfcraft_cos::{Document as Cos, Object, SaveOptions, write_full};
        let mut session = pdfcraft_engine::Session::new();
        let blank = session.create_blank(300.0, 300.0, 1).unwrap();
        let mut cos = Cos::open(blank).unwrap();
        let page = pdfcraft_model::pages(&cos)[0].obj;
        let stream = cos.add(Object::Stream(pdfcraft_cos::Stream::flate(pdfcraft_cos::Dict::new(), content)));
        cos.update_dict(page, |d| d.set(b"Contents".to_vec(), Object::Ref(stream))).unwrap();
        let id = session.open_new("g.pdf", std::sync::Arc::new(write_full(&cos, &SaveOptions::default()).unwrap())).unwrap();
        (session, id)
    }

    /// Growing a graphic around another one keeps the resized graphic selected: the other, whose
    /// box lies inside the new one, is not taken for it.
    #[test]
    fn resizing_a_graphic_around_another_keeps_it_selected() {
        let (mut session, id) = two_graphics(b"q 40 140 50 20 re f Q q 110 130 10 10 re f Q");
        let mut selection = ObjectSelection::default();
        selection.prepare(session.get(id).unwrap(), true);
        selection.select_graphic(session.get(id).unwrap(), 0, 0);
        assert_eq!(selection.count(), 1);
        let old = selection.selected[0].rect;
        let mut expected = selection.selected[0].clone();
        expected.rect = [40.0, 120.0, 140.0, 160.0];
        selection.pending = Some(vec![expected]);
        selection.pending_by_index = true;
        session.apply(id, Edit::ResizePageGraphic { page: 0, index: 0, rect: [40.0, 120.0, 140.0, 160.0] }).unwrap();
        selection.prepare(session.get(id).unwrap(), true);
        assert_eq!(selection.count(), 1, "the resized graphic is still selected");
        assert_eq!(selection.selected[0].target.index, 0);
        assert!(selection.selected[0].rect[2] - selection.selected[0].rect[0] > old[2] - old[0], "{:?}", selection.selected[0].rect);
    }

    /// With a full cache of placed pages, listing an unplaced page keeps that page tracked for
    /// eviction: no cached inventory is left out of `recent`.
    #[test]
    fn an_unplaced_page_is_not_evicted_while_its_inventory_is_cached() {
        let (session, id) = two_graphics(b"q 10 10 10 10 re f Q");
        let doc = session.get(id).unwrap();
        let mut selection = ObjectSelection::default();
        let placed: Vec<PlacedPage> =
            (0..CACHED_PAGES).map(|p| PlacedPage::new(p, Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 400.0)), 1.0, (0.0, 400.0))).collect();
        selection.set_placed_pages(&placed);
        for page in 0..CACHED_PAGES {
            let _ = selection.inventory(doc, page);
        }
        for page in CACHED_PAGES..CACHED_PAGES + 4 {
            let _ = selection.inventory(doc, page);
            assert!(selection.recent.contains(&page), "page {page} stays tracked");
            assert!(selection.cache.keys().all(|p| selection.recent.contains(p)), "every cached page is tracked: {:?}", selection.recent);
        }
    }

    /// A drag of a graphic refused because added text the fonts can't draw is open leaves the
    /// objects selected before it where they are.
    #[test]
    fn a_refused_graphic_press_does_not_move_the_earlier_selection() {
        use craft::behavior::Sense;
        use craft::behavior::press::{PassInput, PointerEvent, PressMachine};
        let (docs, id) = two_graphics(b"q 10 10 10 10 re f Q q 110 10 10 10 re f Q");
        let doc = docs.get(id).unwrap();
        let info = doc.info.clone();
        let mut view = DocView::new(id, &info, Default::default(), false);
        let session = &mut view.session;
        session.placed = vec![PlacedPage::new(0, Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 300.0)), 1.0, (0.0, 300.0))];
        let sizes = [(300.0, 300.0)];
        let geo = PageGeometry { sizes: &sizes, rotation: 0, viewport: Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 300.0)) };
        session.objects.prepare(doc, true);
        session.objects.select_graphic(doc, 0, 0);
        assert_eq!(session.objects.count(), 1);
        // New text with a character the standard fonts can't draw.
        let draft =
            crate::tools::content_ui::TextDraft::new(0, None, [20.0, 200.0, 120.0, 230.0], "\u{4e2d}".into(), pdfcraft_engine::AddedText::default());
        session.content.draft = Some(draft);
        assert!(session.content.blocked().is_some(), "the draft can't be drawn");

        let mut machine = PressMachine::<()>::new();
        let pick = |_: Pos2, _| Some(craft::behavior::press::PressPick::new((), Sense::CLICK | Sense::DRAG));
        let at = Pos2::new(115.0, 285.0);
        let to = Pos2::new(215.0, 255.0);
        let down = machine.step(PassInput::new(&[PointerEvent::pressed(at, 0.0, 1)], 4.0, at, true), pick).phase.unwrap();
        machine.step(PassInput::new(&[PointerEvent::moved(to, None)], 4.0, to, true), pick);
        let release = machine.step(PassInput::new(&[PointerEvent::released(to)], 4.0, to, false), pick).phase.unwrap();
        let press = |phase| PagePress { owner: Owner::Graphic { index: 1 }, page: 0, phase, mods: Mods::default() };
        assert!(matches!(down, PressPhase::Down { .. }) && matches!(release, PressPhase::Release { click: false, .. }), "{down:?} {release:?}");
        assert!(objects_press(session, doc, &info, &press(down), geo).is_none());
        assert!(objects_press(session, doc, &info, &press(release), geo).is_none(), "the earlier selection stays put");
        assert!(session.objects.pending.is_none());

        // The draft becomes drawable again before the Release: the refused press still does nothing.
        session.objects.refused_graphic_press = false;
        session.content.draft = Some(crate::tools::content_ui::TextDraft::new(
            0,
            None,
            [20.0, 200.0, 120.0, 230.0],
            "\u{4e2d}".into(),
            pdfcraft_engine::AddedText::default(),
        ));
        let down = machine.step(PassInput::new(&[PointerEvent::pressed(at, 0.0, 1)], 4.0, at, true), pick).phase.unwrap();
        machine.step(PassInput::new(&[PointerEvent::moved(to, None)], 4.0, to, true), pick);
        let release = machine.step(PassInput::new(&[PointerEvent::released(to)], 4.0, to, false), pick).phase.unwrap();
        assert!(objects_press(session, doc, &info, &press(down), geo).is_none());
        session.content.draft = None;
        assert!(session.content.blocked().is_none(), "the draft is drawable again");
        assert!(objects_press(session, doc, &info, &press(release), geo).is_none(), "the refused press's Release does nothing");
        assert!(session.objects.pending.is_none());
    }

    #[test]
    fn one_object_deletes_with_its_own_edit_and_none_with_nothing() {
        assert!(matches!(Edit::delete_objects(2, vec![t(ObjectKind::Image, 4)]), Some(Edit::EditPageImage { page: 2, index: 4, .. })));
        assert!(Edit::delete_objects(0, Vec::new()).is_none());
    }

    /// A graphic handed off around a text edit is found again only on the page it was clicked on:
    /// when pages were deleted meanwhile and the stored index now holds another page with the same
    /// graphic, the handoff is dropped.
    #[test]
    fn a_handoff_does_not_move_to_another_page_with_the_same_graphic() {
        use pdfcraft_cos::{Document as Cos, Object, SaveOptions, write_full};
        let mut session = pdfcraft_engine::Session::new();
        let blank = session.create_blank(300.0, 300.0, 3).unwrap();
        let mut cos = Cos::open(blank).unwrap();
        for page in pdfcraft_model::pages(&cos) {
            let stream = cos.add(Object::Stream(pdfcraft_cos::Stream::flate(pdfcraft_cos::Dict::new(), b"q 10 10 40 40 re f Q")));
            cos.update_dict(page.obj, |d| d.set(b"Contents".to_vec(), Object::Ref(stream))).unwrap();
        }
        let id = session.open_new("pages.pdf", std::sync::Arc::new(write_full(&cos, &SaveOptions::default()).unwrap())).unwrap();
        let handoff = |session: &pdfcraft_engine::Session| {
            let doc = session.get(id).unwrap();
            let mut selection = ObjectSelection::default();
            selection.prepare(doc, true);
            selection.select_graphic(doc, 1, 0);
            let object = selection.selected.clone();
            selection.clear();
            selection.page = Some(1);
            selection.pending = Some(object);
            selection.pending_by_geometry = true;
            selection.pending_page_object = doc.page_objects().and_then(|objects| objects.get(1).copied());
            assert!(selection.pending_page_object.is_some());
            selection
        };
        let mut unchanged = handoff(&session);
        unchanged.prepare(session.get(id).unwrap(), true);
        assert_eq!(unchanged.count(), 1, "the handoff finds its graphic on the same page");

        let mut moved = handoff(&session);
        session.apply(id, Edit::DeletePages { pages: vec![0] }).unwrap();
        moved.prepare(session.get(id).unwrap(), true);
        assert_eq!(moved.count(), 0, "the page at the stored index is another page: {:?}", moved.selected);
    }
}
