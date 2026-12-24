use std::collections::HashMap;

use craft::review::AnnotationEdit;
use craft::review::ui::{AnnotateTool, CommentsPanelState, NoteDrafts};

use super::bridge::{self, PageMap};
use super::geometry::{frame, is_markup};
use super::tool::PastePlacement;
use super::{Annotation, CommentPrefs, CommentTool, DocInfo, Edit, PageXform, Pos2, Rect, Shape};

/// The user's login name, which Acrobat uses as the default comment author.
pub(super) fn login_name() -> String {
    #[cfg(not(target_arch = "wasm32"))]
    for var in ["USER", "USERNAME", "LOGNAME"] {
        if let Ok(v) = std::env::var(var)
            && !v.trim().is_empty()
        {
            return v;
        }
    }
    "Guest".into()
}

#[derive(Clone, Debug, PartialEq)]
pub enum ComposerKind {
    Note,
    /// A comment anchored to selected text; replacing the composer drops its quads.
    TextNote {
        quads: Vec<[f64; 8]>,
    },
    /// A text box; `size` is the box dragged out (displayed width and height, in user space
    /// units), `None` after a click: then the box fits its text.
    TextBox {
        size: Option<[f64; 2]>,
    },
    /// A callout whose arrow touches `point`; the composer's anchor is the text box's top-left.
    Callout {
        point: [f64; 2],
    },
    /// Insert text at the anchor (the caret's tip); `size` is the side of the caret's square box,
    /// in user space units.
    Caret {
        size: f64,
    },
    /// Replace the selected text (`CommentView::replace` holds the quads).
    Replace,
    /// Edit the text of the comment at this index on the composer's page.
    Edit(usize),
}

/// The floating "Add a comment" card.
#[derive(Clone, Debug, PartialEq)]
pub struct Composer {
    pub page: usize,
    /// Anchor in user space (the note's top-left, the text box's top-left, the comment's corner).
    pub at: [f64; 2],
    pub kind: ComposerKind,
    pub text: String,
    pub focus: bool,
}

/// A released drawing gesture waiting for the page raster to show its annotation.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Settling {
    pub page: usize,
    pub tool: CommentTool,
    pub points: Vec<[f64; 2]>,
    /// Frame time (seconds) at release; a raster that never arrives must not leave a ghost.
    pub since: f64,
    /// Its annotation is in the document, so a raster of the page from now on draws it. Until
    /// then a raster is of the document without it (in full screen the edit is applied the frame
    /// after the release, and a raster already on its way can arrive in between).
    pub committed: bool,
    /// The comment it became, once its annotation is in the document.
    pub made: Option<(usize, usize)>,
    /// That comment's box (`/Rect`) in user space, which a resize gives anew.
    pub frame: Option<[f64; 4]>,
}

impl Settling {
    /// Takes the drawing where `edit` takes the comment it became: a move, resize or reshape of that comment. `None`
    /// when `edit` is not one of those; `Some(false)` when the drawing can't follow it (no box to resize from).
    pub(crate) fn follow(&mut self, edit: &Edit) -> Option<bool> {
        let made = self.made?;
        match edit {
            Edit::MoveAnnotation { page, index, dx, dy } if (*page, *index) == made => {
                for p in &mut self.points {
                    *p = [p[0] + dx, p[1] + dy];
                }
                self.frame = self.frame.map(|f| [f[0] + dx, f[1] + dy, f[2] + dx, f[3] + dy]);
                Some(true)
            }
            Edit::ResizeAnnotation { page, index, rect } if (*page, *index) == made => {
                let (Some(old), Some(first)) = (self.frame, self.points.first()) else { return Some(false) };
                let new = [rect[0].min(rect[2]), rect[1].min(rect[3]), rect[0].max(rect[2]), rect[1].max(rect[3])];
                // The drawing keeps its margin to the box (half its line); what is inside is scaled to the new box.
                let inner = self
                    .points
                    .iter()
                    .fold([first[0], first[1], first[0], first[1]], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]);
                let to = [new[0] + inner[0] - old[0], new[1] + inner[1] - old[1], new[2] - (old[2] - inner[2]), new[3] - (old[3] - inner[3])];
                let scale = |v: f64, from: (f64, f64), to: (f64, f64)| {
                    if from.1 > from.0 { to.0 + (v - from.0) * (to.1 - to.0) / (from.1 - from.0) } else { to.0 }
                };
                for p in &mut self.points {
                    *p = [scale(p[0], (inner[0], inner[2]), (to[0], to[2])), scale(p[1], (inner[1], inner[3]), (to[1], to[3]))];
                }
                self.frame = Some(new);
                Some(true)
            }
            Edit::ReshapeAnnotation { page, index, points } if (*page, *index) == made => {
                self.points.clone_from(points);
                self.frame = None;
                Some(true)
            }
            _ => None,
        }
    }

    /// Where the drawing is once `edit`, which may be a batch of moves, resizes and reshapes, is applied.
    pub(crate) fn after(&self, edit: &Edit) -> Settling {
        let mut s = self.clone();
        match edit {
            Edit::Batch { edits, .. } => edits.iter().for_each(|e| {
                s.follow(e);
            }),
            e => {
                s.follow(e);
            }
        }
        s
    }
}

/// Longest a released drawing stays painted without its page raster, and how many are kept.
pub(super) const SETTLE_SECS: f64 = 20.0;

const SETTLE_MAX: usize = 16;

impl CommentView {
    /// Remember a released drag drawing so it stays on screen until its page is re-rendered.
    pub(crate) fn settle(&mut self, now: f64, page: usize, tool: CommentTool, points: &[[f64; 2]]) {
        if !matches!(
            tool,
            CommentTool::Ink | CommentTool::FreehandHighlight | CommentTool::Line | CommentTool::Arrow | CommentTool::Rectangle | CommentTool::Oval
        ) {
            return;
        }
        self.settling.retain(|s| now - s.since < SETTLE_SECS);
        if self.settling.len() >= SETTLE_MAX {
            self.settling.remove(0);
        }
        self.settling.push(Settling { page, tool, points: points.to_vec(), since: now, committed: false, made: None, frame: None });
    }

    /// How many released drawings are still painted from their points (waiting for a raster).
    pub fn settling_len(&self) -> usize {
        self.settling.len()
    }

    /// A fresh raster of `page` is on screen: it draws the committed annotations itself. One
    /// still waiting for its edit isn't in that raster, and stays drawn from its points.
    pub(crate) fn page_rendered(&mut self, page: usize) {
        self.settling.retain(|s| s.page != page || !s.committed);
    }

    /// Whether `edit` moves, resizes or reshapes one comment, which a drawing of it follows (`Settling::follow`).
    fn follows(edit: &Edit) -> bool {
        matches!(edit, Edit::MoveAnnotation { .. } | Edit::ResizeAnnotation { .. } | Edit::ReshapeAnnotation { .. })
    }

    /// A drawing moved, resized or reshaped before its page is drawn goes along, painted where it went until the
    /// page is drawn; one that can't follow is dropped.
    fn follow_edit(&mut self, edit: &Edit) {
        self.settling.retain_mut(|s| s.follow(edit) != Some(false));
    }

    /// `edit` was applied. The one adding a released drawing: rasters from now on draw it. One that leaves the
    /// drawings as they are keeps them on screen; one that changes a drawing leaves it to its drag layer; any other
    /// may remove or move them.
    pub(crate) fn drawings_after(&mut self, edit: &Edit, info: &DocInfo) {
        match edit {
            Edit::AddAnnotation(new) => {
                // A card posted in the same pass adds a comment of its own: the drawing is still to come.
                if matches!(
                    new.shape,
                    Shape::Note { .. } | Shape::TextBox { .. } | Shape::Callout { .. } | Shape::Caret { .. } | Shape::Typewriter { .. }
                ) {
                    return;
                }
                let made =
                    info.annotations.iter().filter(|a| a.page == new.page && a.subtype != "Popup").map(|a| a.index).max().map(|i| (new.page, i));
                let frame = made
                    .and_then(|(page, index)| info.annotations.iter().find(|a| a.page == page && a.index == index))
                    .map(|a| a.rect.map(f64::from));
                for s in self.settling.iter_mut().filter(|s| !s.committed) {
                    s.committed = true;
                    s.made = made.filter(|(page, _)| *page == s.page);
                    s.frame = frame.filter(|_| s.made.is_some());
                }
            }
            Edit::Batch { edits, .. } if edits.iter().all(Self::follows) => edits.iter().for_each(|e| self.follow_edit(e)),
            e if Self::follows(e) => self.follow_edit(e),
            Edit::ReplyToAnnotation { .. } | Edit::SetAnnotationContents { .. } => {}
            _ => self.settling.clear(),
        }
    }

    /// The edit adding the released drawings failed: nothing will draw them.
    pub(crate) fn drawings_refused(&mut self) {
        self.settling.retain(|s| s.committed);
    }
}

/// Per-document commenting state. The selection lives on [`Self::tool`] (`tool.selected`), the one store.
#[derive(Default)]
pub struct CommentView {
    /// The annotation tool on the page: its selection, drawing and in-flight edit.
    pub tool: AnnotateTool,
    /// Copied comments hanging on the pointer as one bundle: a click puts their centre there, on the
    /// page clicked; Escape or a right-click lets them go.
    pub paste: Option<PastePlacement>,
    /// Copy the selected comments (set by the menus; the app has the clipboard).
    pub copy_request: bool,
    /// Text for the clipboard, set by the Comments panel's Copy Text; the side panel's pass puts it there.
    pub copy_text_request: Option<String>,
    /// Paste the copied comments onto this page, centred at this user-space point (set by the
    /// page's menu, which knows where it was opened).
    pub paste_request: Option<(usize, [f64; 2])>,
    /// A notice for the app to show (the page input has no app).
    pub notice: Option<&'static str>,
    /// The group subordinate a click on the page picked, with the selection (its group's primary)
    /// it was picked under: Delete acts on it while that group stays selected, as Acrobat deletes
    /// the member clicked ([`Self::target`]).
    pub(crate) member: Option<((usize, usize), (usize, usize))>,
    /// Drawings just released: shown from their points until the page raster that includes the
    /// committed annotation arrives, so the stroke never vanishes in between (#1858).
    pub(crate) settling: Vec<Settling>,
    pub composer: Option<Composer>,
    /// The Comments panel's own state: search, sort, filter, folded pages, inline edit and drafts.
    pub panel: CommentsPanelState,
    /// What is typed or being dragged in each open pop-up window, by the comment's (page, index).
    pub popup_drafts: HashMap<(usize, usize), NoteDrafts>,
    /// Stable per-window id for each entry in [`Self::popup_drafts`], so a pop-up's unsaved text
    /// inside [`NoteDrafts`] still matches when a deletion shifts its comment's index.
    popup_ids: HashMap<(usize, usize), u64>,
    next_popup_id: u64,
    /// The panel should scroll the selected card into view.
    pub reveal: bool,
    /// Comment Properties was asked for from the panel: (page, index).
    pub props_request: Option<(usize, usize)>,
    /// Make Current Properties Default was asked for: (page, index).
    pub default_request: Option<(usize, usize)>,
    /// A file attachment comment's file was asked for: (page, index, open it in a new tab
    /// rather than save it).
    pub attachment_request: Option<(usize, usize, bool)>,
    /// Replace Text: the struck-out text's quads while the replacement is typed.
    pub replace: Option<Vec<[f64; 8]>>,
    /// Attach file: where the icon goes (page, top-left in user space), for the app to pick a file.
    pub attach_at: Option<(usize, [f64; 2])>,
    /// Where the canvas context menu was opened: (page, user-space point).
    pub context_at: Option<(usize, [f64; 2])>,
    /// A one-shot tool just finished; the app returns to the Select tool unless pinned.
    pub tool_done: bool,
    /// The annotation tool took the open press (it did not answer `Ignored`): the drag, release and cancel are its,
    /// not the text selection's.
    pub(crate) tool_pressed: bool,
    /// Snapshot of `(page, index)` comment slot identity from the last `DocInfo`, used to detect
    /// when an edit removes or shifts `/Annots` entries under an active selection or editor.
    pub(crate) slots: std::collections::HashMap<(usize, usize), CommentSlot>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CommentSlot {
    subtype: String,
    name: Option<String>,
    page_ord: usize,
    page_count: usize,
}

impl CommentView {
    /// Initial commenting state for `info`, recording its current annotation slots.
    pub(crate) fn from_info(info: &DocInfo) -> Self {
        Self { slots: Self::snapshot_slots(info), ..Default::default() }
    }

    /// Captures `(page, index)` comment slot identity for every comment in `info`.
    fn snapshot_slots(info: &DocInfo) -> std::collections::HashMap<(usize, usize), CommentSlot> {
        let mut by_page = std::collections::HashMap::<usize, Vec<usize>>::new();
        for a in &info.annotations {
            by_page.entry(a.page).or_default().push(a.index);
        }
        for indices in by_page.values_mut() {
            indices.sort_unstable();
            indices.dedup();
        }
        let mut slots = std::collections::HashMap::with_capacity(info.annotations.len());
        for a in &info.annotations {
            let indices = by_page.get(&a.page).map(Vec::as_slice).unwrap_or_default();
            let page_ord = indices.binary_search(&a.index).unwrap_or(0);
            let page_count = indices.len();
            slots.insert((a.page, a.index), CommentSlot { subtype: a.subtype.clone(), name: a.name.clone(), page_ord, page_count });
        }
        slots
    }

    /// Prunes comment state whose `(page, index)` slot was removed or shifted by a document change.
    pub(crate) fn document_changed(&mut self, info: &DocInfo) {
        let next = Self::snapshot_slots(info);
        let page_count = info.pages.len();
        let same_slot = |page: usize, index: usize| -> bool {
            let Some(cur) = next.get(&(page, index)) else {
                return false;
            };
            if self.slots.is_empty() {
                return true;
            }
            self.slots.get(&(page, index)).is_some_and(|old| {
                cur.subtype == old.subtype && cur.name == old.name && cur.page_ord == old.page_ord && cur.page_count >= old.page_count
            })
        };
        // The last id left is the primary, as the last of `also` became the selection before.
        self.tool.selected.retain(|id| {
            let (p, i) = bridge::key_of(*id);
            same_slot(p, i)
        });
        let primary = self.primary();
        if self.member.is_some_and(|((mp, mi), (gp, gi))| Some((gp, gi)) != primary || !same_slot(mp, mi)) {
            self.member = None;
        }
        if self.panel.editing.as_ref().is_some_and(|(thread, _, _)| {
            let (p, i) = bridge::thread_key(*thread);
            !same_slot(p, i)
        }) {
            self.panel.editing = None;
        }
        if self.composer.as_ref().is_some_and(|c| match c.kind {
            ComposerKind::Edit(i) => !same_slot(c.page, i),
            _ => c.page >= page_count,
        }) {
            self.composer = None;
        }
        // A drawing on a page that is gone ends with nothing made.
        if !self.tool.drawing().is_empty() && self.tool.page >= page_count {
            self.tool.cancel_drawing();
        }
        self.slots = next;
    }

    /// Every selected comment, the one the handles belong to first, then the others in the order they were selected.
    pub fn selection(&self) -> Vec<(usize, usize)> {
        let Some((lead, others)) = self.tool.selected.split_last() else { return Vec::new() };
        std::iter::once(lead).chain(others).map(|id| bridge::key_of(*id)).collect()
    }

    /// The selected comment the handles, the properties and the context menu act on: the last one selected.
    pub fn primary(&self) -> Option<(usize, usize)> {
        self.tool.selected.last().map(|id| bridge::key_of(*id))
    }

    /// Whether `key` (page, index) is among the selected comments.
    pub fn is_selected(&self, key: (usize, usize)) -> bool {
        self.tool.selected.contains(&bridge::id_of(key.0, key.1))
    }

    /// Select `key` alone.
    pub fn select_only(&mut self, key: (usize, usize)) {
        self.tool.selected = vec![bridge::id_of(key.0, key.1)];
        self.member = None;
    }

    /// Select `keys`, the first being the lead (the one with the handles): repeated keys count once, at
    /// their first place. The tool keeps its primary last, so the others are stored in order and the
    /// lead after them: [`Self::selection`] gives `keys` back in order.
    pub fn select_keys(&mut self, keys: &[(usize, usize)]) {
        let mut unique: Vec<(usize, usize)> = Vec::with_capacity(keys.len());
        for key in keys {
            if !unique.contains(key) {
                unique.push(*key);
            }
        }
        if !unique.is_empty() {
            unique.rotate_left(1);
        }
        self.tool.selected = unique.into_iter().map(|(p, i)| bridge::id_of(p, i)).collect();
        self.member = None;
    }

    /// ⇧-click in a list (`order`, as shown): every comment from the one with the handles to
    /// `key` is selected, and only those, so another ⇧-click from the same comment changes the
    /// range. Without a comment with the handles, or with either end not in the list, `key` is
    /// added as by ⌘/Ctrl-click.
    pub fn select_range(&mut self, order: &[(usize, usize)], key: (usize, usize)) {
        let anchor = self.primary();
        let ends = anchor.and_then(|anchor| Some((order.iter().position(|k| *k == anchor)?, order.iter().position(|k| *k == key)?)));
        let (Some(anchor), Some((a, b))) = (anchor, ends) else { return self.toggle(key) };
        let mut keys = vec![anchor];
        keys.extend(order.get(a.min(b)..=a.max(b)).unwrap_or_default().iter().copied().filter(|k| *k != anchor));
        self.select_keys(&keys);
    }

    /// ⌘/Ctrl-click: add `key` to the selection, or take it out again. The handles go to the
    /// comment clicked last.
    pub fn toggle(&mut self, key: (usize, usize)) {
        self.member = None;
        let id = bridge::id_of(key.0, key.1);
        match self.tool.selected.iter().position(|k| *k == id) {
            Some(at) => {
                self.tool.selected.remove(at);
            }
            None => self.tool.selected.push(id),
        }
    }

    /// Nothing selected.
    pub fn clear_selection(&mut self) {
        self.tool.selected.clear();
        self.member = None;
    }

    /// What Delete acts on: the group member clicked, while its group is still the selection,
    /// else the selected comment.
    pub(crate) fn target(&self) -> Option<(usize, usize)> {
        match self.member {
            Some((member, group)) if Some(group) == self.primary() => Some(member),
            _ => self.primary(),
        }
    }

    /// Select `key` alone, or nothing, from anywhere but a press on the page ([`Self::pick`]): the
    /// group member a press picked goes, so Delete and the arrow keys act on what is selected now,
    /// not on a member remembered from before (after the Comments panel, a deletion or undo).
    pub(crate) fn select(&mut self, key: Option<(usize, usize)>) {
        match key {
            Some(key) => self.select_only(key),
            None => self.clear_selection(),
        }
    }

    /// Select `a`, the comment a press at `p` on this page selects ([`PageCx::click_target`]),
    /// remembering the group subordinate under `p` when `a` is its group's primary
    /// ([`PageCx::picked`]). The only place that sets [`Self::member`].
    pub(crate) fn pick(&mut self, cx: &PageCx<'_>, p: Pos2, a: &Annotation) {
        self.select_only((cx.page, a.index));
        self.member = cx.picked(p, self.primary());
    }

    /// Open the inline editor on the root message of comment (page, index) with `text`; it takes
    /// the keyboard when its card is next built.
    pub(crate) fn open_editor(&mut self, page: usize, index: usize, text: String) {
        self.panel.edit(bridge::thread_id(page, index), 0, text);
    }

    /// A comment was just added. An empty editor open on another one closes; one holding text
    /// stays open with it.
    pub(crate) fn comment_added(&mut self) {
        if self.panel.editing.as_ref().is_some_and(|(_, _, text)| text.is_empty()) {
            self.panel.editing = None;
        }
    }

    /// The annotation at `gone` was just deleted; `before` and `info` hold the document's
    /// annotations until then and now. The selection and the inline editor stay on what they
    /// were on, where it now is (deleting a reply keeps its comment selected), and close when it
    /// went too.
    pub(crate) fn annotation_deleted(&mut self, before: &[Annotation], info: &DocInfo, gone: (usize, usize)) {
        let after = &info.annotations;
        let moved = |k: (usize, usize)| after_delete(before, after, gone, k);
        let selected: Vec<_> = std::mem::take(&mut self.tool.selected)
            .into_iter()
            .filter_map(|id| moved(bridge::key_of(id)).map(|(p, i)| bridge::id_of(p, i)))
            .collect();
        let editing = self
            .panel
            .editing
            .take()
            .and_then(|(thread, message, text)| moved(bridge::thread_key(thread)).map(|(p, i)| (bridge::thread_id(p, i), message, text)));
        // What is typed in a pop-up, and a window being dragged or resized, follow theirs too.
        let drafts: HashMap<(usize, usize), NoteDrafts> =
            std::mem::take(&mut self.popup_drafts).into_iter().filter_map(|(key, d)| moved(key).map(|key| (key, d))).collect();
        let popup_ids: HashMap<(usize, usize), u64> =
            std::mem::take(&mut self.popup_ids).into_iter().filter_map(|(key, id)| moved(key).map(|key| (key, id))).collect();
        // Other transient state still needs conservative pruning; refresh the slot snapshot too.
        self.document_changed(info);
        self.tool.selected = selected;
        self.member = None;
        self.panel.editing = editing;
        self.popup_drafts = drafts;
        self.popup_ids = popup_ids;
    }

    /// Undo or Redo just ran. Either may have put annotations back or taken them away, on any
    /// page, so a (page, index) held here may now name another one. The selection and the inline
    /// editor close, its unsaved text with it, rather than Save writing that text over whatever
    /// took its place; so do the pop-ups' unsaved text and drags.
    pub(crate) fn history_stepped(&mut self) {
        self.clear_selection();
        self.panel.editing = None;
        self.popup_drafts.clear();
        self.popup_ids.clear();
    }

    /// The stable window id for the open pop-up of `key`, kept across index shifts after deletions.
    pub(super) fn popup_id(&mut self, key: (usize, usize)) -> u64 {
        *self.popup_ids.entry(key).or_insert_with(|| {
            self.next_popup_id = self.next_popup_id.wrapping_add(1);
            self.next_popup_id
        })
    }

    /// The comments the pop-ups hold unsaved text, a reply or a drag for, in page order.
    pub(crate) fn popup_keys(&self) -> Vec<(usize, usize)> {
        let mut keys: Vec<_> = self.popup_drafts.keys().copied().collect();
        keys.sort_unstable();
        keys
    }

    /// An edit other than a deletion just ran: `before` are the comments at [`Self::popup_keys`]
    /// until then, `after` the document's annotations now. When pages moved, came or went, a pop-up's (page, index)
    /// may now name another comment: what was typed in that pop-up and not saved, and a window
    /// being dragged or resized, are dropped rather than written to whatever took its place.
    pub(crate) fn popups_after_edit(&mut self, before: &[Annotation], after: &[Annotation]) {
        // The same comment: its kind, author and `/NM`, at that place before and after.
        let who = |list: &[Annotation], k: (usize, usize)| {
            list.iter().find(|a| (a.page, a.index) == k).map(|a| (a.subtype.clone(), a.author.clone(), a.name.clone()))
        };
        let kept = |p: usize, i: usize| who(before, (p, i)).is_some_and(|w| who(after, (p, i)) == Some(w));
        self.popup_drafts.retain(|&(p, i), _| kept(p, i));
        self.popup_ids.retain(|&(p, i), _| kept(p, i));
    }
}

/// Where the annotation at `keep` is once the one at `gone` was deleted, or `None` when it went
/// with it. Deleting takes the annotation's replies (at any depth) and pop-ups out of its page's
/// `/Annots` (`pdfcraft_annot::delete_annotation`), and everything after them moves up, so `keep`
/// is found by its place among the page's annotations that stay. When the page lost other
/// annotations than those, or the one in that place reads differently, it is not guessed at.
pub(super) fn after_delete(before: &[Annotation], after: &[Annotation], gone: (usize, usize), keep: (usize, usize)) -> Option<(usize, usize)> {
    if keep == gone {
        return None;
    }
    if keep.0 != gone.0 {
        return Some(keep);
    }
    let (old, new) = (on_page(before, gone.0), on_page(after, gone.0));
    let goes = in_thread(&old, gone);
    let stays: Vec<&Annotation> = old.iter().copied().filter(|a| !goes(a.index)).collect();
    if stays.len() != new.len() {
        return None;
    }
    let rank = stays.iter().position(|a| a.index == keep.1)?;
    let (was, now) = (stays.get(rank)?, new.get(rank)?);
    let same = (&was.subtype, &was.name, &was.author, &was.contents, was.rect) == (&now.subtype, &now.name, &now.author, &now.contents, now.rect);
    same.then_some((now.page, now.index))
}

/// Whether the annotation at an index on `top`'s page is `top` or a reply to it at any depth:
/// what deleting `top` takes along. `page` is that page's listed annotations. Only replies on the
/// page go with it (`pdfcraft_annot::delete_annotation` follows `/IRT` through the page's
/// `/Annots`).
fn in_thread(page: &[&Annotation], top: (usize, usize)) -> impl Fn(usize) -> bool {
    let parents: HashMap<usize, usize> = page.iter().filter_map(|a| a.parent.filter(|p| p.0 == top.0).map(|p| (a.index, p.1))).collect();
    move |mut i: usize| {
        // `link_replies` settles every chain within 64 steps.
        for _ in 0..=64 {
            if i == top.1 {
                return true;
            }
            let Some(&up) = parents.get(&i) else { return false };
            i = up;
        }
        false
    }
}

/// The annotations listed on `page`, in `/Annots` order.
fn on_page(list: &[Annotation], page: usize) -> Vec<&Annotation> {
    let mut v: Vec<&Annotation> = list.iter().filter(|a| a.page == page).collect();
    v.sort_by_key(|a| a.index);
    v
}

/// What a page needs to know to handle comment input.
pub(crate) struct PageCx<'a> {
    pub page: usize,
    pub xf: &'a PageXform,
    pub info: &'a DocInfo,
    pub prefs: &'a CommentPrefs,
    /// The document allows commenting.
    pub allowed: bool,
    /// Comments are hidden (Hide all comments): nothing to select.
    pub hidden: bool,
}

impl PageCx<'_> {
    pub(super) fn to_user(&self, p: Pos2) -> [f64; 2] {
        let (vx, vy) = self.xf.screen_to_view(p);
        let u = self.info.pages[self.page].view_to_user(vx, vy);
        [u[0] as f64, u[1] as f64]
    }

    pub(super) fn to_screen(&self, p: [f64; 2]) -> Pos2 {
        let v = self.info.pages[self.page].user_to_view(p[0] as f32, p[1] as f32);
        self.xf.norm_to_screen(v[0] / self.xf.pw, v[1] / self.xf.ph)
    }

    /// The page's clockwise `/Rotate`.
    pub(super) fn rotation(&self) -> u16 {
        self.info.pages.get(self.page).map_or(0, |p| p.rotation)
    }

    /// Where a comment is drawn on screen (a sticky note stays upright on a turned page).
    pub(super) fn screen_rect(&self, a: &Annotation) -> Rect {
        self.xf.user_rect(self.info, self.page, a.shown_rect(self.rotation()))
    }

    /// Where a comment's selection frame and resize handles go on screen ([`frame`]).
    pub(super) fn frame_rect(&self, a: &Annotation) -> Rect {
        self.xf.user_rect(self.info, self.page, frame(a, self.rotation()))
    }

    /// Top-level comments on this page, in inspection order.
    pub(super) fn comments(&self) -> impl Iterator<Item = &Annotation> {
        self.info.annotations.iter().filter(move |a| !self.hidden && a.page == self.page && a.is_comment() && a.subtype != "Popup")
    }

    /// Where a comment is on screen: one rectangle, or one per marked line for text markup.
    pub(crate) fn screen_rects<'b>(&'b self, a: &'b Annotation) -> impl Iterator<Item = Rect> + 'b {
        let quads = if is_markup(&a.subtype) { a.quads.as_slice() } else { &[] };
        let fallback = quads.is_empty().then(|| self.screen_rect(a));
        quads
            .iter()
            .map(|q| {
                let xs = [q[0], q[2], q[4], q[6]];
                let ys = [q[1], q[3], q[5], q[7]];
                let (x0, x1) = (xs.iter().copied().fold(f32::MAX, f32::min), xs.iter().copied().fold(f32::MIN, f32::max));
                let (y0, y1) = (ys.iter().copied().fold(f32::MAX, f32::min), ys.iter().copied().fold(f32::MIN, f32::max));
                self.xf.user_rect(self.info, self.page, [x0, y0, x1, y1])
            })
            .chain(fallback)
    }

    /// The topmost comment's body under `p`: the one drawn last, in `/Annots` order (inspection lists
    /// comments by position, not in paint order). A Replace Text strikeout is grouped under its
    /// caret (`/RT /Group`), which holds the proposal, so the strikeout is hit as that caret: the
    /// proposal is picked by either part, not only by its small caret. A marker's hit is the
    /// framework's (`bridge::parts`).
    pub(super) fn comment_at(&self, p: Pos2) -> Option<&Annotation> {
        let under = |a: &&Annotation| self.screen_rects(a).any(|r| r.expand(3.0).contains(p));
        let strikes = self
            .info
            .annotations
            .iter()
            .filter(|a| !self.hidden && a.page == self.page && a.grouped && a.intent.as_deref() == Some("StrikeOutTextEdit"))
            .filter(under)
            .filter_map(|s| {
                let (page, index) = s.parent?;
                let caret = self.get(index).filter(|c| page == self.page && c.subtype == "Caret")?;
                Some((s.index, caret))
            });
        self.comments().filter(under).map(|a| (a.index, a)).chain(strikes).max_by_key(|(index, _)| *index).map(|(_, a)| a)
    }

    pub(crate) fn get(&self, index: usize) -> Option<&Annotation> {
        self.comments().find(|a| a.index == index)
    }

    /// The group subordinates (`/RT /Group`, ISO 32000-2 §12.5.6.2) on this page, each with the
    /// comment on this page that is its group's primary.
    pub(super) fn group_members(&self) -> Vec<(&Annotation, &Annotation)> {
        let all = &self.info.annotations;
        // Painted every frame a comment is selected: most documents have no group to look up.
        if self.hidden || !all.iter().any(|a| a.is_group_member() && a.page == self.page) {
            return Vec::new();
        }
        let primaries = pdfcraft_render::group_primaries(all);
        all.iter()
            .zip(primaries)
            .filter(|(a, _)| a.is_group_member() && a.page == self.page)
            .filter_map(|(a, p)| Some((a, all.get(p?).filter(|p| p.page == self.page && p.is_comment())?)))
            .collect()
    }

    /// The comment a click at `p` selects: the topmost one under it or, on a group subordinate,
    /// the group's primary, which stands for the group.
    pub(super) fn click_target(&self, p: Pos2) -> Option<&Annotation> {
        self.comment_at(p).or_else(|| self.member_at(p).map(|(_, p)| p))
    }

    /// The group subordinate under `p`, where no comment is, with its group's primary.
    fn member_at(&self, p: Pos2) -> Option<(&Annotation, &Annotation)> {
        self.group_members().into_iter().rev().find(|(m, _)| self.screen_rects(m).any(|r| r.expand(3.0).contains(p)))
    }

    /// The group member a click at `p` picked when it selects `selected`, its group's primary
    /// ([`CommentView::member`]): the subordinate under the pointer.
    pub(super) fn picked(&self, p: Pos2, selected: Option<(usize, usize)>) -> Option<((usize, usize), (usize, usize))> {
        let (m, primary) = self.comment_at(p).is_none().then(|| self.member_at(p)).flatten()?;
        let group = (primary.page, primary.index);
        (Some(group) == selected).then_some(((self.page, m.index), group))
    }

    pub(crate) fn rect_to_user(&self, r: Rect) -> [f64; 4] {
        let (a, b) = (self.to_user(r.left_top()), self.to_user(r.right_bottom()));
        [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])]
    }

    /// The same geometry drives the live image, its handles, and the edit on release: `pending` is
    /// the edit just released and not yet applied, `in_flight` the tool's edit while the pointer
    /// is down, in `map`'s document space.
    pub(crate) fn adjusted_rect(&self, map: &PageMap<'_>, a: &Annotation, in_flight: Option<AnnotationEdit>, pending: Option<&Edit>) -> Rect {
        if let Some(Edit::ResizeAnnotation { page, index, rect }) = pending
            && (*page, *index) == (self.page, a.index)
        {
            return self.xf.user_rect(self.info, self.page, a.shown(*rect, self.rotation()).map(|v| v as f32));
        }
        if let Some(Edit::MoveAnnotation { page, index, dx, dy }) = pending
            && (*page, *index) == (self.page, a.index)
        {
            let f = frame(a, self.rotation());
            return self.xf.user_rect(self.info, self.page, [f[0] + *dx as f32, f[1] + *dy as f32, f[2] + *dx as f32, f[3] + *dy as f32]);
        }
        match in_flight.and_then(|edit| bridge::edited_user_rect(map, a, &edit)) {
            Some(r) => self.xf.user_rect(self.info, self.page, r),
            None => self.frame_rect(a),
        }
    }
}
