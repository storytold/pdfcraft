//! Same-page mixed selection in Edit a PDF. Source references belong to one document
//! generation; a drag previews geometry and commits one engine edit on release.

use std::collections::HashMap;

use craft::behavior::geometry::{BoxAllow, BoxRules, BoxState, ScaleRule, TransformMode};
use craft::behavior::hit::HitShape;
use craft::behavior::item_marquee::MarqueeSelect;
use craft::behavior::kurbo::{BezPath, Point, Rect as DocRect};
use craft::behavior::press::{PressPhase, PressStart};
use craft::behavior::{CursorIcon, EditEvent, GesturePhase};
use craft::draw::ui::transform::{LineEnd, LineEnds, LineLook, RotateZone, TransformBox};
use craft::keymap::Mods;
use craft::pages::ui::{PageBody, PlacedPage};
use craft::ui::canvas_controls::SelectionOutline;
use craft::ui::contract::{Bind, Show as _};
use egui::{Pos2, Rect, Ui, Vec2};
use pdfcraft_engine::{Document, Edit, EditableObject, MAX_MOVE_OBJECTS, ObjectKind, ObjectTarget};
use pdfcraft_render::DocInfo;

use crate::canvas::page_parts::{Owner, PageLayer, PagePart, PagePress};
use crate::canvas::{DocView, PageGeometry, PageSession, PageXform};

#[derive(Default)]
pub(crate) struct ObjectSelection {
    generation: Option<u64>,
    cache: HashMap<usize, Result<Vec<EditableObject>, String>>,
    page: Option<usize>,
    selected: Vec<EditableObject>,
    /// Expected geometry after our own edit, for remapping indexes that grouping can change.
    pending: Option<Vec<EditableObject>>,
    pub notice: Option<String>,
    input_blocked: bool,
    /// A paragraph (page, block) to select once the document is at hand: Esc in the inline
    /// editor asks for it, and the next `prepare` selects it.
    select_paragraph: Option<(usize, usize)>,
    /// Modifiers held when a marquee drag started, so releasing Shift before the mouse button still extends.
    marquee_mods: Mods,
    /// A press on the canvas background picked up a drawn path ([`path_press_at`]): how far its drag has gone
    /// (screen), until the release moves the selection by it.
    path_drag: Option<Vec2>,
    /// A path whose shape our own edit changes: selected again by its reference once the document has it, as its
    /// box is not known before.
    reshaped: Option<ObjectTarget>,
    /// The end of the selected line being dragged, and where it is (document units), until its release.
    line_drag: Option<(LineEnd, Point)>,
}

impl ObjectSelection {
    pub fn count(&self) -> usize {
        self.selected.len()
    }

    /// The page and index of the one picture selected as an object, the way a single picture is selected.
    pub(crate) fn single_image(&self) -> Option<(usize, usize)> {
        match (self.page, self.selected.as_slice()) {
            (Some(page), [only]) if only.target.kind == ObjectKind::Image => Some((page, only.target.index)),
            _ => None,
        }
    }

    pub(crate) fn target_at(&self, index: usize) -> Option<ObjectTarget> {
        self.selected.get(index).map(|o| o.target)
    }

    /// The page and references of the objects selected together, if any: what Copy and Cut take.
    pub(crate) fn selection(&self) -> Option<(usize, Vec<ObjectTarget>)> {
        self.page.filter(|_| !self.selected.is_empty()).map(|page| (page, self.selected.iter().map(|o| o.target).collect()))
    }

    /// Select what a paste added to `page`, as Acrobat selects pasted objects: the objects of
    /// `after` (the page's inventory with the paste) that `before` (without it) didn't have. They
    /// are taken at the next `prepare`, which sees the new document generation.
    pub(crate) fn select_pasted(&mut self, page: usize, before: &[EditableObject], after: Vec<EditableObject>) {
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
        }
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
        self.select_paragraph = None;
        self.path_drag = None;
        self.reshaped = None;
        self.line_drag = None;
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
        let generation = doc.edit_generation();
        if self.generation != Some(generation) {
            self.cache.clear();
            let expected = self.pending.take();
            let reshaped = self.reshaped.take().and_then(|target| {
                let object = doc.editable_objects(self.page?).ok()?.into_iter().find(|o| o.target == target)?;
                Some(vec![object])
            });
            let remapped = reshaped.or_else(|| {
                self.page.zip(expected).and_then(|(page, expected)| {
                    let inventory = doc.editable_objects(page).ok()?;
                    let mut out = Vec::new();
                    for old in expected {
                        let mut matches = inventory.iter().filter(|o| {
                            o.target.kind == old.target.kind
                                && o.content_type == old.content_type
                                && o.text == old.text
                                && o.rect.iter().zip(old.rect).all(|(a, b)| (a - b).abs() < 0.01)
                        });
                        let object = matches.next()?;
                        if matches.next().is_some() || out.iter().any(|o: &EditableObject| o.target == object.target) {
                            return None;
                        }
                        out.push(object.clone());
                    }
                    Some(out)
                })
            });
            if let Some(objects) = remapped {
                self.selected = objects;
            } else {
                self.clear();
            }
            self.generation = Some(generation);
        } else {
            // A refused edit keeps the generation and the original selection.
            self.pending = None;
            self.reshaped = None;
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
    fn move_by(&mut self, page: usize, offset: [f64; 2]) -> Edit {
        let mut expected = self.selected.clone();
        for object in &mut expected {
            object.rect = [object.rect[0] + offset[0], object.rect[1] + offset[1], object.rect[2] + offset[0], object.rect[3] + offset[1]];
        }
        self.pending = Some(expected);
        Edit::MoveObjects { page, objects: self.selected.iter().map(|o| o.target).collect(), offset }
    }

    /// The objects of `page` that can be selected together, as `doc.editable_objects` lists them, or
    /// why they can't be.
    pub(crate) fn inventory(&mut self, doc: &Document, page: usize) -> Result<Vec<EditableObject>, String> {
        if self.cache.len() >= 8 && !self.cache.contains_key(&page) {
            self.cache.clear();
        }
        self.cache.entry(page).or_insert_with(|| doc.editable_objects(page)).clone()
    }
}

fn screen(xf: &PageXform, info: &DocInfo, page: usize, object: &EditableObject) -> Rect {
    xf.user_rect(info, page, object.rect.map(|v| v as f32))
}

/// How far a selected drawn path's outline and grip reach past its painted box (screen points). A line's box is only
/// as wide as its stroke: an outline round that alone would hide under the line, and a grip of it alone would be
/// hard to take again.
const PATH_PAD: f32 = 4.0;

/// `object`'s box on screen as its selection shows it and a drag takes it: a drawn path's with [`PATH_PAD`] round it.
fn selected_rect(xf: &PageXform, info: &DocInfo, page: usize, object: &EditableObject) -> Rect {
    let r = screen(xf, info, page, object);
    if object.target.kind == ObjectKind::Path { r.expand(PATH_PAD) } else { r }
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
    match session.objects.inventory(doc, page) {
        Ok(objects) if objects.len() > MAX_MOVE_OBJECTS => session.objects.notice = Some(tl!("Select at most 1000 objects at a time.").into()),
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

/// How far from a drawn line a press still picks it up (screen points).
const PATH_REACH: f32 = 4.0;

/// The topmost drawn path of `page` under `p` (screen): on its stroke, within [`PATH_REACH`], or inside its fill.
/// Its [`ObjectKind::Path`] index.
pub(crate) fn path_at(doc: &Document, info: &DocInfo, page: usize, xf: &PageXform, p: Pos2) -> Option<usize> {
    let (vx, vy) = xf.screen_to_view(p);
    let (vx, vy) = (f64::from(vx), f64::from(vy));
    let page_info = info.pages.get(page)?;
    let u = page_info.view_to_user_f64(vx, vy);
    // The reach in displayed points, then in user space, which a page's /UserUnit scales.
    let reach = f64::from(PATH_REACH / xf.zoom().max(1e-3));
    let r = page_info.view_to_user_f64(vx + reach, vy);
    doc.path_at(page, u, (r[0] - u[0]).hypot(r[1] - u[1]))
}

/// The object under `p` among the page's `objects`: added content over text over drawn paths over pictures, so a
/// page-sized background picture does not hide editable labels, added notes or the lines drawn over it, and within
/// each kind the last, as the single-item tools take it. A path is under `p` on its stroke or inside its fill, not
/// anywhere in its box, so the inside of a drawn frame stays free.
fn object_at(doc: &Document, xf: &PageXform, info: &DocInfo, page: usize, objects: &[EditableObject], p: Pos2) -> Option<ObjectTarget> {
    let in_box = |kind| objects.iter().rev().find(|o| o.target.kind == kind && screen(xf, info, page, o).expand(2.0).contains(p)).map(|o| o.target);
    let on_path = || {
        let index = path_at(doc, info, page, xf, p)?;
        let target = ObjectTarget { kind: ObjectKind::Path, index };
        if !objects.iter().any(|o| o.target == target) {
            return None;
        }
        // A picture painted over the path hides it where the picture shows: inside its placement
        // and clips, and not see-through there.
        let (vx, vy) = xf.screen_to_view(p);
        let u = info.pages.get(page)?.view_to_user_f64(f64::from(vx), f64::from(vy));
        let hidden =
            doc.page_images(page).iter().any(|image| image.contains(u) && !doc.path_painted_over(page, index, image) && doc.image_shows_at(image, u));
        (!hidden).then_some(target)
    };
    in_box(ObjectKind::Added).or_else(|| in_box(ObjectKind::Text)).or_else(on_path).or_else(|| in_box(ObjectKind::Image))
}

/// An unmodified press at `p` on `page` that no part took: on a drawn path, it selects the path (or keeps the
/// selection it is in) and its drag moves the selection, as a press on a picture does. A path has no single-item
/// tool of its own. Returns whether the press was taken; `false` (an area selection begins) away from every path,
/// and while text is being typed, whose area selection finishes it.
pub(crate) fn path_press_at(session: &mut PageSession, doc: &Document, info: &DocInfo, page: usize, xf: &PageXform, p: Pos2) -> bool {
    if session.content.draft.is_some() || session.line_editor.as_ref().is_some_and(|e| e.has_changes()) {
        return false;
    }
    let Some(index) = path_at(doc, info, page, xf, p) else { return false };
    let target = ObjectTarget { kind: ObjectKind::Path, index };
    let Some(object) = session.objects.inventory(doc, page).ok().and_then(|objects| objects.into_iter().find(|o| o.target == target)) else {
        return false;
    };
    leave_single(session);
    let s = &mut session.objects;
    if !(s.page == Some(page) && s.selected.iter().any(|o| o.target == target)) {
        s.clear();
        s.page = Some(page);
        s.selected.push(object);
    }
    s.path_drag = Some(Vec2::ZERO);
    session.pending_page = Some((page, None));
    true
}

/// The drag of a path [`path_press_at`] picked up has reached `offset` (screen) from its press.
pub(crate) fn drag_path(session: &mut PageSession, offset: Vec2) {
    if let Some(drag) = &mut session.objects.path_drag {
        *drag = offset;
    }
}

/// The drag of a path [`path_press_at`] picked up ends without a move (Escape, or the canvas lost the press).
pub(crate) fn cancel_path_drag(session: &mut PageSession) {
    session.objects.path_drag = None;
}

/// The press [`path_press_at`] took comes up at `pos`, having gone down at `start`: the move of the selection, when
/// it went past 3 points. `None` (and nothing to do) for a press that picked up no path.
pub(crate) fn end_path_drag(session: &mut PageSession, doc: &Document, start: Pos2, pos: Pos2, geo: PageGeometry<'_>) -> Option<Option<Edit>> {
    session.objects.path_drag.take()?;
    let page = session.objects.page?;
    Some(move_selection(session, doc, page, start, pos, geo))
}

/// The objects selected together on `page` dragged from `start` to `pos` (screen): their move, when it went past
/// 3 points and no other edit waits.
fn move_selection(session: &mut PageSession, doc: &Document, page: usize, start: Pos2, pos: Pos2, geo: PageGeometry<'_>) -> Option<Edit> {
    if start.distance(pos) <= 3.0 || session.pending_edit.is_some() {
        return None;
    }
    let xf = session.page_xform(page, geo)?;
    let (a, b) = (xf.screen_to_view(start), xf.screen_to_view(pos));
    match doc.object_move_offset(page, [f64::from(b.0 - a.0), f64::from(b.1 - a.1)]) {
        Ok(offset) => Some(session.objects.move_by(page, offset)),
        Err(_) => {
            session.objects.notice = Some(tl!("These objects could not be moved. Select them again and try a smaller move.").into());
            None
        }
    }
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
    let Some(object) = object_at(doc, xf, info, page, &objects, p).and_then(|t| objects.iter().find(|o| o.target == t)) else {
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
        s.notice = Some(tl!("Select at most 1000 objects at a time.").into());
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
            ModifiedTarget::Objects(objects) => object_at(doc, &xf, info, press.page, &objects, start.origin).is_some(),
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
    // A path joins only when wholly inside: a frame or background rectangle round the area stays out.
    let items = objects
        .iter()
        .filter(|_| sweeps)
        .map(|o| (o.target, screen(&xf, info, page, o)))
        .filter(|(t, r)| t.kind != ObjectKind::Path || area.contains_rect(*r));
    let targets = sweep.selection(items);
    if targets.len() > MAX_MOVE_OBJECTS {
        session.objects.notice = Some(tl!("Select at most 1000 objects at a time.").into());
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
/// of the paragraph open for typing. A drag shows the outlines offset by this pass's `presses` of the parts;
/// its release is [`objects_press`]'s.
// PLAN: contract A-6 has no `presses` parameter; the live drag offset is read from the pass's presses of the
// parts (pdf-canvas-w9 calls this with the `PagePress`es `PageParts` reported)
pub(crate) fn object_controls(
    ui: &mut Ui,
    body: &PageBody<'_>,
    session: &mut PageSession,
    doc: &Document,
    info: &DocInfo,
    presses: &[PagePress],
    geo: PageGeometry<'_>,
) -> Option<Edit> {
    let mut edit = None;
    for placed in body.pages {
        let page = placed.page;
        let xf = geo.xform_of(placed);
        let s = &session.objects;
        if s.page != Some(page) || s.selected.is_empty() {
            continue;
        }
        let offset = presses
            .iter()
            .filter(|p| p.page == page && matches!(p.owner, Owner::Objects { .. } | Owner::Frame { .. }))
            .find_map(|p| match &p.phase {
                PressPhase::DragStart { start, pos, .. } | PressPhase::Drag { start, pos, .. } => Some(*pos - start.origin),
                _ => None,
            })
            .or(s.path_drag)
            .unwrap_or(Vec2::ZERO);
        // One drawn path selected and still: its handles, as Acrobat shows them.
        if s.selected.len() == 1
            && offset == Vec2::ZERO
            && let Some(object) = s.selected.first().filter(|o| o.target.kind == ObjectKind::Path).cloned()
            && let Some((bounds, line)) = doc.path_shape(page, object.target.index)
            && let Some(made) = path_handles(ui, body, session, &xf, info, page, object.target, bounds, line)
        {
            edit = edit.or(made);
            continue;
        }
        let s = &session.objects;
        let rects: Vec<Rect> = s.selected.iter().map(|o| selected_rect(&xf, info, page, o)).collect();
        let shown: Vec<BezPath> = rects.iter().map(|r| outline_path(body, r.translate(offset))).collect();
        SelectionOutline::solid(tl!("Selected object"), &shown).color(accent_ink(ui, 1.0)).show_at(ui, body.rect);
        if rects.len() > 1 {
            let union = rects.iter().fold(Rect::NOTHING, |u, r| u.union(*r)).translate(offset).expand(4.0);
            let group = [outline_path(body, union)];
            SelectionOutline::faint(tl!("Selected objects"), &group).color(accent_ink(ui, 1.0)).show_at(ui, body.rect);
        }
    }
    edit
}

/// The smallest side, in user-space points, a shape's box has for resize handles: a flatter one (a run of level
/// segments) keeps only its outline, as scaling it across would mean nothing.
const LEAST_SHAPE_SIDE: f64 = 0.5;

/// The handles of drawn path `target`, the one object selected on `page`, as Acrobat's: a straight line's two ends,
/// each dragged on its own, or round any other shape a box whose corners and sides resize it (⇧ keeps its
/// proportions) and whose knob turns it. A drag inside stays the selection's move ([`objects_press`]). `None` when
/// the path takes no handles (the caller outlines it); else the change a release makes, if any.
#[allow(clippy::too_many_arguments)]
fn path_handles(
    ui: &mut Ui,
    body: &PageBody<'_>,
    session: &mut PageSession,
    xf: &PageXform,
    info: &DocInfo,
    page: usize,
    target: ObjectTarget,
    bounds: [f64; 4],
    line: Option<[[f64; 2]; 2]>,
) -> Option<Option<Edit>> {
    let view = &body.view;
    let to_doc = |[x, y]: [f64; 2]| view.to_doc(crate::edit_text_ui::user_to_screen(xf, info, page, x, y));
    let to_user = |p: Point| {
        let (vx, vy) = xf.screen_to_view(view.to_screen(p));
        info.pages.get(page).map(|p| p.view_to_user(vx, vy)).map(|u| [f64::from(u[0]), f64::from(u[1])])
    };
    if let Some([from, to]) = line {
        let (a, b) = (to_doc(from), to_doc(to));
        let (a, b) = match session.objects.line_drag {
            Some((LineEnd::From, at)) => (at, b),
            Some((LineEnd::To, at)) => (a, at),
            _ => (a, b),
        };
        let mut shown = BezPath::new();
        shown.move_to(a);
        shown.line_to(b);
        SelectionOutline::solid(tl!("Selected object"), &[shown]).color(accent_ink(ui, 1.0)).show_at(ui, body.rect);
        let rect = DocRect::from_points(a, b);
        let out = TransformBox::new(tl!("Line"), Bind::given(BoxState::new(corners(rect), rect.center())), rect, 0.0)
            .line(LineLook::new(a, b).ends(LineEnds::Free))
            .inside_moves(false)
            .reference_point(false)
            .session_arrows(false)
            .show_at(ui, body.rect);
        let Some(drag) = out.line_end else { return Some(None) };
        return Some(match drag.phase {
            GesturePhase::Begin | GesturePhase::Update => {
                session.objects.line_drag = Some((drag.end, drag.at));
                None
            }
            GesturePhase::Commit => {
                session.objects.line_drag = None;
                let (fixed, moved) = match drag.end {
                    LineEnd::From => (to, from),
                    _ => (from, to),
                };
                let map = turn_about(fixed, moved, to_user(drag.at)?)?;
                (session.pending_edit.is_none()).then(|| reshape(session, page, target, map))
            }
            _ => {
                session.objects.line_drag = None;
                None
            }
        });
    }
    let [x0, y0, x1, y1] = bounds;
    if x1 - x0 < LEAST_SHAPE_SIDE || y1 - y0 < LEAST_SHAPE_SIDE {
        return None;
    }
    let rect = DocRect::from_points(to_doc([x0, y0]), to_doc([x1, y1]));
    let quad = corners(rect);
    let rules = BoxRules::in_mode(TransformMode::Free).with_scale(ScaleRule::Free).with_allow(BoxAllow::new(true, false, false));
    let out = TransformBox::new(tl!("Shape"), Bind::given(BoxState::new(quad, rect.center())), rect, 0.0)
        .rules(rules)
        .reference_point(false)
        .rotate_zone(RotateZone::Knob)
        .round_handles(true)
        .inside_moves(false)
        .session_arrows(false)
        .show_at(ui, body.rect);
    let mut edit = None;
    for event in out.edit.events.iter() {
        if let EditEvent::Commit { after, .. } = event
            && session.pending_edit.is_none()
            && let Some(map) = quad_map(quad, after.quad, &to_user)
        {
            edit = Some(reshape(session, page, target, map));
        }
    }
    Some(edit)
}

/// `r`'s corners clockwise from the top left, as a box's quad has them.
fn corners(r: DocRect) -> [Point; 4] {
    [Point::new(r.x0, r.y0), Point::new(r.x1, r.y0), Point::new(r.x1, r.y1), Point::new(r.x0, r.y1)]
}

/// The user-space affine map taking quad `start` to quad `end` (document units, mapped to user space by `to_user`),
/// by three of their corners; `None` for a flat quad or one that did not change.
fn quad_map(start: [Point; 4], end: [Point; 4], to_user: &dyn Fn(Point) -> Option<[f64; 2]>) -> Option<[f64; 6]> {
    let user = |q: [Point; 4]| -> Option<[[f64; 2]; 4]> { Some([to_user(q[0])?, to_user(q[1])?, to_user(q[2])?, to_user(q[3])?]) };
    let (s, e) = (user(start)?, user(end)?);
    // The frame of a quad: its corner 3 as the origin, its sides to corners 2 and 0 as the axes.
    let frame =
        |c: [[f64; 2]; 4]| pdfcraft_content::Matrix([c[2][0] - c[3][0], c[2][1] - c[3][1], c[0][0] - c[3][0], c[0][1] - c[3][1], c[3][0], c[3][1]]);
    let map = frame(s).invert()?.then(&frame(e)).0;
    let unchanged = map.iter().zip([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]).all(|(a, b)| (a - b).abs() < 1e-9);
    (map.iter().all(|v| v.is_finite()) && !unchanged).then_some(map)
}

/// The user-space map that keeps `fixed` and takes `moved` to `to`: a turn and scale about `fixed`, as a line's end
/// drag makes. `None` when either end would meet the other.
fn turn_about(fixed: [f64; 2], moved: [f64; 2], to: [f64; 2]) -> Option<[f64; 6]> {
    let (vx, vy) = (moved[0] - fixed[0], moved[1] - fixed[1]);
    let (wx, wy) = (to[0] - fixed[0], to[1] - fixed[1]);
    let len = vx * vx + vy * vy;
    if len < 1e-12 || wx * wx + wy * wy < 1e-6 {
        return None;
    }
    // w / v as complex numbers: the turn and scale.
    let (p, q) = ((wx * vx + wy * vy) / len, (wy * vx - wx * vy) / len);
    let (a, b, c, d) = (p, q, -q, p);
    let map = [a, b, c, d, fixed[0] - (a * fixed[0] + c * fixed[1]), fixed[1] - (b * fixed[0] + d * fixed[1])];
    map.iter().all(|v| v.is_finite()).then_some(map)
}

/// The change of path `target`'s shape by `map`, with the path selected again once it is made.
fn reshape(session: &mut PageSession, page: usize, target: ObjectTarget, map: [f64; 6]) -> Edit {
    session.objects.reshaped = Some(target);
    Edit::TransformPath { page, index: target.index, map }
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
        let s = &session.objects;
        if s.page != Some(page) || s.selected.is_empty() {
            continue;
        }
        out.extend(s.selected.iter().enumerate().map(|(index, o)| {
            // A straight line is taken along itself, not anywhere in its box, as its handles show it.
            let line = (o.target.kind == ObjectKind::Path).then(|| doc.path_shape(page, o.target.index)).flatten().and_then(|(_, line)| line);
            let shape = match line {
                Some(ends) => HitShape::polyline_within(
                    ends.iter().map(|[x, y]| crate::edit_text_ui::user_to_screen(&xf, info, page, *x, *y)).collect(),
                    false,
                    PATH_REACH + PATH_PAD,
                ),
                None => HitShape::Rect(selected_rect(&xf, info, page, o)),
            };
            PagePart::new(Owner::Objects { index }, page, shape, PageLayer::Placed).cursor(CursorIcon::Move)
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
        PressPhase::Release { start, pos, .. } => move_selection(session, doc, page, start.origin, pos, geo),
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
        return Some(session.objects.move_by(page, offset));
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

/// The accent as outline ink: production outlines the selection and the editable paragraphs in blue, not in
/// the overlay grey the outline component defaults to.
pub(crate) fn accent_ink(ui: &egui::Ui, share: f32) -> craft::ui::style::DataColor {
    let [r, g, b, a] = craft::ui::runtime::env::Env::of(ui).tokens.color.accent.solid.0;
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

    /// A selected line's outline stands clear of its stroke, so it shows; other objects keep their own box.
    #[test]
    fn a_selected_path_is_outlined_and_gripped_clear_of_its_stroke() {
        let page = pdfcraft_render::PageInfo { width: 400.0, height: 500.0, label: String::new(), crop: [0.0, 0.0, 400.0, 500.0], rotation: 0 };
        let info = DocInfo { pages: vec![page], ..Default::default() };
        let xf = PageXform { rect: Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 500.0)), rot: 0, pw: 400.0, ph: 500.0 };
        let object = |kind| EditableObject { target: t(kind, 0), rect: [50.0, 249.0, 350.0, 251.0], content_type: "path", text: None };
        let line = object(ObjectKind::Path);
        let stroke = screen(&xf, &info, 0, &line);
        assert!((stroke.height() - 2.0).abs() < 1e-3, "{stroke:?}");
        let shown = selected_rect(&xf, &info, 0, &line);
        assert_eq!(shown, stroke.expand(PATH_PAD));
        assert!(shown.height() >= stroke.height() + 2.0 * PATH_PAD - 1e-3);
        let text = object(ObjectKind::Text);
        assert_eq!(selected_rect(&xf, &info, 0, &text), screen(&xf, &info, 0, &text));
    }

    #[test]
    fn one_object_deletes_with_its_own_edit_and_none_with_nothing() {
        assert!(matches!(Edit::delete_objects(2, vec![t(ObjectKind::Image, 4)]), Some(Edit::EditPageImage { page: 2, index: 4, .. })));
        assert!(Edit::delete_objects(0, Vec::new()).is_none());
    }
}
