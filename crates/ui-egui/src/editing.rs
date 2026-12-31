//! Editing glue: apply engine edits from the UI, undo/redo, save/save-as, and the
//! "save changes?" prompt when closing a tab or quitting with unsaved edits.

use craft::behavior::edit_history::Step;
use pdfcraft_engine::Edit;

use crate::PdfCraftApp;
use crate::content_ui::TextDraft;

mod close;
pub(crate) mod save;

#[cfg(not(target_arch = "wasm32"))]
pub use craft::dialogs::save::SaveTarget;
pub use save::PendingLock;
#[cfg(target_arch = "wasm32")]
pub use save::SaveTarget;
#[cfg(test)]
use save::unredacted_file_name;

struct ScrollTarget {
    object: pdfcraft_cos::ObjRef,
    widget: Option<pdfcraft_cos::ObjRef>,
    xfa: Option<(String, u64)>,
}

/// The scroll commit either settled, was refused without reopening, or must reopen its refused draft.
enum ScrollCommit {
    Settled,
    Refused,
    Reopen(crate::forms_ui::Focus),
}

/// Keep the draft on its widget if it can still take focus, otherwise use the next available field stop.
/// Every non-batch edit in `edit`, including those inside nested batches.
fn leaf_edits(edit: &Edit) -> Vec<&Edit> {
    match edit {
        Edit::Batch { edits, .. } => edits.iter().flat_map(leaf_edits).collect(),
        other => vec![other],
    }
}

fn reopen_widget(
    form: &[pdfcraft_engine::FormField],
    info: &pdfcraft_render::DocInfo,
    field: pdfcraft_cos::ObjRef,
    preferred: usize,
) -> Option<usize> {
    let mut eligible = crate::forms_ui::tab_order(form, info).into_iter().filter_map(|(fi, wi)| (form[fi].obj == field).then_some(wi));
    let first = eligible.next()?;
    Some(if first == preferred || eligible.any(|wi| wi == preferred) { preferred } else { first })
}

/// Move a position to the same option (including its duplicate occurrence) in a reordered list.
fn remap_choice_indices(before: &[(String, String)], after: &[(String, String)], picked: &[usize]) -> Option<Vec<usize>> {
    if before == after {
        return picked.iter().all(|&index| index < before.len()).then(|| picked.to_vec());
    }

    let mut positions = std::collections::HashMap::<_, std::collections::VecDeque<_>>::new();
    for (index, option) in after.iter().enumerate() {
        positions.entry(option).or_default().push_back(index);
    }
    // Consume even unselected occurrences so a selected duplicate keeps its original ordinal.
    let remapped: Vec<_> = before.iter().map(|option| positions.get_mut(option).and_then(|indices| indices.pop_front())).collect();
    picked.iter().map(|&index| remapped.get(index).copied().flatten()).collect()
}

/// A commit or reset can change a field in any view, including one updated by a calculation.
fn refresh_open_form_drafts(
    views: &mut [crate::DocView],
    id: pdfcraft_engine::DocId,
    before: &[pdfcraft_engine::FormField],
    after: &[pdfcraft_engine::FormField],
) {
    use crate::forms_ui::{draft_text, focused_field, refresh_draft};
    for focus in views.iter_mut().filter(|v| v.id == id).filter_map(|v| v.session.forms.focus.as_mut()) {
        if let (Some(old), Some(new)) = (focused_field(focus, before), focused_field(focus, after))
            && (old.value != new.value || old.options != new.options)
        {
            let old_text = draft_text(old);
            let new_text = draft_text(new);
            if old.value != new.value || old_text != new_text {
                refresh_draft(focus, (&old_text, &old.value), (new_text, &new.value));
            }
        }
    }
}

/// Text typed into a new text box that isn't added to the page yet.
fn new_text_typed(v: &crate::DocView) -> bool {
    v.session.content.draft.as_ref().is_some_and(|d| d.index.is_none() && !d.text.trim().is_empty())
}

/// Clear an unfinished page-anchored drawing or composer when a page edit shifts or removes `page`.
fn clear_shifted_page_comment_state(view: &mut crate::DocView, shifted_from: usize) {
    // The shape being clicked out is on the tool's page.
    if !view.session.comments.tool.drawing().is_empty() && view.session.comments.tool.page >= shifted_from {
        view.session.comments.tool.cancel_drawing();
    }
    if view.session.comments.composer.as_ref().is_some_and(|c| !matches!(c.kind, crate::comments::ComposerKind::Edit(_)) && c.page >= shifted_from) {
        view.session.comments.composer = None;
    }
}

/// Drop paragraph and added-item references whose page slot may now hold another page. An editor
/// with unsaved typing is kept so the user's text is not lost.
fn clear_page_list_references(view: &mut crate::DocView) {
    if view.session.line_editor.as_ref().is_some_and(|editor| !editor.has_changes()) {
        view.session.line_editor = None;
    }
    view.session.content.selected = None;
}

/// Keeps the pages (or comment) the user acted on selected, where they now are. `annots_before`
/// is the page's annotations before a delete or a paste of comments (empty for other edits);
/// `across_pages`, for markup on a text selection across pages, the page that selection ends on.
fn select_after_edit(
    view: &mut crate::DocView,
    edit: &Edit,
    info: &pdfcraft_render::DocInfo,
    annots_before: &[pdfcraft_render::Annotation],
    quick_tool: crate::QuickTool,
    across_pages: Option<usize>,
) {
    match edit {
        Edit::MovePages { pages, to } => {
            clear_page_list_references(view);
            clear_shifted_page_comment_state(view, 0);
            let n = pages.iter().collect::<std::collections::BTreeSet<_>>().len();
            let to = (*to).min(info.pages.len() - n);
            view.select_pages(&(to..to + n).collect::<Vec<_>>());
        }
        Edit::DuplicatePages { pages, at: Some(at) } => {
            clear_page_list_references(view);
            clear_shifted_page_comment_state(view, *at);
            let n = pages.iter().collect::<std::collections::BTreeSet<_>>().len();
            let at = (*at).min(info.pages.len().saturating_sub(n));
            view.select_pages(&(at..at + n).collect::<Vec<_>>());
        }
        Edit::InsertBlankPage { at, .. } => {
            clear_page_list_references(view);
            clear_shifted_page_comment_state(view, *at);
            view.select_pages(&[(*at).min(info.pages.len() - 1)]);
        }
        Edit::InsertPagesFrom { at, .. } => {
            clear_page_list_references(view);
            clear_shifted_page_comment_state(view, *at);
        }
        Edit::DeletePages { pages } => {
            clear_page_list_references(view);
            if let Some(&first) = pages.iter().min() {
                clear_shifted_page_comment_state(view, first);
            }
            view.clear_page_selection(None);
        }
        Edit::ReplacePages { .. } => {
            clear_page_list_references(view);
        }
        // A stroke drawn with the pen stays unselected, so the selection box and
        // author popup don't sit over the next stroke (#429).
        Edit::AddAnnotation(a)
            if matches!(a.shape, pdfcraft_engine::Shape::Ink { .. } | pdfcraft_engine::Shape::FreehandHighlight { .. })
                && matches!(
                    quick_tool,
                    crate::QuickTool::Comment(crate::comments::CommentTool::Ink | crate::comments::CommentTool::FreehandHighlight)
                ) =>
        {
            view.session.comments.clear_selection();
        }
        Edit::AddAnnotation(a) => {
            // Select the new comment alone (appended last among the page's comments).
            let newest = info.annotations.iter().filter(|x| x.page == a.page && !x.is_reply()).map(|x| x.index).max();
            view.session.comments.clear_selection();
            if let Some(n) = newest {
                view.session.comments.select_keys(&[(a.page, n)]);
            }
            view.session.comments.reveal = true;
            // A new highlight opens its note for typing straight away, as in Acrobat,
            // unless a note typed into another card is still unsaved.
            if let (pdfcraft_engine::Shape::TextMarkup { kind: pdfcraft_engine::Markup::Highlight, .. }, Some(n)) = (&a.shape, newest)
                && a.contents.is_empty()
                && view.session.comments.panel.editing.is_none()
            {
                view.session.comments.open_editor(a.page, n, String::new());
            }
        }
        // Markup on a text selection across pages (marked so when it was made,
        // [`crate::DocView::selection_marks_edit`]; other batches of comments, such as Redact's
        // page range or search, are not) is followed up as one markup is: on the page the
        // selection ends, where the drag finished and is on screen, its comment selected and, for
        // a highlight, its note open. One level: the batch holds only `AddAnnotation`s.
        Edit::Batch { edits, .. } if across_pages.is_some() && edits.iter().all(|e| matches!(e, Edit::AddAnnotation(_))) => {
            // The selection's pages are in page order: dragged back up, it ends on the first.
            let on_head = edits.iter().find(|e| matches!(e, Edit::AddAnnotation(a) if Some(a.page) == across_pages));
            if let Some(head) = on_head.or(edits.last()) {
                select_after_edit(view, head, info, &[], quick_tool, None);
            }
        }
        // A group moved together stays selected (its positions don't change), so it
        // can be moved or copied again; anything else in a batch clears the selection.
        Edit::Batch { edits, .. } if edits.iter().all(|e| matches!(e, Edit::MoveAnnotation { .. })) => {}
        // Set Page Boxes over pages with different /UserUnit is a batch too; like one SetPageBox it keeps the selection.
        Edit::Batch { edits, .. } if edits.iter().all(|e| matches!(e, Edit::SetPageBox { .. })) => {}
        Edit::Batch { .. } => view.session.comments.clear_selection(),
        // The copies the paste added (and nothing that was there before): select them all.
        Edit::PasteComments { page, .. } => {
            let new: Vec<(usize, usize)> = info
                .annotations
                .iter()
                .filter(|x| x.page == *page && !x.is_reply() && !annots_before.iter().any(|b| b.name == x.name))
                .map(|x| (*page, x.index))
                .collect();
            view.session.comments.clear_selection();
            if !new.is_empty() {
                // The first copy leads, as it did when it was the primary.
                view.session.comments.select_keys(&new);
                view.session.comments.reveal = true;
            }
        }
        _ => {}
    }
}

/// The pages whose widgets differ between two form states, and the (field, page) pairs whose
/// value changed and so must not be drawn from the baked page.
fn form_edit_pages(
    before: &[pdfcraft_engine::FormField],
    after: &[pdfcraft_engine::FormField],
) -> (std::collections::BTreeSet<usize>, Vec<(String, usize)>) {
    let mut changed_pages = std::collections::BTreeSet::new();
    let mut unbaked = Vec::new();
    for f in after {
        let pages = |field: &pdfcraft_engine::FormField| field.widgets.iter().filter_map(|w| w.page).collect::<Vec<_>>();
        match before.iter().find(|old| old.name == f.name) {
            Some(old) if old == f => {}
            Some(old) => {
                changed_pages.extend(pages(f));
                changed_pages.extend(pages(old));
                if old.value != f.value {
                    unbaked.extend(pages(f).into_iter().map(|p| (f.name.clone(), p)));
                }
            }
            None => {
                changed_pages.extend(pages(f));
                unbaked.extend(pages(f).into_iter().map(|p| (f.name.clone(), p)));
            }
        }
    }
    for old in before.iter().filter(|old| !after.iter().any(|f| f.name == old.name)) {
        changed_pages.extend(old.widgets.iter().filter_map(|w| w.page));
    }
    (changed_pages, unbaked)
}

/// The single-object tool's selection before a restack, identified by what does not change when
/// only the page's painting order does. Its index is remapped afterwards, so the paragraph,
/// picture or added item stays selected for the next Manage levels button.
struct RestackSelection {
    page: usize,
    target: pdfcraft_engine::ObjectTarget,
    kind: pdfcraft_engine::ObjectKind,
    content_type: &'static str,
    text: Option<String>,
    rect: [f64; 4],
}

/// The picture tool's picture when the object inventory doesn't list it as an Image (an added
/// picture): its `page_images` identity, which a restack does not change.
struct PictureSelection {
    page: usize,
    object: Option<pdfcraft_cos::ObjRef>,
    rect: [f64; 4],
    matrix: [f64; 6],
    added: Option<usize>,
    added_position: Option<usize>,
}

fn restack_selection(
    session: &crate::canvas::PageSession,
    doc: &pdfcraft_engine::Document,
    edit: &Edit,
) -> (Vec<RestackSelection>, Option<PictureSelection>) {
    use pdfcraft_engine::{ObjectKind, ObjectTarget};
    let page = match edit {
        Edit::RestackObject { page, .. } | Edit::RestackObjects { page, .. } => *page,
        _ => return (Vec::new(), None),
    };
    let Ok(objects) = doc.editable_objects(page) else { return (Vec::new(), None) };
    let found = |target: ObjectTarget| {
        objects.iter().find(|o| o.target == target).map(|object| RestackSelection {
            page,
            target,
            kind: object.target.kind,
            content_type: object.content_type,
            text: object.text.clone(),
            rect: object.rect,
        })
    };
    let mut out = Vec::new();
    let mut picture = None;
    // Each tool's selection is followed separately: Manage levels can hold an added picture while
    // the picture tool also holds one, and both must stay on what moved.
    if let Some(editor) = session.line_editor.as_ref().filter(|e| e.page == page)
        && let Some(selection) = found(ObjectTarget { kind: ObjectKind::Text, index: editor.block })
    {
        out.push(selection);
    }
    if let Some(selection) = session.image_selection.as_ref().filter(|s| s.page == page) {
        if let Some(found) = found(ObjectTarget { kind: ObjectKind::Image, index: selection.index }) {
            out.push(found);
        } else if let Some(image) = doc.page_images(page).get(selection.index) {
            // An added picture is not listed as an Image: follow it by its own identity, never by
            // the Added index read as an Image index. Its Added target follows the restack mapping.
            let pairs = doc.added_image_indexes(page);
            let added_pair = pairs.iter().find(|(image_index, _)| *image_index == selection.index).copied();
            let added = added_pair.map(|(_, added)| added);
            let added_position = added_pair.map(|(_, added)| {
                pairs.iter().take_while(|(image_index, _)| *image_index != selection.index).filter(|(_, other)| *other == added).count()
            });
            picture = Some(PictureSelection { page, object: image.object, rect: image.rect, matrix: image.matrix, added, added_position });
        }
    }
    if let Some((_, index)) = session.content.selected.filter(|(at, _)| *at == page)
        && let Some(selection) = found(ObjectTarget { kind: ObjectKind::Added, index })
    {
        out.push(selection);
    }
    (out, picture)
}

/// After an applied edit: a restack only reorders the page's content, so the objects selected together stay
/// selected (remapped by their unchanged geometry at the next refresh), and the single tool's selection follows its
/// object to its new index.
fn after_restack(
    session: &mut crate::canvas::PageSession,
    doc: &pdfcraft_engine::Document,
    edit: &Edit,
    before: (Vec<RestackSelection>, Option<PictureSelection>),
    unchanged: bool,
    moved: &[(pdfcraft_engine::ObjectTarget, pdfcraft_engine::ObjectTarget)],
) {
    // A no-op restack (the object was already at that end) leaves every index as it was: keep the
    // selection's index instead of matching it to a look-alike object.
    if !unchanged {
        if let Edit::RestackObject { page, .. } | Edit::RestackObjects { page, .. } = edit
            && session.objects.page() == Some(*page)
        {
            session.objects.keep_after_restack(moved, doc.content_generation());
        }
        let (before, picture) = before;
        for old in before {
            re_resolve_restacked_selection(session, doc, old, moved);
        }
        if let Some(pic) = picture
            && session.image_selection.as_ref().is_some_and(|s| s.page == pic.page)
        {
            // Prefer the stream-ownership identity the restack mapping carried to the new Added
            // target; fall back to matching geometry only when no valid identity mapping exists.
            let mapped = pic.added.and_then(|added| {
                let target = pdfcraft_engine::ObjectTarget { kind: pdfcraft_engine::ObjectKind::Added, index: added };
                let new_added = moved.iter().find(|(old, _)| *old == target).map(|(_, new)| new)?;
                if new_added.kind != pdfcraft_engine::ObjectKind::Added {
                    return None;
                }
                let images: Vec<usize> = doc
                    .added_image_indexes(pic.page)
                    .into_iter()
                    .filter(|(_, added_index)| *added_index == new_added.index)
                    .map(|(image_index, _)| image_index)
                    .collect();
                match pic.added_position {
                    Some(position) => images.get(position).copied(),
                    None => images.first().copied(),
                }
            });
            if let Some(index) = mapped {
                if let Some(selection) = session.image_selection.as_mut() {
                    selection.index = index;
                }
            } else {
                let images = doc.page_images(pic.page);
                let mut matches = images.iter().enumerate().filter(|(_, image)| {
                    image.object == pic.object
                        && image.rect.iter().zip(pic.rect).all(|(a, b)| (a - b).abs() < 0.01)
                        && image.matrix.iter().zip(pic.matrix).all(|(a, b)| (a - b).abs() < 1e-6)
                });
                let found = matches.next().filter(|_| matches.clone().next().is_none());
                match found {
                    Some((index, _)) => {
                        if let Some(selection) = session.image_selection.as_mut() {
                            selection.index = index;
                        }
                    }
                    // Several look-alikes: as for any other picture, don't pick the first.
                    None => session.image_selection = None,
                }
            }
        }
    }
}

/// Follows the single tool's selection to the index a restack moved it to, or drops it when it
/// cannot be found again.
fn re_resolve_restacked_selection(
    session: &mut crate::canvas::PageSession,
    doc: &pdfcraft_engine::Document,
    old: RestackSelection,
    moved: &[(pdfcraft_engine::ObjectTarget, pdfcraft_engine::ObjectTarget)],
) {
    use pdfcraft_engine::ObjectKind;
    // Restacking keeps an object's text, type and box, so those identify it at its new index.
    let remapped = doc.editable_objects(old.page).ok().and_then(|objects| {
        let alike = |o: &pdfcraft_engine::EditableObject| {
            o.target.kind == old.kind
                && o.content_type == old.content_type
                && o.text == old.text
                && o.rect.iter().zip(old.rect).all(|(a, b)| (a - b).abs() < 0.01)
        };
        // Where the engine put it, when that is still what it looks like.
        if let Some((_, to)) = moved.iter().find(|(from, _)| *from == old.target)
            && let Some(object) = objects.iter().find(|o| o.target == *to && alike(o))
        {
            return Some(object.clone());
        }
        let mut matches = objects.into_iter().filter(|o| alike(o));
        // Two images can share a box: an ambiguous match must not select the first one.
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    });
    match old.kind {
        ObjectKind::Text => match remapped {
            Some(object) => {
                if let Some(editor) = session.line_editor.as_mut().filter(|e| e.page == old.page) {
                    editor.block = object.target.index;
                    if let Some(block) = doc.text_blocks(old.page).get(editor.block).cloned() {
                        editor.remap_source(block, doc.text_lines(old.page));
                    }
                }
            }
            None => session.line_editor = None,
        },
        ObjectKind::Image => match remapped {
            Some(object) => {
                if let Some(selection) = session.image_selection.as_mut().filter(|s| s.page == old.page) {
                    selection.index = object.target.index;
                }
            }
            None => session.image_selection = None,
        },
        ObjectKind::Added => {
            let target = remapped.map(|object| (old.page, object.target.index));
            if session.content.selected.is_some_and(|(page, _)| page == old.page) {
                session.content.selected = target;
            }
            if session.content.select_added.is_some_and(|(page, _)| page == old.page) {
                session.content.select_added = target;
            }
        }
        // An inline vector graphic has no single-object tool, so none of the tools above holds one.
        ObjectKind::Graphic => {}
    }
}

/// How a queued scroll commit's draft moves for the widget deletes of the pass edit (planned before the pass).
enum Follow {
    Drop,
    Widget(usize, pdfcraft_cos::ObjRef),
}

impl PdfCraftApp {
    /// Apply an edit to the active document. Returns `true` on success; failures are shown.
    pub fn apply_edit(&mut self, ctx: &egui::Context, edit: Edit) -> bool {
        self.try_apply_edit(ctx, edit).is_ok()
    }

    /// [`Self::apply_edit`], returning why it failed (already shown to the user).
    fn try_apply_edit(&mut self, ctx: &egui::Context, edit: Edit) -> Result<(), pdfcraft_engine::EditError> {
        let Some((i, _)) = self.active_ids() else { return Err(pdfcraft_engine::EditError::NoDocument) };
        self.try_apply_edit_at(ctx, i, edit)
    }

    /// Apply an edit to the document of tab `i`, which need not be the active one (the old half
    /// of a side-by-side comparison), returning why it failed (already shown to the user).
    fn try_apply_edit_at(&mut self, ctx: &egui::Context, i: usize, edit: Edit) -> Result<(), pdfcraft_engine::EditError> {
        let Some(id) = self.views.get(i).map(|v| v.id) else { return Err(pdfcraft_engine::EditError::NoDocument) };
        // Taken whatever happens to this edit, so it never carries over to another.
        let across_pages = std::mem::take(&mut self.views[i].session.marks_across_pages).filter(|_| annotated_pages(&edit).is_some());
        let label = edit.label();
        let target_arrange_image = arrange_image_target(self.session.get(id), &edit);
        let (form_before, page_count_before, had_xfa, signatures_before) = if let Some(d) = self.session.get(id) {
            (Some(std::sync::Arc::clone(&d.form)), d.info.pages.len(), d.xfa.is_some(), Some(std::sync::Arc::clone(&d.signatures)))
        } else {
            (None, 0, false, None)
        };
        // A deletion moves the comments after it on the page: these say where the selected one,
        // and the one open in the panel's editor, went.
        let annots_before = match (&edit, self.session.get(id)) {
            // A paste selects what it adds: the page's comments before it are the ones it didn't.
            (Edit::DeleteAnnotation { page, .. } | Edit::PasteComments { page, .. }, Some(d)) => {
                d.info.annotations.iter().filter(|a| a.page == *page).cloned().collect()
            }
            _ => Vec::new(),
        };
        // The comments the pop-ups hold unsaved text or a drag for, to see afterwards whether
        // their places still name them (pages may move, come or go).
        let popups_before: Vec<pdfcraft_render::Annotation> = match (self.views.get(i), self.session.get(id)) {
            (Some(v), Some(d)) => {
                let keys = v.session.comments.popup_keys();
                d.info.annotations.iter().filter(|a| keys.contains(&(a.page, a.index))).cloned().collect()
            }
            _ => Vec::new(),
        };
        // A restack changes indexes by reordering the page's content: note the single tool's
        // selection first, and follow it to its new index below.
        let generation_before = self.session.get(id).map(|d| d.edit_generation());
        // Follow an open paragraph editor to the page that holds its content after a page edit.
        let editor_page_obj = self
            .views
            .get(i)
            .and_then(|view| view.session.line_editor.as_ref())
            .and_then(|editor| self.session.get(id)?.page_objects()?.get(editor.page).copied());
        let restacked =
            self.views.get(i).zip(self.session.get(id)).map(|(view, doc)| restack_selection(&view.session, doc, &edit)).unwrap_or_default();
        let redactions_before = self.session.get(id).map(|d| d.redaction_lineage());
        match self.session.apply(id, edit.clone()) {
            Ok(()) => {
                let Some(doc) = self.session.get(id) else { return Ok(()) };
                let info = &doc.info;
                let view = &mut self.views[i];
                if !matches!(edit, Edit::ReversePages { .. })
                    && let Some(object) = editor_page_obj
                    && let Some(page) = doc.page_objects().and_then(|objects| objects.iter().position(|&candidate| candidate == object))
                    && let Some(editor) = view.session.line_editor.as_mut()
                {
                    editor.page = page;
                }
                view.session.applied_editor = None;
                view.session.applied_draft = None;
                view.session.applied_composer = None;
                let unchanged = generation_before.is_some_and(|g| g == doc.edit_generation());
                // Where the engine put each object it moved tells apart pictures that look alike.
                after_restack(&mut view.session, doc, &edit, restacked, unchanged, &doc.restacked);
                // A picture picked with the Select tool may be the one this edit removed or moved:
                // drop its highlight now, not on the next frame (which only comes with the next input).
                view.session.picked_image = None;
                // Reversing pages changes which page holds the selected picture; drop the stored
                // picture selection instead of letting a later restack act on another page's picture.
                if let Edit::ReversePages { pages } = &edit {
                    view.session.image_selection = None;
                    // Object references name objects on a page whose slot moved: drop them so a
                    // later command never acts on the reversed page's different objects.
                    view.session.objects.clear();
                    // Paragraph editors and added-item references follow the page content they
                    // name to its reversed slot, preserving unsaved drafts on the moved page.
                    let mut slots = pages.clone();
                    slots.sort_unstable();
                    slots.dedup();
                    let remap = |page: usize| slots.iter().position(|p| *p == page).map_or(page, |i| slots[slots.len() - 1 - i]);
                    if let Some(editor) = view.session.line_editor.as_mut() {
                        editor.page = remap(editor.page);
                    }
                    view.session.content.remap_pages(remap);
                }
                self.wake.wake();
                if matches!(edit, Edit::AddAnnotation(_)) {
                    // A released drawing's raster can come now: it will have the annotation.
                    view.session.comments.drawings_committed();
                } else {
                    // Only a new drawing waits on its raster; any other edit may remove or move it.
                    view.session.comments.settling.clear();
                }
                view.session.signature_drag.committed(&edit, doc.edit_generation());
                view.session.move_background.committed(&edit, doc.edit_generation());
                view.session.text_background.committed(&edit);
                // A form edit that leaves the pages and XFA as they were: the pages its fields are
                // on, and the values that show over them until those pages' rasters have them.
                let form_edit = form_before
                    .as_ref()
                    .filter(|_| doc.info.pages.len() == page_count_before && doc.xfa.is_some() == had_xfa && doc.xfa.is_none() && is_form_edit(&edit))
                    .map(|before| form_edit_pages(before, &doc.form));
                let one_page = comment_page(&edit).or_else(|| content_page(&edit));
                if signatures_before.is_some_and(|before| crate::canvas::signature_states_changed(&before, &doc.signatures)) {
                    signatures_changed_after_edit(ctx, view, &edit, info, &annots_before, form_edit.map(|(_, u)| u), one_page);
                } else if let Some(page) = one_page {
                    // Comment and content edits change one page: keep every other raster.
                    one_page_changed(view, &edit, page, &annots_before, info);
                } else if let Some(pages) = annotated_pages(&edit) {
                    // Markup on a selection across pages adds one comment on each of them: those
                    // pages' rasters, then the comments once, however many pages.
                    pages.into_iter().for_each(|page| view.page_changed(page));
                    view.session.comments.document_changed(info);
                } else if let Some((changed_pages, unbaked)) = form_edit {
                    view.session.forms.unbaked.extend(unbaked);
                    for page in changed_pages {
                        view.page_changed(page);
                    }
                    view.session.comments.document_changed(info);
                } else {
                    view.document_changed(ctx, info);
                }
                if let Some(selection) = view.session.image_selection.as_mut()
                    && selection.settled.is_some()
                {
                    let (document, page) = view.revisions.of(selection.page);
                    selection.settled_revision = Some(craft::pages::ui::PageRevision { document, page });
                }
                if matches!(edit, Edit::AddAnnotation(_)) || across_pages.is_some() {
                    view.session.comments.comment_added();
                }
                // A deletion moves the pop-ups' state with its comments (`annotation_deleted`).
                if !matches!(edit, Edit::DeleteAnnotation { .. }) {
                    view.session.comments.popups_after_edit(&popups_before, &info.annotations);
                }
                // Keep the pages the user acted on selected, where they now are.
                select_after_edit(view, &edit, info, &annots_before, self.quick_tool, across_pages);
                if let (Some((target, ambiguous_before)), Edit::EditPageImage { page, .. }) = (target_arrange_image, &edit) {
                    let page_images = doc.page_images(*page);
                    re_resolve_image_selection(view, *page, &target, ambiguous_before, &page_images);
                }
                if std::mem::take(&mut view.session.comments.tool_done) && !self.comment_prefs.pinned {
                    self.quick_tool = crate::QuickTool::Select;
                }
                // A commit or a partial reset can change the value displayed by an untouched editor,
                // including an editor in another pane or a field changed by a calculation.
                if matches!(edit, Edit::SetFieldValue { .. } | Edit::ResetForm { .. })
                    && let Some(before) = form_before
                {
                    refresh_open_form_drafts(&mut self.views, id, &before, &doc.form);
                }
                // Text saved as typed but drawn with `?` (its font can't draw it), or pages whose
                // own backdrop stays off, or places applied redactions left holding the removed text
                // (the Apply redactions dialog then says it after its count): said, not silent.
                // Before the scripts' output, so an alert they raise still shows.
                self.notify_first_edit_notice(id);
                if self.session.get(id).map(|d| d.redaction_lineage()) != redactions_before {
                    self.count_applied_redactions(i);
                }
                let out = self.session.take_js_output(id);
                self.handle_js(ctx, id, out);
                Ok(())
            }
            Err(e) => Err(self.edit_refused(i, &edit, &label, e)),
        }
    }

    /// Undoes what the view of tab `i` had ready for an edit the engine refused, tells the user
    /// why, and returns the error.
    fn edit_refused(&mut self, i: usize, edit: &Edit, label: &pdfcraft_engine::Label, e: pdfcraft_engine::EditError) -> pdfcraft_engine::EditError {
        if let Some(view) = self.views.get_mut(i) {
            // A drawing whose annotation wasn't added must not stay painted.
            view.session.comments.drawings_refused();
            if matches!(edit, Edit::EditPageImage { change, .. } if !matches!(change, pdfcraft_engine::ImageEdit::Arrange(_))) {
                view.session.image_selection = None;
            }
            // A paragraph that couldn't be applied opens again with its typing, instead of
            // the box the click moved to.
            let edits = leaf_edits(edit);
            if let Some((page, block)) = edits.iter().copied().find_map(|e| match e {
                Edit::EditTextBlock { page, block, .. } => Some((*page, *block)),
                _ => None,
            }) && let Some(mut ed) = view.session.applied_editor.take().filter(|ed| (ed.page, ed.block) == (page, block))
            {
                ed.focus = true;
                view.session.line_editor = Some(ed);
                view.session.pending_text_open = None;
            }
            // An added-text box that couldn't be committed keeps its typing too.
            if edits.iter().copied().any(|e| matches!(e, Edit::AddText { .. } | Edit::UpdateContent { .. } | Edit::DeleteContent { .. }))
                && let Some((draft, select_added, _, _)) = view.session.applied_draft.take()
            {
                view.session.content.draft = Some(TextDraft { focus: true, ..draft });
                view.session.content.select_added = select_added;
            }
            // A failed batch keeps the posted comment in its composer for retry, with the
            // replacement quads that Post consumed.
            if let Some(posted) = view.session.applied_composer.take()
                && view.session.comments.composer.is_none()
            {
                view.session.comments.composer = Some(posted.composer);
                view.session.comments.replace = posted.replace;
            }
        }
        let message = if matches!(edit, Edit::MoveObjects { .. }) { crate::object_ui::move_error(&e) } else { e.to_string() };
        let text = crate::i18n::fmt(tl!("{label} failed: {e}"), &[("label", &crate::i18n::edit_label(label)), ("e", &message)]);
        self.last_edit_refusal = Some(text.clone());
        self.notify(text);
        e
    }

    /// Shows the first notice the last edit left on document `id`, if any.
    fn notify_first_edit_notice(&mut self, id: pdfcraft_engine::DocId) {
        if let Some(n) = self.session.get(id).and_then(|d| d.edit_notices.first()).cloned() {
            self.notify(match &n {
                pdfcraft_engine::EditNotice::Undrawn(t) => crate::content_ui::undrawn_message(t),
                pdfcraft_engine::EditNotice::BackdropsLeftOff { pages } => crate::marks_ui::backdrops_left_off_message(pages),
                pdfcraft_engine::EditNotice::RedactionElsewhere(e) => crate::redact_ui::still_holding_note(e).unwrap_or_else(|| n.to_string()),
                pdfcraft_engine::EditNotice::RedactionIdentification(id) => {
                    crate::redact_ui::identification_note(id).unwrap_or_else(|| n.to_string())
                }
            });
        }
    }

    /// Counts an Apply redactions step that succeeded in view `i` and the document's other views.
    fn count_applied_redactions(&mut self, i: usize) {
        let Some(view) = self.views.get_mut(i) else { return };
        let delivered_undone = view.redactions_applied < view.redactions_downloaded;
        view.redactions_applied = view.redactions_applied.saturating_add(1);
        // A new step clears the redo history, so the undone saved steps can't come back.
        if view.redactions_undone_after_save > 0 || delivered_undone {
            view.redactions_undone_after_save = 0;
            view.saved_redactions_cut_off = true;
        }
        self.share_redaction_state(i);
    }

    /// Copies view `i`'s Apply redactions fields to the document's other views (split view).
    pub(crate) fn share_redaction_state(&mut self, i: usize) {
        let Some((id, state)) = self.views.get(i).map(|v| (v.id, v.redaction_state())) else { return };
        for view in self.views.iter_mut().filter(|v| v.id == id) {
            view.set_redaction_state(state.clone());
        }
    }

    /// Undo the last change: to the Combine files list while its tab shows, else the document.
    pub fn undo(&mut self, ctx: &egui::Context) {
        // While a polygon, cloud or run of connected lines is being drawn, Undo takes back its
        // last point instead of the last finished edit.
        if let Some((i, _)) = self.active_ids()
            && self.views[i].session.comments.tool.undo_point()
        {
            return;
        }
        if self.combine_showing() {
            self.combine_history_step(ctx, true);
        } else if !self.undo_in_page_box() {
            if let Some((i, _)) = self.active_ids()
                && self.views[i].session.comments.panel.editing.as_ref().is_some_and(|e| e.1 > 0)
            {
                self.views[i].session.comments.panel.editing = None;
            }
            self.history_step(ctx, true);
        }
    }

    /// Undo from the menu or toolbar while a box on the page holds typing the page doesn't have
    /// yet: the box takes the step, as it does for the key, one step of its typing at a time.
    /// Applying the typing first was a new edit, which dropped the document's Redo, and then the
    /// typing was taken back all at once. True when the box took the step.
    fn undo_in_page_box(&mut self) -> bool {
        let Some(view) = self.active.and_then(|i| self.views.get_mut(i)) else { return false };
        if let Some(ed) = view.session.line_editor.as_mut().filter(|ed| ed.has_unsaved_text()) {
            let stepped = step_typing(&mut ed.history, &mut ed.text, &mut ed.selection, &mut ed.look.aligns, Step::Undo);
            if stepped {
                ed.drop_pending_rise();
            }
            return stepped;
        }
        if let Some(d) = view.session.content.draft.as_mut().filter(|d| d.has_unapplied_typing()) {
            return step_typing(&mut d.history, &mut d.text, &mut d.selection, &mut d.style.aligns, Step::Undo);
        }
        false
    }

    pub fn redo(&mut self, ctx: &egui::Context) {
        if self.combine_showing() {
            self.combine_history_step(ctx, false);
        } else if !self.redo_in_page_box() {
            if let Some((i, _)) = self.active_ids()
                && self.views[i].session.comments.panel.editing.as_ref().is_some_and(|e| e.1 > 0)
            {
                self.views[i].session.comments.panel.editing = None;
            }
            self.history_step(ctx, false);
        }
    }

    /// Redo from the menu or toolbar while a box on the page has typing of its own: the step is
    /// the box's, as the key's is. What Undo took back in the box comes back; typing the page
    /// doesn't have yet stays as it is, since applying it first is a new edit, which drops the
    /// document's Redo. True when the box took the step.
    fn redo_in_page_box(&mut self) -> bool {
        let Some(view) = self.active.and_then(|i| self.views.get_mut(i)) else { return false };
        if let Some(ed) = view.session.line_editor.as_mut() {
            let stepped = step_typing(&mut ed.history, &mut ed.text, &mut ed.selection, &mut ed.look.aligns, Step::Redo);
            if stepped {
                ed.drop_pending_rise();
            }
            return stepped || ed.has_unsaved_text();
        }
        if let Some(d) = view.session.content.draft.as_mut() {
            return step_typing(&mut d.history, &mut d.text, &mut d.selection, &mut d.style.aligns, Step::Redo) || d.has_unapplied_typing();
        }
        false
    }

    fn history_step(&mut self, ctx: &egui::Context, undo: bool) {
        let Some((i, id)) = self.active_ids() else { return };
        if !self.close_text_editors(ctx, i, id) {
            return;
        }
        let target_image = self.views.get(i).and_then(|v| v.session.image_selection.as_ref()).and_then(|s| {
            let doc = self.session.get(id)?;
            let images = doc.page_images(s.page);
            let target = images.get(s.index).cloned()?;
            let ambiguous =
                images.iter().filter(|img| img.name == target.name && img.object == target.object && rect_matches(img.rect, target.rect)).count() > 1;
            Some((s.page, target, ambiguous))
        });
        let had_selection = self.views.get(i).and_then(|v| v.session.image_selection.as_ref()).is_some();
        let redactions_before = self.session.get(id).map(|d| d.redaction_lineage());
        // Undo is about to take back Edit's own text recognition: the page won't be read again
        // by itself, and the user never asked for it, so the notice says how to get it back.
        let undoing_auto_ocr = undo && self.session.get(id).and_then(|d| d.undo_step()).is_some_and(|s| self.auto_ocr_steps.contains(&s));
        let result = if undo { self.session.undo(id) } else { self.session.redo(id) };
        match result {
            Ok(label) => {
                if let Some(doc) = self.session.get(id)
                    && let Some(view) = self.views.get_mut(i)
                {
                    view.document_changed(ctx, &doc.info);
                    view.session.picked_image = None;
                    view.session.objects.clear();
                    view.session.content.selected = None;
                    view.session.content.select_added = None;
                    if let Some((page, target, ambiguous_before)) = target_image {
                        let page_images = doc.page_images(page);
                        re_resolve_image_selection(view, page, &target, ambiguous_before, &page_images);
                    } else if had_selection {
                        view.session.image_selection = None;
                    }
                }
                if let Some(view) = self.views.get_mut(i) {
                    view.session.comments.history_stepped();
                }
                if self.session.get(id).map(|d| d.redaction_lineage()) != redactions_before {
                    let view = &mut self.views[i];
                    let (applied, undone) = (view.redactions_applied, view.redactions_undone_after_save);
                    // Undo past the last save counts as undone; Redo first takes those back.
                    match (undo, applied, undone) {
                        (true, 0, _) => view.redactions_undone_after_save = undone.saturating_add(1),
                        (true, _, _) => view.redactions_applied = applied.saturating_sub(1),
                        (false, _, 0) => view.redactions_applied = applied.saturating_add(1),
                        (false, _, _) => view.redactions_undone_after_save = undone.saturating_sub(1),
                    }
                    self.share_redaction_state(i);
                }
                let label = crate::i18n::edit_label(&label);
                if undoing_auto_ocr {
                    self.notify_tr("Undid Recognize text, which Edit ran on this scanned page. Redo makes its text editable again. Scan & OCR ▸ Recognize text reads the page again.");
                } else if undo {
                    self.notify_fmt("Undid {label}", &[("label", &label)]);
                } else {
                    self.notify_fmt("Redid {label}", &[("label", &label)]);
                }
            }
            Err(e) => self.notify_error(e),
        }
    }

    /// Before Undo or Redo: a paragraph or added text box open on the page shows the document as
    /// it is before the step, so it is applied as clicking away applies it, then closed. Left
    /// open, it kept showing what the step took away, and wrote from it when it was next applied.
    /// What was typed is then the step Undo takes back. False (nothing is undone, and the box
    /// stays open) while it holds text the standard fonts can't draw, or text that couldn't be
    /// applied: it is shown, never lost.
    pub(crate) fn close_text_editors(&mut self, ctx: &egui::Context, i: usize, id: pdfcraft_engine::DocId) -> bool {
        let Some(view) = self.views.get_mut(i) else { return true };
        if let Some(c) = view.session.content.blocked() {
            view.session.content.hold_blocked();
            self.notify(crate::content_ui::undrawable_message(c));
            return false;
        }
        if let Some(ed) = view.session.line_editor.take()
            && let Some(edit) = crate::edit_text_ui::finished_edit(ed.clone())
            && !self.apply_edit(ctx, edit)
        {
            if let Some(view) = self.views.get_mut(i) {
                view.session.line_editor = Some(ed);
            }
            return false;
        }
        let added = self.session.get(id).map(|d| d.added().to_vec()).unwrap_or_default();
        let Some(view) = self.views.get_mut(i) else { return true };
        // Finishing new text also asks for it to be selected once it exists: put that back too.
        let (draft, select_added) = (view.session.content.draft.clone(), view.session.content.select_added);
        if let Some(edit) = view.session.content.finish_draft(&added)
            && !self.apply_edit(ctx, edit)
        {
            if let Some(view) = self.views.get_mut(i) {
                (view.session.content.draft, view.session.content.select_added) = (draft, select_added);
            }
            return false;
        }
        true
    }

    /// Whether the box open on the page has a Redo of its own, the step
    /// [`Self::redo_in_page_box`] takes for Redo from the menu or toolbar: focus has moved to the
    /// menu by then, so unlike [`Self::page_box_can_redo`] this doesn't ask for it.
    pub(crate) fn open_box_can_redo(&self) -> bool {
        let Some(view) = self.active.and_then(|i| self.views.get(i)) else { return false };
        if let Some(ed) = &view.session.line_editor {
            return ed.history.can_redo();
        }
        view.session.content.draft.as_ref().is_some_and(|d| d.history.can_redo())
    }

    /// Typing in a box on the page (a paragraph being edited, added text) that the page doesn't
    /// have yet: Undo and Redo keys take it back in the box first.
    pub(crate) fn page_typing_unapplied(&self) -> bool {
        self.active.and_then(|i| self.views.get(i)).is_some_and(|v| {
            v.session.line_editor.as_ref().is_some_and(|ed| ed.has_unsaved_text())
                || v.session.content.draft.as_ref().is_some_and(|d| d.has_unapplied_typing())
        })
    }

    /// Apply any edit a view queued this frame (organize toolbar, keys).
    /// Returns false when a field, added-text draft or Fill & Sign placement refused queued typing (see
    /// [`Self::apply_queued_edit`]).
    pub(crate) fn process_pending_edits(&mut self, ctx: &egui::Context) -> bool {
        let applied = self.process_pending_edits_inner(ctx);
        // The mark lives for one frame, whichever way the pass ended (no active tab included): a tab it was not
        // consumed on must not drop a later, real refusal. Not cleared at the start: the shell sets it between the
        // frame's two calls.
        for v in &mut self.views {
            v.session.forms.settle_quietly = false;
        }
        applied
    }

    fn process_pending_edits_inner(&mut self, ctx: &egui::Context) -> bool {
        let Some(i) = self.active else { return true };
        // The old half of a side-by-side comparison is drawn and clicked as well (a link's
        // reset or hide, a comment) without being the active tab: its edit applies now, to its
        // own document, rather than waiting for that tab to come to the front.
        // Its field refusing the typing holds this frame's shortcuts as the active tab's does.
        let old_applied = match crate::compare_ui::side_by_side(self, i) {
            Some((old, _)) => {
                let (own, _, scroll_refused) = self.apply_queued_edit(ctx, old);
                own && !scroll_refused
            }
            None => true,
        };
        // Split view: the other pane's tab can hold an edit too (its field committed when the
        // click that brought this pane forward took the focus). It goes in first, as it came first.
        let queued = self.views.get(i).is_some_and(|v| v.session.pending_edit.is_some());
        let options = self.queued_choice_form(i);
        let scroll_field = self.queued_scroll_target(i);
        let committed_field = self.queued_committed_object(i);
        let paragraph_page = self.queued_paragraph_page(i);
        let (other_applied, stay, scroll_generation) = self.apply_other_pane_edit(ctx, i);
        self.follow_scroll_target(i, scroll_field);
        let stale = !self.scroll_precedes_pending_edit(i) && self.discard_stale_split_edit(i, scroll_generation, committed_field, paragraph_page);
        self.remap_queued_choice(i, options.as_deref().map(Vec::as_slice));
        let modal = self.modal_open();
        let (own, landed, scroll_refused) = self.apply_queued_edit(ctx, i);
        let applied = own && !scroll_refused && old_applied && other_applied && !stale;
        // A click's Mouse Up waits on the edit it queued (a check box's toggle, a list's pick):
        // when that was refused, the click did nothing and its Mouse Up doesn't run either.
        if queued
            && !landed
            && let Some(view) = self.views.get_mut(i)
        {
            view.session.forms.triggers.retain(|(_, t)| *t != pdfcraft_engine::FieldTrigger::MouseUp);
        }
        // After the queued edit: a value typed into the field the focus left has been taken (and
        // its change has run the field's exit) before the focus scripts run.
        self.run_focus_scripts(ctx, i);
        self.run_field_triggers(ctx, i);
        if let Some((at, files)) = self.views.get_mut(i).and_then(|v| v.dropped_files.take()) {
            self.insert_dropped(ctx, files, at);
        }
        if !applied {
            // Nor may a shortcut pressed with it (⌘S right after Enter) run behind the refusal
            // (`prepare_raw_input` drops it), nor a toolbar action queued in the same frame
            // (Organize ▸ Save pages).
            self.typing_refused = true;
        }
        match self.views.get_mut(i).and_then(|v| v.pending_action.take()).filter(|_| applied) {
            Some(crate::canvas::ViewAction::InsertFromFile) => self.insert_from_file_dialog(),
            Some(crate::canvas::ViewAction::InsertFromFileAt(at)) => self.insert_from_file_at(Some(at)),
            Some(crate::canvas::ViewAction::ReplacePages) => self.replace_pages_dialog(),
            Some(crate::canvas::ViewAction::Save) => {
                self.save_active(ctx, SaveTarget::InPlace);
            }
            Some(crate::canvas::ViewAction::Extract) => self.open_extract(ctx),
            Some(crate::canvas::ViewAction::Split) => self.open_split(ctx, false),
            // Split before the selected pages: the dialog opens over the selection scope.
            Some(crate::canvas::ViewAction::SplitBeforeSelected) => self.open_split(ctx, true),
            Some(crate::canvas::ViewAction::CopyPages { cut }) => self.copy_pages(ctx, cut),
            Some(crate::canvas::ViewAction::PastePages) => self.paste_pages(ctx),
            Some(crate::canvas::ViewAction::EnhanceCamera) => self.enhance_camera(ctx, i),
            Some(crate::canvas::ViewAction::CancelCamera) => self.leave_camera(i),
            Some(crate::canvas::ViewAction::CameraRotate { clockwise }) => {
                if let Some(done) = self.views.get(i).and_then(|v| v.session.camera_done) {
                    let degrees = if clockwise { 90 } else { -90 };
                    if self.apply_edit(ctx, Edit::RotatePages { pages: vec![done.page], degrees })
                        && let Some(d) = self.views.get_mut(i).and_then(|v| v.session.camera_done.as_mut())
                    {
                        d.turns += degrees;
                        d.steps += 1;
                    }
                }
            }
            Some(crate::canvas::ViewAction::CameraLevel) => self.camera_level(ctx, i),
            Some(crate::canvas::ViewAction::LockSignatures) => {
                if let Some(id) = self.views.get(i).map(|v| v.id) {
                    self.lock_signatures_now(ctx, id);
                }
            }
            // The panel asked before deleting pages: open the confirmation dialog, which queues
            // the edit when confirmed.
            Some(crate::canvas::ViewAction::ConfirmDeletePages { pages, generation }) => {
                // The panel captured the pages with the document's generation when it asked: an
                // edit that ran since makes those indices stale, so the ask is dropped rather
                // than shown, and never names the newer document.
                if self.views.get(i).and_then(|v| self.session.get(v.id)).is_some_and(|d| d.edit_generation() == generation) {
                    self.request_delete_pages(i, pages);
                }
            }
            Some(crate::canvas::ViewAction::CameraNext(command)) => {
                self.leave_camera(i);
                self.execute(ctx, command);
            }
            Some(crate::canvas::ViewAction::Replace { all }) => self.replace_found(ctx, i, all),
            None => {}
        }
        // That tab comes forward when its value was refused (its editor is open again with the
        // text) or its edit opened a dialog for its document, unless this tab's action opened one.
        if let Some(key) = stay
            && self.active == Some(i)
            && (modal || !self.modal_open())
        {
            self.active = self.tab_with_key(key).or(self.active);
        }
        applied
    }

    /// Split view: apply the edit queued on the tab the other pane shows, with that tab active
    /// while it goes in (tab `i`, the active one, is active again afterwards). Left queued, it was
    /// lost when the next frame replaced that tab to follow a change made through tab `i`
    /// (`settle_panes`). Returns false when a field refused it, and that tab's view key when it
    /// should come forward: its value was refused, or its edit opened a dialog.
    fn apply_other_pane_edit(&mut self, ctx: &egui::Context, i: usize) -> (bool, Option<u64>, Option<u64>) {
        use crate::panes::Place;
        let Some(place) = self.views.get(i).map(|v| v.place()) else { return (true, None, None) };
        let other = if place == Place::Main { Place::Second } else { Place::Main };
        let Some((k, key, id)) = self.panes.split.and_then(|_| self.pane_front(other)).filter(|&k| k != i).and_then(|k| {
            self.views.get(k).filter(|v| v.session.pending_edit.is_some() || v.session.forms.scroll_commit.is_some()).map(|v| (k, v.view_key(), v.id))
        }) else {
            return (true, None, None);
        };
        let generation = |app: &Self| app.session.get(id).map(|d| d.edit_generation());
        let (before, modal) = (generation(self), self.modal_open());
        let shared_scroll = self.views[i].id == id && self.views[k].session.forms.scroll_commit.is_some();
        let focus_target = shared_scroll
            .then(|| {
                let draft = self.views[k].session.forms.focus.as_ref()?;
                let doc = self.session.get(id)?;
                let field = crate::forms_ui::focused_field(draft, &doc.form)?;
                Some((field.obj, field.widgets.get(draft.widget)?.obj))
            })
            .flatten();
        // A tab settled quietly (a field tool was chosen) reopens nothing, so it does not come forward for a refusal.
        let quiet = self.views.get(k).is_some_and(|v| v.session.forms.settle_quietly);
        self.active = Some(k);
        let (own, _, scroll_refused) = self.apply_queued_edit(ctx, k);
        let applied = own && !scroll_refused;
        let opened = !modal && self.modal_open();
        self.active = Some(i);
        // Tab `i` on the same document catches up now, keeping what it holds (this frame's click
        // may have queued an edit or opened a field): the next frame replaces only the tab that
        // isn't active, as if this change had come through the active one.
        if generation(self) != before
            && let Some(doc) = self.session.get(id)
        {
            // This view already received the edit refresh. Retain its separate open draft if the
            // same field and widget still exist when the next frame synchronizes the other view.
            if applied
                && let Some((object, widget)) = focus_target
                && let Some(field) = doc.form.iter().find(|f| f.obj == object)
                && let Some(index) = field.widgets.iter().position(|w| w.obj == widget)
                && let Some(view) = self.views.get_mut(k)
                && let Some(draft) = view.session.forms.focus.as_mut()
                && draft.name == field.name
            {
                draft.obj = Some(object);
                draft.widget = index;
                view.session.forms.preserve_focus_widget = Some(widget);
            }
            for (j, v) in self.views.iter_mut().enumerate() {
                if j != k && v.id == id {
                    v.document_changed(ctx, &doc.info);
                }
            }
        }
        (applied, ((!applied && !quiet) || opened).then_some(key), before.filter(|_| shared_scroll))
    }

    /// Enhance ▸ Camera image ▸ clean-up slider: undo the enhancement (and the turns made since)
    /// and enhance again from the photo at the new level, turning it as before. Only when the
    /// top of the undo history is still those steps; otherwise the slider goes back.
    fn camera_level(&mut self, ctx: &egui::Context, i: usize) {
        let Some(view) = self.views.get(i) else { return };
        let (id, Some(done)) = (view.id, view.session.camera_done) else { return };
        let ours = |s: &pdfcraft_engine::Session, k: usize| {
            let label = s.get(id).and_then(|d| d.can_undo().map(str::to_owned));
            let want = if k + 1 == done.steps { "Enhance camera image" } else { "Rotate page" };
            label.as_deref() == Some(want)
        };
        // Undo the run this tool applied, checking each step's label first. If the run was
        // broken (another edit came in between), redo what was undone and leave the page alone:
        // enhancing a page that is still straightened would warp it a second time.
        let restore = |app: &mut Self| {
            if let Some(d) = app.views.get_mut(i).and_then(|v| v.session.camera_done.as_mut()) {
                (d.look, d.level) = d.applied;
            }
        };
        let mut undone = 0;
        while undone < done.steps && ours(&self.session, undone) && self.session.undo(id).is_ok() {
            undone += 1;
        }
        if undone < done.steps {
            for _ in 0..undone {
                if self.session.redo(id).is_err() {
                    break;
                }
            }
            restore(self);
            return;
        }
        let result = self.session.enhance_camera_page_at(id, done.page, done.corners, done.look, done.level).and_then(|()| {
            let turn = done.turns.rem_euclid(360);
            if turn == 0 { Ok(1) } else { self.session.apply(id, Edit::RotatePages { pages: vec![done.page], degrees: turn }).map(|()| 2) }
        });
        if let (Some(doc), Some(view)) = (self.session.get(id), self.views.get_mut(i)) {
            view.document_changed(ctx, &doc.info);
            if let Some(d) = view.session.camera_done.as_mut() {
                match result {
                    Ok(steps) => {
                        d.applied = (d.look, d.level);
                        d.steps = steps;
                    }
                    Err(_) => (d.look, d.level) = d.applied,
                }
            }
        }
        if let Err(e) = result {
            let label = crate::i18n::action_label("Enhance camera image");
            self.notify_fmt("{label} failed: {e}", &[("label", &label), ("e", &e.to_string())]);
        }
    }

    /// Leave Enhance ▸ Camera image on tab `i`.
    fn leave_camera(&mut self, i: usize) {
        if let Some(view) = self.views.get_mut(i) {
            view.session.camera = None;
            view.session.camera_done = None;
        }
        if self.quick_tool == crate::QuickTool::EnhanceCamera {
            self.quick_tool = crate::QuickTool::Select;
        }
    }

    /// Enhance ▸ Camera image: straighten what the corners on tab `i` enclose. On success the
    /// bar offers rotate, crop and organize for the page; on failure the corners stay so they
    /// can be adjusted.
    fn enhance_camera(&mut self, ctx: &egui::Context, i: usize) {
        let Some(view) = self.views.get(i) else { return };
        let (id, Some(q)) = (view.id, view.session.camera) else { return };
        let Some(page) = self.session.get(id).and_then(|d| d.info.pages.get(q.page).cloned()) else { return };
        let corners = q.corners.map(|[x, y]| {
            let [u, v] = page.view_to_user(x, y);
            [u as f64, v as f64]
        });
        let (look, level) = (crate::camera_ui::Look::Colour, crate::camera_ui::DEFAULT_LEVEL);
        match self.session.enhance_camera_page_at(id, q.page, corners, look, level) {
            Ok(()) => {
                // The tool stays open with the clean-up slider, rotate, crop and organize.
                if let (Some(doc), Some(view)) = (self.session.get(id), self.views.get_mut(i)) {
                    view.document_changed(ctx, &doc.info);
                    view.session.camera = None;
                    view.session.camera_done =
                        Some(crate::camera_ui::CameraDone { page: q.page, corners, look, level, applied: (look, level), turns: 0, steps: 1 });
                }
            }
            Err(e) => {
                let label = crate::i18n::action_label("Enhance camera image");
                self.notify_fmt("{label} failed: {e}", &[("label", &label), ("e", &e.to_string())]);
            }
        }
    }

    /// Ask before deleting `pages` (0-based) of the document in view `index` via a page's
    /// right-click menu: the confirmation dialog queues the edit when confirmed. A deletion
    /// that would leave the document without a page is refused silently.
    pub fn request_delete_pages(&mut self, index: usize, pages: Vec<usize>) {
        let Some(id) = self.views.get(index).map(|v| v.id) else { return };
        let Some(doc) = self.session.get(id) else { return };
        let mut pages = pages;
        pages.sort_unstable();
        pages.dedup();
        if pages.is_empty() || pages.len() >= doc.info.pages.len() {
            return;
        }
        self.delete_pages_draft = Some(crate::DeletePagesDraft { doc: id, generation: doc.edit_generation(), pages: pages.clone() });
        self.ask_delete_pages(&pages);
    }

    /// The confirmation's Delete: queue the deletion the draft holds. A document changed since
    /// the dialog opened (another edit ran behind it) deletes nothing, so the pages those
    /// indices named are not the pages deleted.
    pub fn confirm_delete_pages(&mut self, ctx: &egui::Context) {
        if let Some(dialog) = self.prompts.delete_pages.take() {
            self.dialogs.cancel_by_id(ctx, dialog);
        }
        let Some(d) = self.delete_pages_draft.take() else { return };
        let still_there =
            self.active_ids().is_some_and(|(_, id)| id == d.doc) && self.session.get(d.doc).is_some_and(|doc| doc.edit_generation() == d.generation);
        if !still_there {
            self.notify_tr("The document changed while the dialog was open, so nothing was changed. Delete the pages again.");
            return;
        }
        let Some((i, id)) = self.active_ids() else { return };
        let Some(doc) = self.session.get(id) else { return };
        let n = doc.info.pages.len();
        let current = self.views.get(i).map(|v| v.current()).unwrap_or(0);
        let before = d.pages.iter().filter(|p| **p < current).count();
        let target_current = current.saturating_sub(before).min(n.saturating_sub(d.pages.len() + 1));

        if self.apply_edit(ctx, Edit::DeletePages { pages: d.pages }) {
            // The view keeps the page it showed, or the one after the deleted run, as the
            // right-click delete did before it asked: pages deleted before it shift it up, and a page
            // deleted itself is replaced by what followed the deleted run (or the last page).
            if let Some(v) = self.views.get_mut(i) {
                v.view.current = target_current;
                v.clear_page_selection(None);
            }
        }
    }

    /// Organize ▸ Copy / Cut: remember the selected pages (the document as it is now); Cut also
    /// deletes them (one page always stays).
    pub fn copy_pages(&mut self, ctx: &egui::Context, cut: bool) {
        let Some((_, id)) = self.active_ids() else { return };
        // What's typed in a form field or open text box is part of the document (#166, #3496).
        if !self.commit_typing_in(ctx, id) {
            return;
        }
        let Some((i, id)) = self.active_ids() else { return };
        let Some(doc) = self.session.get(id) else { return };
        let pages = self.views[i].target_pages();
        let n = doc.info.pages.len();
        if cut && pages.len() >= n {
            self.notify_tr("A document needs at least one page: copy instead");
            return;
        }
        // A newer copy wins over a whole-document copy still reading its pages.
        self.cancel_text_copies();
        let what = if pages.len() == 1 { tl!("1 page").to_string() } else { crate::i18n::fmt(tl!("{n} pages"), &[("n", &pages.len().to_string())]) };
        let clipboard_marker = crate::i18n::fmt(tl!("{what} from {name}"), &[("what", &what), ("name", &doc.name)]);
        // Like any copy, this replaces the system clipboard, so whatever is copied afterwards
        // differs from it, even when it is what the clipboard held before. Where the write
        // fails or is fenced off, the snapshot is what the clipboard still holds.
        self.put_text(&clipboard_marker);
        let system_clip_at_copy = self.read_clipboard();
        let Some(doc) = self.session.get(id) else { return };
        self.page_clipboard = Some(crate::PageClip {
            from: id,
            name: doc.name.clone(),
            bytes: doc.bytes.clone(),
            password: doc.password.clone().map(zeroize::Zeroizing::new),
            pages: pages.clone(),
            system_clip_at_copy,
            clipboard_marker,
            superseded_by_clip: None,
            superseded_by_objects: false,
        });
        if cut {
            self.apply_edit(ctx, Edit::DeletePages { pages: pages.clone() });
        }
        if cut {
            self.notify_fmt("Cut {what}", &[("what", &what)]);
        } else {
            self.notify_fmt("Copied {what}", &[("what", &what)]);
        }
    }

    /// Organize ▸ Paste: insert the copied pages after the selection (or the current page).
    pub fn paste_pages(&mut self, ctx: &egui::Context) {
        let Some(clip) = self.page_clipboard.as_ref() else {
            self.notify_tr("Copy or cut pages first");
            return;
        };
        // Not the whole clip: a clone of it would be one more copy of its password.
        let (from, name, bytes, pages) = (clip.from, clip.name.clone(), clip.bytes.clone(), clip.pages.clone());
        let Some(i) = self.active else { return };
        let at = self.views[i].target_pages().into_iter().max().map_or(0, |p| p + 1);
        let count = pages.len();
        // Pasting into the document the pages came from is a duplicate (or, after Cut, a move):
        // its fields keep their names. Pasting into another document renames colliding ones.
        let field_conflicts = if self.views[i].id == from { pdfcraft_engine::FieldConflicts::Merge } else { pdfcraft_engine::FieldConflicts::Rename };
        if self.apply_edit(ctx, Edit::InsertPagesFrom { name, bytes, pages: Some(pages), at, field_conflicts }) {
            self.views[i].select_pages(&(at..at + count).collect::<Vec<_>>());
        }
    }

    /// Make the active document say what its form shows (#166): apply an edit still queued on
    /// its tab, then commit the text in a field's open editor, which otherwise commits only on
    /// Enter, Tab or clicking away (the editor closes, as clicking away would), then run the
    /// XFA enter and exit scripts of a focus move whose scripts haven't run yet (closing the
    /// editor is one; so is a move made in the same frame), so the document has what they
    /// change too. Run before anything reads the document: Save, Print, Export, Optimize, Sign,
    /// Extract, Split, Copy pages and button scripts.
    ///
    /// Returns false when the field refuses the value (the user is told why), and the caller
    /// must stop: nothing is saved, printed or exported behind the refusal. A value the field's
    /// format refuses stays in the open editor, to be fixed; one its validate action rejects is
    /// dropped and the field keeps its value (see [`Self::apply_queued_edit`]).
    pub(crate) fn commit_form_typing(&mut self, ctx: &egui::Context) -> bool {
        let Some((i, id)) = self.active_ids() else { return true };
        let (applied, _, scroll_refused) = self.apply_queued_edit(ctx, i);
        if !applied || scroll_refused {
            return false;
        }
        let Some(draft) = self.views.get(i).and_then(|v| v.session.forms.focus.clone()) else {
            self.run_focus_scripts(ctx, i);
            return true;
        };
        let Some(edit) = self.session.get(id).and_then(|d| crate::forms_ui::draft_edit(&draft, &d.form)) else {
            // Nothing typed that the document doesn't already have.
            self.run_focus_scripts(ctx, i);
            return true;
        };
        if let Some(view) = self.views.get_mut(i) {
            view.session.forms.focus = None;
        }
        match self.try_apply_edit(ctx, edit) {
            Ok(()) => {
                // The editor closed: the field's exit runs now, unless its change just ran it.
                self.run_focus_scripts(ctx, i);
                return true;
            }
            // The editor stays closed: the field shows the value it kept, and the focus left it.
            Err(e) if e.is_rejected_value() => {
                self.run_focus_scripts(ctx, i);
                return false;
            }
            Err(_) => {}
        }
        // The refused draft goes back as it is: its editor shows again while `forms.focus` holds it.
        if let Some(view) = self.views.get_mut(i) {
            view.session.forms.focus = Some(draft);
        }
        false
    }

    /// XFA enter and exit scripts for where the focus went on tab `i` since it was last looked at,
    /// however it moved (a click, Tab or Shift+Tab, Escape, a click on the page): the
    /// field it left runs its exit, then the field it reached runs its enter. The engine skips an
    /// exit the field's committed change already ran. A tab that closes runs nothing: its
    /// document is going away, and a script changing it then would only ask to save it. A script
    /// that changes the field being edited (an enter clearing a placeholder) shows in its editor
    /// ([`crate::forms_ui::refresh_draft`]), so leaving the field doesn't write the old value back.
    fn run_focus_scripts(&mut self, ctx: &egui::Context, i: usize) {
        let Some(view) = self.views.get_mut(i) else { return };
        // The field's object too: moving between fields sharing a name is a move (#344 review).
        let now = view.session.forms.focus.as_ref().map(|f| (f.name.clone(), f.obj, f.widget));
        if view.session.forms.focused == now {
            return;
        }
        let left = std::mem::replace(&mut view.session.forms.focused, now.clone());
        let id = view.id;
        let edited = view.session.forms.focus.clone();
        use pdfcraft_engine::js::FieldFocus;
        for ((name, obj, widget), focus) in [left.map(|l| (l, FieldFocus::Exit)), now.map(|n| (n, FieldFocus::Enter))].into_iter().flatten() {
            // The edited field's value before this script, to tell its untouched draft from typing:
            // the exit of the field left may have changed it already, and the draft with it.
            let before: Option<(String, Vec<String>)> = edited.as_ref().and_then(|e| {
                crate::forms_ui::focused_field(e, &self.session.get(id)?.form).map(|f| (crate::forms_ui::draft_text(f), f.value.clone()))
            });
            let before_generation = self.session.get(id).map(|d| d.object_inventory_generation());
            match self.session.field_focus_target(id, &name, obj.map(pdfcraft_engine::js::field_object_id), widget, focus) {
                Ok(changed) => {
                    if !changed
                        && self.session.get(id).map(|d| d.object_inventory_generation()) != before_generation
                        && let Some(view) = self.views.get_mut(i)
                    {
                        view.invalidate_content();
                    }
                    if changed
                        && let Some(info) = self.session.get(id).map(|d| d.info.clone())
                        && let Some(view) = self.views.get_mut(i)
                    {
                        view.document_changed(ctx, &info);
                        if let Some(before) = &before
                            && let Some(draft) = view.session.forms.focus.as_mut()
                            && let Some(f) = self.session.get(id).and_then(|d| crate::forms_ui::focused_field(draft, &d.form))
                        {
                            crate::forms_ui::refresh_draft(draft, (&before.0, &before.1), (crate::forms_ui::draft_text(f), &f.value));
                        }
                    }
                    let out = self.session.take_js_output(id);
                    self.handle_js(ctx, id, out);
                }
                Err(e) => self.notify_error(e),
            }
        }
    }

    /// The pointer triggers tab `i` queued (Mouse Enter, Exit, Down, and a check box's Mouse Up
    /// after its toggle), each running its widget's JavaScript in the document's realm (#269).
    fn run_field_triggers(&mut self, ctx: &egui::Context, i: usize) {
        let Some(view) = self.views.get_mut(i) else { return };
        let triggers = std::mem::take(&mut view.session.forms.triggers);
        let id = view.id;
        for ((name, object, widget), trigger) in triggers {
            // The field being edited as it was, so a script changing it shows in its editor
            // while a draft the user already typed into is kept (as `run_focus_scripts` does).
            let before: Option<(String, Vec<String>)> = self.views.get(i).and_then(|v| v.session.forms.focus.as_ref()).and_then(|e| {
                crate::forms_ui::focused_field(e, &self.session.get(id)?.form).map(|f| (crate::forms_ui::draft_text(f), f.value.clone()))
            });
            let before_generation = self.session.get(id).map(|d| d.object_inventory_generation());
            match self.session.field_trigger_target(id, &name, Some(object), widget, trigger) {
                Ok(changed) => {
                    if !changed
                        && self.session.get(id).map(|d| d.object_inventory_generation()) != before_generation
                        && let Some(view) = self.views.get_mut(i)
                    {
                        view.invalidate_content();
                    }
                    if changed
                        && let Some(info) = self.session.get(id).map(|d| d.info.clone())
                        && let Some(view) = self.views.get_mut(i)
                    {
                        view.document_changed(ctx, &info);
                        if let Some(before) = &before
                            && let Some(draft) = view.session.forms.focus.as_mut()
                            && let Some(f) = self.session.get(id).and_then(|d| crate::forms_ui::focused_field(draft, &d.form))
                        {
                            crate::forms_ui::refresh_draft(draft, (&before.0, &before.1), (crate::forms_ui::draft_text(f), &f.value));
                        }
                    }
                    let out = self.session.take_js_output(id);
                    if !out.is_empty() {
                        self.handle_js(ctx, id, out);
                    }
                }
                Err(e) => self.notify_error(e),
            }
        }
    }

    /// Apply the edit queued on tab `i` (the active one, or the old half of a side-by-side
    /// comparison, which is drawn and clicked without being active). Returns false only when it was a
    /// field's typing and the field refused it, or an added-text draft or Fill & Sign placement was refused, after
    /// telling the user why, so the caller can stop. Typing the field's format refuses reopens
    /// in its editor (#166), so it isn't lost; a refused text placement keeps its draft open.
    /// A value the field's validate action rejects (ISO 32000-2 Table 199 `/V`) is dropped
    /// instead, as other readers do: the field keeps the value it had, and the editor Tab or a
    /// click opened on the next field stays open, so the user can go on filling the form.
    ///
    /// Returns `(applied, landed, scroll_refused)`. `applied` and `landed` are about the pass's OWN edit: `landed`
    /// is whether it changed the document (a check box's Mouse Up runs only then). A field that let go as its page
    /// scrolled away (`forms.scroll_commit`) goes in before it, as its own undo step, in the order the user typed. It
    /// goes after the pass's edit when that edit is addressed by position or object (a page edit, a comment, a widget
    /// index (DeleteWidget is always pass-first), a deleted field) or built against the old document (see the list below);
    /// the pass's one-shot state (`marks_across_pages`, the finished comment tool, the applied editor, a picked
    /// image) is set aside meanwhile, so it belongs to the pass's edit. `scroll_refused` reports rejected
    /// typing even when the editor does not reopen, so Save and other queued actions can stop.
    ///
    /// A view marked `settle_quietly` (the user chose a field tool this frame) applies the same way, but a refusal is
    /// said once and dropped: no draft, hold or scrolling.
    pub(crate) fn apply_queued_edit(&mut self, ctx: &egui::Context, i: usize) -> (bool, bool, bool) {
        let reopen = !self.views.get_mut(i).is_some_and(|v| std::mem::take(&mut v.session.forms.settle_quietly));
        // The commit's field scripts can add or delete pages and comments, so an edit addressed by index or position
        // (a deleted comment, a page edit) was built against the document as it stood: it goes first and the scroll
        // commit after it (undo is then not chronological for that pass). An edit addressed by field name is safe either
        // way, and then the steps are in the order the user typed.
        // A DeleteWidget goes first (the commit's scripts can change the widgets, so its index is only right against
        // the document as it stood). The commit is addressed by field name, so it survives the delete of the draft's
        // own widget: once the delete has landed (below), the queued draft is moved to the widget it is on now.
        let follow = self.plan_widget_follow(i);
        let scroll_first = self.scroll_precedes_pending_edit(i);
        let scroll_field = (!scroll_first).then(|| self.queued_scroll_target(i)).flatten();
        let generation = |app: &Self| app.views.get(i).and_then(|v| app.session.get(v.id)).map(|d| d.edit_generation());
        let before_scroll = generation(self);
        let mut scroll = if scroll_first { self.scroll_before_pass(ctx, i, reopen) } else { ScrollCommit::Settled };
        let before = generation(self);
        let id = self.views.get(i).map(|view| view.id);
        let scroll_exits = id.filter(|_| before != before_scroll).and_then(|id| self.session.xfa_focus_exits(id).map(|exits| (id, exits)));
        // The typed value the pass commits, to tell its refusal (back in the focus) from an editor open elsewhere.
        let typed_key = self.views.get(i).and_then(|v| v.session.forms.committed.as_ref().map(|d| (d.name.clone(), d.widget)));
        let applied = self.apply_pass_edit(ctx, i, reopen);
        let landed = generation(self) != before;
        if let Some((id, exits)) = scroll_exits {
            self.session.preserve_xfa_focus_exits(id, exits);
        }
        if landed && let Some(follow) = follow {
            self.apply_widget_follow(i, follow);
        }
        if !scroll_first {
            let pass_exits = id.filter(|_| landed).and_then(|id| self.session.xfa_focus_exits(id).map(|exits| (id, exits)));
            self.follow_scroll_target(i, scroll_field);
            scroll = self.apply_scroll_commit(ctx, i, reopen);
            if let Some((id, exits)) = pass_exits {
                self.session.preserve_xfa_focus_exits(id, exits);
            }
        }
        // The older, refused draft wins over one the pass opened or refused itself.
        let scroll_refused = match scroll {
            ScrollCommit::Settled => false,
            ScrollCommit::Refused => true,
            ScrollCommit::Reopen(draft) => {
                self.reopen_scroll_draft(i, draft, true);
                true
            }
        };
        if !reopen && let Some(forms) = self.views.get_mut(i).map(|v| &mut v.session.forms) {
            // The tool was chosen, so a refused typed value is not reopened (the pass left the focus alone). An
            // editor open on another field (the other pane's) stays.
            if forms.refused_off_screen.as_ref().is_some_and(|(n, _, w, _)| typed_key.as_ref().is_some_and(|(tn, tw)| tn == n && tw == w)) {
                forms.refused_off_screen = None;
            }
        }
        (applied, landed, scroll_refused)
    }

    fn scroll_precedes_pending_edit(&self, i: usize) -> bool {
        self.views.get(i).and_then(|v| v.session.pending_edit.as_ref()).is_none_or(|e| {
            // Edits addressed purely by field name (nothing the commit's scripts could shift), and the two that take
            // the whole form with them, so the typed value is flattened. DuplicateField (pages), DeleteWidget (a widget index, adjusted after it lands) and SetFieldImageTarget (an object reference) hold positions of the
            // old document; DeleteField goes after, so a commit for the field it deletes is dropped quietly
            // instead of being refused and reopened on a field that is gone. ApplyScriptChanges (changes computed
            // against the document as it stood) and XfaEvent (a SOM path) stay pass-first for the same reason.
            match e {
                Edit::SetFieldProps { props, .. } => {
                    props.caption.is_none() && props.export_value.is_none() && props.rect.is_none() && props.rotation.is_none()
                }
                _ => matches!(
                    e,
                    Edit::SetFieldValue { .. }
                        | Edit::ResetForm { .. }
                        | Edit::SetFieldImage { .. }
                        | Edit::SetFieldScript { .. }
                        | Edit::MoveInTabOrder { .. }
                        | Edit::SetCalculationOrder { .. }
                        | Edit::Flatten { .. }
                        | Edit::XfaToStatic
                ),
            }
        })
    }

    fn queued_committed_object(&self, i: usize) -> Option<pdfcraft_cos::ObjRef> {
        let view = self.views.get(i)?;
        let forms = &view.session.forms;
        let draft = forms.committed.as_ref()?;
        let form = &self.session.get(view.id)?.form;
        crate::forms_ui::focused_field(draft, form).map(|field| field.obj)
    }

    fn queued_paragraph_page(&self, i: usize) -> Option<pdfcraft_cos::ObjRef> {
        let view = self.views.get(i)?;
        let pending = view.session.pending_edit.as_ref()?;
        let edits = leaf_edits(pending);
        let page = edits.iter().copied().find_map(|edit| match edit {
            Edit::EditTextBlock { page, .. } => Some(*page),
            _ => None,
        })?;
        self.session.get(view.id)?.page_objects()?.get(page).copied()
    }

    /// Preserve the other pane's earlier typing without applying a position-bound edit to a
    /// document that may have changed under it. Let the user retry drafts with surviving targets.
    fn discard_stale_split_edit(
        &mut self,
        i: usize,
        before: Option<u64>,
        committed_field: Option<pdfcraft_cos::ObjRef>,
        paragraph_page: Option<pdfcraft_cos::ObjRef>,
    ) -> bool {
        let Some(before) = before else { return false };
        let Some(view) = self.views.get_mut(i) else { return false };
        let Some(doc) = self.session.get(view.id).filter(|doc| doc.edit_generation() != before) else { return false };
        if let Some(mut editor) = view.session.applied_editor.take()
            && let Some(object) = paragraph_page
            && let Some(page) = doc.page_objects().and_then(|objects| objects.iter().position(|&candidate| candidate == object))
            && editor.matches_current_paragraph(doc, page)
        {
            editor.page = page;
            editor.focus = true;
            view.session.line_editor = Some(editor);
        }
        let content_cancelled = view.session.pending_edit.as_ref().is_some_and(|pending| {
            leaf_edits(pending)
                .iter()
                .copied()
                .any(|edit| matches!(edit, Edit::AddText { .. } | Edit::UpdateContent { .. } | Edit::DeleteContent { .. }))
        });
        let saved_draft = if content_cancelled { view.session.applied_draft.take() } else { None };
        if let Some(posted) = view.session.applied_composer.take()
            && view.session.comments.composer.is_none()
        {
            // A page edit by the other pane can have moved the page: follow it by identity, and
            // drop the draft when the page is gone.
            let page = match posted.page_object {
                Some(object) => doc.page_objects().and_then(|objects| objects.iter().position(|&candidate| candidate == object)),
                None => Some(posted.composer.page),
            };
            let mut composer = posted.composer;
            let mut keep = page.is_some();
            if let crate::comments::ComposerKind::Edit(_) = composer.kind {
                // An edited comment comes back only if that very annotation is still on its page,
                // at whatever position it has now.
                let position = page
                    .zip(posted.page_object)
                    .zip(posted.annotation)
                    .and_then(|((_, page_object), annotation)| doc.annotation_position(page_object, annotation));
                match position {
                    Some(index) => {
                        composer.kind = crate::comments::ComposerKind::Edit(index);
                        if let Some(annotation) = doc.info.annotations.iter().find(|a| Some(a.page) == page && a.index == index) {
                            composer.at = crate::comments::edit_anchor(&doc.info, annotation);
                        }
                    }
                    None => keep = false,
                }
            }
            if let (true, Some(page)) = (keep, page) {
                view.session.comments.composer = Some(crate::comments::Composer { page, ..composer });
                view.session.comments.replace = posted.replace;
            }
        }
        view.session.pending_text_open = None;
        view.session.pending_edit = None;
        view.session.fill_signature = None;
        if let Some((mut draft, select_added, identity, page_object)) = saved_draft {
            // The other pane can have moved or removed pages: follow the draft's page by identity.
            let page = match page_object {
                Some(object) => doc.page_objects().and_then(|objects| objects.iter().position(|&candidate| candidate == object)),
                None => Some(draft.page),
            };
            // The queued copy holds the unremapped draft; it must not overwrite the remap below.
            view.session.content.queued = None;
            if let Some(page) = page {
                draft.page = page;
                let remapped = match draft.index {
                    None => (draft.page < doc.info.pages.len()).then_some(None),
                    Some(index) => {
                        let items: Vec<_> = doc.added().iter().filter(|a| a.page == draft.page).collect();
                        let found = match identity {
                            Some(obj) => items.iter().position(|a| a.obj == obj && matches!(a.content, pdfcraft_engine::AddedContent::Text(_))),
                            None => items.get(index).filter(|a| matches!(a.content, pdfcraft_engine::AddedContent::Text(_))).map(|_| index),
                        };
                        found.map(Some)
                    }
                };
                if let Some(index) = remapped {
                    view.session.content.draft = Some(TextDraft { index, focus: true, ..draft });
                    view.session.content.select_added = select_added;
                }
            }
        }
        let draft = view.session.forms.committed.take();
        view.session.marks_across_pages = None;
        view.session.comments.tool_done = false;
        view.session.picked_image = None;
        if let (Some(mut draft), Some(object)) = (draft, committed_field)
            && !view.session.forms.settle_quietly
        {
            draft.obj = Some(object);
            self.reopen_scroll_draft(i, draft, false);
        }
        self.notify_tr("The document changed before this edit could be applied");
        true
    }

    /// Capture the field before an earlier edit can rename it or replace XFA's field objects.
    fn queued_scroll_target(&self, i: usize) -> Option<ScrollTarget> {
        let view = self.views.get(i)?;
        let draft = &view.session.forms.scroll_commit.as_ref()?.1;
        let doc = self.session.get(view.id)?;
        let field = crate::forms_ui::focused_field(draft, &doc.form)?;
        let object = field.obj;
        let widget = field.widgets.get(draft.widget).map(|widget| widget.obj);
        let som = doc.xfa_field_objects().into_iter().find_map(|(som, (_, field))| (object == field).then_some((som, doc.xfa_removal_epoch())));
        Some(ScrollTarget { object, widget, xfa: som })
    }

    fn follow_scroll_target(&mut self, i: usize, target: Option<ScrollTarget>) {
        let Some(ScrollTarget { object, widget, xfa }) = target else { return };
        self.follow_scroll_field(i, Some(object), xfa.as_ref().map(|(som, epoch)| (som.as_str(), *epoch)));
        // The field can survive while another pane removes a preceding widget.
        if let Some(widget) = widget
            && let Some(view) = self.views.get_mut(i)
            && let Some((_, draft)) = view.session.forms.scroll_commit.as_mut()
            && let Some(doc) = self.session.get(view.id)
            && let Some(field) = crate::forms_ui::focused_field(draft, &doc.form)
            && let Some(index) = field.widgets.iter().position(|candidate| candidate.obj == widget)
        {
            draft.widget = index;
        }
    }

    fn follow_scroll_field(&mut self, i: usize, target: Option<pdfcraft_cos::ObjRef>, xfa: Option<(&str, u64)>) {
        let (Some(target), Some(view)) = (target, self.views.get_mut(i)) else { return };
        let field = self.session.get(view.id).and_then(|doc| {
            let target = match xfa {
                Some((som, epoch)) if epoch != doc.xfa_removal_epoch() => {
                    let current = doc.xfa_som_after_removals(epoch, som)?;
                    doc.xfa_field_objects().remove(&current)?.1
                }
                Some((som, _)) if !doc.form.iter().any(|field| field.obj == target) => doc.xfa_field_objects().remove(som)?.1,
                _ => target,
            };
            doc.form.iter().find(|field| field.obj == target)
        });
        let Some(field) = field else {
            view.session.forms.scroll_commit = None;
            return;
        };
        if let Some((Edit::SetFieldValue { name, .. }, draft)) = view.session.forms.scroll_commit.as_mut() {
            name.clone_from(&field.name);
            draft.name.clone_from(&field.name);
            draft.obj = Some(field.obj);
        }
    }

    /// Preserve what the user clicked before running the older scroll commit and its scripts.
    fn scroll_before_pass(&mut self, ctx: &egui::Context, i: usize, reopen: bool) -> ScrollCommit {
        let options = self.views.get(i).filter(|view| view.session.forms.scroll_commit.is_some()).and_then(|_| self.queued_choice_form(i));
        let scroll = self.apply_scroll_commit(ctx, i, reopen);
        self.remap_queued_choice(i, options.as_deref().map(Vec::as_slice));
        scroll
    }

    fn queued_choice_form(&self, i: usize) -> Option<std::sync::Arc<Vec<pdfcraft_engine::FormField>>> {
        use pdfcraft_engine::FieldValue::ChoiceIndices;
        let view = self.views.get(i)?;
        if matches!(view.session.pending_edit, Some(Edit::SetFieldValue { value: ChoiceIndices(_), .. })) {
            Some(self.session.get(view.id)?.form.clone())
        } else {
            None
        }
    }

    fn remap_queued_choice(&mut self, i: usize, old_form: Option<&[pdfcraft_engine::FormField]>) {
        use pdfcraft_engine::FieldValue::ChoiceIndices;
        if let Some(old_form) = old_form
            && let Some(view) = self.views.get_mut(i)
            && let Some(Edit::SetFieldValue { name, value: ChoiceIndices(picked) }) = view.session.pending_edit.as_mut()
        {
            let field = |form: &[pdfcraft_engine::FormField]| form.iter().position(|field| field.name == *name);
            let options = field(old_form).and_then(|old| {
                let new_form = &self.session.get(view.id)?.form;
                let new = field(new_form)?;
                let (old, new) = (&old_form[old], &new_form[new]);
                (old.obj == new.obj).then_some((&old.options, &new.options))
            });
            if let Some((_, anchor)) = view.session.forms.list_anchor.as_mut().filter(|(field, _)| field.as_str() == name.as_str()) {
                if let Some(index) =
                    options.and_then(|(old, new)| remap_choice_indices(old, new, &[*anchor])).and_then(|indices| indices.first().copied())
                {
                    *anchor = index;
                } else {
                    view.session.forms.list_anchor = None;
                }
            }
            let indices = options.and_then(|(old, new)| remap_choice_indices(old, new, picked));
            if let Some(indices) = indices {
                *picked = indices;
            } else {
                view.session.pending_edit = None;
                view.session.forms.committed = None;
                self.notify_tr("The selected list option is no longer available");
            }
        }
    }

    /// A button reset or Clear discards the drafts it covers in every view of this document.
    pub(crate) fn discard_form_typing(&mut self, id: pdfcraft_engine::DocId, names: Option<&[String]>) {
        let covers = |name: &str| names.is_none_or(|names| names.iter().any(|field| field == name));
        for view in self.views.iter_mut().filter(|view| view.id == id) {
            let session = &mut view.session;
            session.forms.discard_typing(covers);
            let _ = session.forms.committed.take_if(|draft| covers(&draft.name));
            let mut canceled_writes = Vec::new();
            let mut cancel_write = |edit: &Edit| {
                if let Edit::SetFieldValue { name, .. } = edit
                    && covers(name)
                {
                    canceled_writes.push(name.clone());
                    true
                } else {
                    false
                }
            };
            let clear_edit = match &mut session.pending_edit {
                Some(Edit::Batch { edits, .. }) => {
                    edits.retain(|edit| !cancel_write(edit));
                    edits.is_empty()
                }
                Some(edit) => cancel_write(edit),
                None => false,
            };
            if clear_edit {
                session.pending_edit = None;
            }
            // A covered toggle must not run its queued Mouse Up script after the reset.
            session
                .forms
                .triggers
                .retain(|((name, ..), trigger)| !matches!(trigger, pdfcraft_engine::FieldTrigger::MouseUp) || !canceled_writes.contains(name));
        }
    }

    /// A field tool keeps queued typing on the normal commit path, with no editor reopened on refusal.
    pub(crate) fn settle_for_field_tool(&mut self, i: Option<usize>) {
        let Some(i) = i else { return };
        if let Some(forms) = self.views.get_mut(i).map(|v| &mut v.session.forms) {
            forms.focus = None;
            forms.refused_off_screen = None;
        }
        self.settle_typing_quietly(i);
    }

    /// Choosing a form-field tool: the typing queued on tab `i` (its scroll commit or pending edit) and on the other
    /// pane's tab goes in through the frame's normal path (`process_pending_edits`), but a refusal is only said, not
    /// reopened. This marks the tabs; it applies nothing.
    pub(crate) fn settle_typing_quietly(&mut self, i: usize) {
        use crate::panes::Place;
        let other = self.views.get(i).map(|v| if v.place() == Place::Main { Place::Second } else { Place::Main });
        let other = other.and_then(|p| self.panes.split.and_then(|_| self.pane_front(p)));
        for k in std::iter::once(i).chain(other.filter(|&k| k != i)) {
            if let Some(view) = self.views.get_mut(k)
                && (view.session.pending_edit.is_some() || view.session.forms.scroll_commit.is_some())
            {
                view.session.forms.settle_quietly = true;
            }
        }
    }

    /// Plans how the queued scroll commit's draft follows the widget deletes of the tab's queued pass edit (a
    /// DeleteWidget, or each top-level DeleteWidget of a Batch, in order), entirely against the form as it stands
    /// before the pass; it is applied only if the pass lands. The draft's field is found as `focused_field` finds it
    /// (by object and name, else the first field with the name). Each delete hits the first field with its name.
    /// Deleting its only widget or a widget merged with the field removes that field, so the next twin can be hit.
    /// When the hit is the draft's field: a later widget moves down one, the deleted widget's draft moves to
    /// the widget that slid into its slot (the one before when the last was deleted), and with no widget left the
    /// commit is dropped without a word, as for DeleteField.
    fn plan_widget_follow(&self, i: usize) -> Option<Follow> {
        let view = self.views.get(i)?;
        let (_, draft) = view.session.forms.scroll_commit.as_ref()?;
        let form = self.session.get(view.id).map(|d| d.form.as_slice()).unwrap_or(&[]);
        let field = crate::forms_ui::focused_field(draft, form)?;
        let (target, mut n, mut idx) = (field.obj, field.widgets.len(), draft.widget);
        let deletes: Vec<&Edit> = match view.session.pending_edit.as_ref()? {
            Edit::Batch { edits, .. } => edits.iter().collect(),
            e => vec![e],
        };
        if !deletes.iter().any(|edit| matches!(edit, Edit::DeleteWidget { .. })) {
            return None;
        }
        let mut fields: Vec<_> = form.iter().map(|f| (f.name.as_str(), f.obj, f.widgets.iter().map(|w| w.obj).collect::<Vec<_>>())).collect();
        let mut touched = false;
        for e in deletes {
            let Edit::DeleteWidget { name, widget } = e else { continue };
            let Some(pos) = fields.iter().position(|(fname, _, _)| *fname == name.as_str()) else { continue };
            let Some(hit) = fields.get_mut(pos) else { continue };
            let Some(obj) = hit.2.get(*widget) else { continue };
            let (hit_obj, deleted_field) = (hit.1, hit.2.len() < 2 || *obj == hit.1);
            if deleted_field {
                fields.remove(pos);
            } else {
                hit.2.remove(*widget);
            }
            if hit_obj != target {
                continue;
            }
            touched = true;
            if deleted_field {
                return Some(Follow::Drop);
            }
            n -= 1;
            if idx > *widget {
                idx = idx.saturating_sub(1);
            } else if idx == *widget {
                idx = (*widget).min(n - 1);
            }
        }
        touched.then_some(Follow::Widget(idx, target))
    }

    /// Applies a planned follow to tab `i`'s scroll commit once the pass has landed.
    fn apply_widget_follow(&mut self, i: usize, follow: Follow) {
        let Some(forms) = self.views.get_mut(i).map(|v| &mut v.session.forms) else { return };
        match follow {
            Follow::Drop => forms.scroll_commit = None,
            Follow::Widget(idx, obj) => {
                if let Some((_, f)) = forms.scroll_commit.as_mut() {
                    f.widget = idx;
                    f.obj = Some(obj);
                }
            }
        }
    }

    /// The pass's own edit. With `reopen` false (a field tool was chosen) a refused typed value is not put back in
    /// the focus: an editor open on another field stays as it is.
    fn apply_pass_edit(&mut self, ctx: &egui::Context, i: usize, reopen: bool) -> bool {
        let queued_text = self.views.get_mut(i).and_then(|v| v.session.content.queued.take());
        let text_placement = self.views.get_mut(i).and_then(|v| v.session.fill_text_placement.take());
        let Some(edit) = self.views.get_mut(i).and_then(|v| v.session.pending_edit.take()) else {
            self.finish_fill_text_placement(ctx, i, text_placement, false, false);
            return self.finish_queued_text(i, queued_text, false);
        };
        // Another page editor can replace the queued edit. Only this draft's actual placement
        // may clear it; accepting an unrelated edit must leave the user's text available.
        let placing_text = text_placement.is_some()
            && self.views.get(i).and_then(|v| v.session.fill_text.as_ref()).is_some_and(|draft| places_fill_text(&edit, draft));
        let includes_text = queued_text.as_ref().is_some_and(|queued| queued.included_in(&edit));
        let signature_page = self.views.get_mut(i).and_then(|v| v.session.fill_signature.take());
        let doc_id = self.views.get(i).map(|v| v.id);
        let committed = self.views.get_mut(i).and_then(|v| v.session.forms.committed.take());
        let typed = match (&edit, &committed) {
            (Edit::SetFieldValue { name, .. }, Some(draft)) => *name == draft.name,
            _ => false,
        };
        let result = self.try_apply_edit_at(ctx, i, edit);
        self.finish_fill_text_placement(ctx, i, text_placement, placing_text, result.is_ok());
        let text_ok = self.finish_queued_text(i, queued_text, result.is_ok() && includes_text);
        if let Err(e) = result {
            if !typed {
                return !placing_text && text_ok;
            }
            if let Some(view) = self.views.get_mut(i) {
                // The click whose press committed the typing is the field's: a link under it is
                // not followed (`canvas::follow_link`).
                view.typing_refused_at = Some(ctx.input(|input| input.time));
                if reopen
                    && !e.is_rejected_value()
                    && let Some(draft) = committed
                {
                    view.session.forms.focus = Some(draft);
                }
            }
            return false;
        }
        if signature_page.is_some()
            && let Some(id) = doc_id
        {
            self.placed_signatures.insert(id);
            // A new signature shows the Lock now notice again, even if the last was dismissed.
            if let Some(view) = self.views.get_mut(i) {
                view.lock_offer_dismissed = false;
            }
        }
        // Tab can wrap to the same field (including another widget of that field).
        // Its new editor was opened before this edit ran, so it still holds the old
        // value. Refresh from the accepted form before Save can commit that stale draft.
        if typed
            && let Some(view) = self.views.get_mut(i)
            && let Some(focus) = view.session.forms.focus.as_mut()
            && committed.as_ref().is_some_and(|draft| draft.name == focus.name)
            && let Some(field) = self.session.get(view.id).and_then(|doc| doc.form.iter().find(|field| field.name == focus.name))
        {
            focus.text = crate::forms_ui::draft_text(field);
            focus.picked = field.value.clone();
        }
        if let Some(page) = signature_page
            && let Some(view) = self.views.get_mut(i)
        {
            // Signature imports are a labeled batch; select their appended stamp just
            // as AddAnnotation selects a typed or drawn signature.
            let newest =
                self.session.get(view.id).and_then(|d| d.info.annotations.iter().filter(|a| a.page == page && !a.is_reply()).map(|a| a.index).max());
            view.session.comments.select(newest.map(|index| (page, index)));
            view.session.comments.reveal = true;
            // A field tool chosen in the same frame stays: the placement was queued before the user picked it.
            if !matches!(self.quick_tool, crate::QuickTool::Field(_)) {
                self.quick_tool = crate::QuickTool::Select;
            }
        }
        text_ok
    }

    /// Canvas typing belongs to the queued edit, not to whichever page control ran last.
    fn finish_queued_text(&mut self, i: usize, queued: Option<crate::content_ui::QueuedText>, accepted: bool) -> bool {
        let Some(queued) = queued else { return true };
        if accepted {
            if queued.done && !(self.quick_tool == crate::QuickTool::AddText && self.comment_prefs.pinned) {
                self.quick_tool = crate::QuickTool::Select;
            }
            return true;
        }
        if let Some(view) = self.views.get_mut(i) {
            queued.restore(&mut view.session.content);
            view.session.pending_text_open = None;
            if view.session.line_editor.as_ref().is_some_and(|ed| !ed.has_changes()) {
                view.session.line_editor = None;
            }
        }
        false
    }

    /// Apply the typing of a field whose page scrolled out of view (`forms.scroll_commit`) on tab `i`, as its own
    /// undo step, before the pass's edit. When the field's format refuses it, the draft is returned (and is the
    /// focus again, held there by `refused_off_screen`: the refusal was said already) and the field's widget is
    /// shown once, so the notice and the draft are on screen together. A value the field's validate action
    /// rejects is dropped, as for any commit.
    ///
    /// A commit whose field no longer exists (a page edit of the pass took it) is dropped without a word. With
    /// `reopen` false (the user chose another tool) a refusal is said once and dropped: no draft, hold or scrolling.
    fn apply_scroll_commit(&mut self, ctx: &egui::Context, i: usize, reopen: bool) -> ScrollCommit {
        let Some((edit, mut draft)) = self.views.get_mut(i).and_then(|v| v.session.forms.scroll_commit.take()) else {
            return ScrollCommit::Settled;
        };
        let Some(obj) =
            self.views.get(i).and_then(|v| self.session.get(v.id)).and_then(|d| crate::forms_ui::focused_field(&draft, &d.form).map(|f| f.obj))
        else {
            return ScrollCommit::Settled;
        };
        draft.obj = Some(obj);
        // Set the pass's one-shot state aside: the scroll commit's own follow-ups must not consume it.
        let aside = self.views.get_mut(i).map(|v| {
            (
                v.session.marks_across_pages.take(),
                std::mem::take(&mut v.session.comments.tool_done),
                v.session.applied_editor.take(),
                v.session.picked_image.take(),
            )
        });
        // Tab `i`'s own document: it need not be the active tab (the old half of a comparison).
        let result = self.try_apply_edit_at(ctx, i, edit);
        if let (Some((marks, tool_done, editor, image)), Some(v)) = (aside, self.views.get_mut(i)) {
            v.session.marks_across_pages = marks;
            v.session.comments.tool_done = tool_done;
            v.session.applied_editor = editor;
            v.session.picked_image = image;
        }
        let Err(e) = result else {
            return ScrollCommit::Settled;
        };
        if e.is_rejected_value() || !reopen {
            return ScrollCommit::Refused;
        }
        ScrollCommit::Reopen(draft)
    }

    /// Restore a rejected draft after the pass edit and its scripts can no longer change widget eligibility.
    fn reopen_scroll_draft(&mut self, i: usize, mut draft: crate::forms_ui::Focus, refused: bool) {
        // Use the field object captured before committing. It survives a rename, and a deleted
        // field must not reopen a different field with the same name.
        let found = self.views.get(i).and_then(|v| self.session.get(v.id)).and_then(|d| {
            let f = d.form.iter().find(|f| Some(f.obj) == draft.obj)?;
            let widget = reopen_widget(&d.form, &d.info, f.obj, draft.widget)?;
            let w = f.widgets.get(widget)?;
            Some((f.name.clone(), widget, crate::forms_ui::reveal_target(w.page?, w.rect)))
        });
        let Some((name, widget, target)) = found else {
            self.notify_tr(if refused {
                "The rejected field value cannot be reopened at an editable widget"
            } else {
                "The pending field edit cannot be reopened because its widget is no longer available"
            });
            return;
        };
        draft.name = name;
        draft.widget = widget;
        if let Some(view) = self.views.get_mut(i) {
            view.session.forms.refused_off_screen = refused.then(|| (draft.name.clone(), draft.obj, draft.widget, draft.text.clone()));
            view.session.forms.focus = Some(draft);
            view.session.pending_page = Some(target);
        }
    }

    fn finish_fill_text_placement(
        &mut self,
        ctx: &egui::Context,
        i: usize,
        placement: Option<crate::fill_sign::TextPlacement>,
        submitted: bool,
        applied: bool,
    ) {
        let Some(placement) = placement else { return };
        let Some(view) = self.views.get_mut(i) else { return };
        if submitted && applied {
            view.session.fill_text = placement.next;
        } else if let Some(draft) = view.session.fill_text.as_mut() {
            draft.focus = true;
        }
        ctx.request_repaint();
    }

    /// [`Self::commit_form_typing`] for document `id`, which may not be the active tab (a save
    /// panel answering later, Close All). If its tab has typing or a queued edit, the tab is
    /// brought forward first, so the commit and any field scripts act on that document.
    ///
    /// Each tab of the document holds typing of its own (split view). The tab in use stays active
    /// when the others have been committed.
    pub(crate) fn commit_typing_in(&mut self, ctx: &egui::Context, id: pdfcraft_engine::DocId) -> bool {
        let keep = self.active_ids().filter(|(_, active)| *active == id).and_then(|(i, _)| self.views.get(i)).map(|v| v.pane.key);
        // A prior tab can run scripts that reorder the list before this tab's pick is applied.
        let tabs: Vec<_> = self
            .views
            .iter()
            .enumerate()
            .filter(|(_, v)| v.id == id)
            .map(|(i, v)| (v.pane.key, self.queued_choice_form(i), self.queued_scroll_target(i)))
            .collect();
        let mut committed = true;
        let mut changed_elsewhere = false;
        for (key, options, scroll) in tabs {
            if let Some(i) = self.tab_with_key(key) {
                let before = self.session.get(id).map(|d| d.edit_generation());
                self.follow_scroll_target(i, scroll);
                self.remap_queued_choice(i, options.as_deref().map(Vec::as_slice));
                committed = committed && self.commit_typing_of_tab(ctx, i, id);
                changed_elsewhere |= keep != Some(key) && self.session.get(id).map(|d| d.edit_generation()) != before;
            }
        }
        if !committed {
            return false;
        }
        if let Some(i) = keep.and_then(|k| self.tab_with_key(k)) {
            self.active = Some(i);
            // `sync_views` takes the active view for the one that made the change and skips it.
            if changed_elsewhere && let (Some(view), Some(doc)) = (self.views.get_mut(i), self.session.get(id)) {
                view.document_changed(ctx, &doc.info);
            }
        }
        true
    }

    /// How many pages document `id` has. Committing typing can change it: an XFA form is laid out again.
    pub(crate) fn page_count(&self, id: pdfcraft_engine::DocId) -> Option<usize> {
        self.session.get(id).map(|d| d.info.pages.len())
    }

    /// [`Self::commit_typing_in`] for one tab of the document.
    fn commit_typing_of_tab(&mut self, ctx: &egui::Context, i: usize, id: pdfcraft_engine::DocId) -> bool {
        // Added text the standard fonts can't draw can't be saved: show it rather than drop it.
        // Its page is brought into view, so the text, the warning and Discard are on screen.
        let blocked = self.views.get_mut(i).and_then(|v| {
            let c = v.session.content.blocked()?;
            v.session.content.hold_blocked();
            if let Some(page) = v.session.content.draft.as_ref().map(|d| d.page) {
                v.go_to_page(page);
            }
            Some(c)
        });
        if let Some(c) = blocked {
            self.active = Some(i);
            self.notify(crate::content_ui::undrawable_message(c));
            return false;
        }
        let typing = self.views.get(i).is_some_and(|v| {
            v.session.pending_edit.is_some()
                || v.session.forms.scroll_commit.is_some()
                || v.session.forms.focus.is_some()
                || v.session.content.draft.is_some()
                || v.session.line_editor.as_ref().is_some_and(|ed| ed.has_changes())
                || v.session.fill_text.as_ref().is_some_and(|t| !t.text.trim().is_empty())
        });
        if self.active != Some(i) {
            if !typing {
                return true;
            }
            self.active = Some(i);
        }
        let Some(key) = self.views.get(i).map(|v| v.pane.key) else { return true };
        if !self.commit_form_typing(ctx) {
            return false;
        }
        // The form's scripts can bring another document forward (a check box's click opening an
        // attached PDF): the open text boxes still belong to this tab.
        let Some(i) = self.tab_with_key(key) else { return false };
        let committed = self.commit_open_fill_text(ctx, i, id) && self.commit_open_text_edits(ctx, i, id);
        if !committed && !self.is_active_document(id) {
            // `apply_typed_text` refused: show the box that still holds the text.
            self.active = Some(i);
            self.notify_tr("The form's scripts switched to another document, so your text was not added. It is still in its box: try again.");
        }
        committed
    }

    fn is_active_document(&self, id: pdfcraft_engine::DocId) -> bool {
        self.active_ids().is_some_and(|(_, active)| active == id)
    }

    /// [`Self::apply_edit`] for text typed in document `id`: refused when another document is
    /// active, which would get the text instead (#10970). The caller keeps the text in its box.
    fn apply_typed_text(&mut self, ctx: &egui::Context, id: pdfcraft_engine::DocId, edit: Edit) -> bool {
        self.is_active_document(id) && self.apply_edit(ctx, edit)
    }

    /// The Edit a PDF ▸ Text boxes (new text, and a paragraph open for editing) commit on
    /// click-away. Save does that first, so the typed text is in the file instead of being left
    /// open on the screen (#3496).
    fn commit_open_text_edits(&mut self, ctx: &egui::Context, i: usize, id: pdfcraft_engine::DocId) -> bool {
        let Some(doc) = self.session.get(id) else { return true };
        let Some(view) = self.views.get_mut(i) else { return true };
        // Both are taken out of the view before either edit runs, so keep what is needed to put
        // back whichever one the document refuses: typed text must not be lost.
        let (draft, select_added, editor) = (view.session.content.draft.clone(), view.session.content.select_added, view.session.line_editor.clone());
        let added = view.session.content.finish_draft(doc.added());
        let paragraph = view.session.line_editor.take_if(|ed| ed.has_changes()).and_then(crate::edit_text_ui::finished_edit);
        let added_ok = added.is_none_or(|edit| self.apply_typed_text(ctx, id, edit));
        let paragraph_ok = paragraph.is_none_or(|edit| self.apply_typed_text(ctx, id, edit));
        if let Some(view) = self.views.get_mut(i) {
            if !added_ok {
                (view.session.content.draft, view.session.content.select_added) = (draft, select_added);
            }
            if !paragraph_ok {
                view.session.line_editor = editor;
            }
        }
        added_ok && paragraph_ok
    }

    /// The Fill & Sign type box commits on click-away. Save does that first, so the text is in
    /// the file (and can be flattened) instead of being left on the screen.
    fn commit_open_fill_text(&mut self, ctx: &egui::Context, i: usize, id: pdfcraft_engine::DocId) -> bool {
        let Some(tb) = self.views.get(i).and_then(|v| v.session.fill_text.clone()) else { return true };
        if tb.text.trim().is_empty() {
            if let Some(view) = self.views.get_mut(i) {
                view.session.fill_text = None;
            }
            return true;
        }
        let author = self.comment_prefs.author.clone();
        let rotation = self.session.get(id).map_or(0, |doc| crate::comments::page_rotation(&doc.info, tb.page));
        let look = crate::fill_sign::TypedLook { color: tb.color, border: tb.border };
        let edit = crate::fill_sign::typed_with(tb.page, tb.at, &tb.text, tb.size, rotation, &author, look);
        if self.apply_typed_text(ctx, id, edit) {
            if let Some(view) = self.views.get_mut(i) {
                view.session.fill_text = None;
            }
            true
        } else {
            false
        }
    }

    /// When the preference is on, bake Fill & Sign marks before the bytes are written.
    /// Returns false when the document is not allowed to change (nothing is written).
    fn flatten_fill_sign_for_save(&mut self, ctx: &egui::Context, id: pdfcraft_engine::DocId) -> bool {
        if !self.flatten_fill_sign_on_save {
            return true;
        }
        let before = self.session.get(id).map(|d| d.edit_generation());
        if let Err(e) = self.session.apply(id, Edit::FlattenFillSign) {
            self.notify_error(e);
            return false;
        }
        let after = self.session.get(id).map(|d| d.edit_generation());
        if before != after
            && let Some(doc) = self.session.get(id)
            && let Some(view) = self.asking_tab(id).and_then(|i| self.views.get_mut(i))
        {
            // The tab in use: `sync_views` brings any other tab of the document up to date.
            view.document_changed(ctx, &doc.info);
        }
        true
    }

    /// Whether tab `index` has work that isn't saved: edits, or form typing not committed yet.
    pub(crate) fn has_unsaved_work(&self, index: usize) -> bool {
        let Some(v) = self.views.get(index) else { return self.has_unsaved_typing(index) };
        // Typing not yet committed is unsaved work even without the document.
        let Some(doc) = self.session.get(v.id) else { return self.has_unsaved_typing(index) };
        // An image imported as a new PDF is unsaved only once it differs from what was imported (#4942).
        let dirty = if let Some(baseline) = &v.imported_image_baseline {
            let generation = doc.edit_generation();
            if let Some((cached_gen, cached_dirty)) = v.imported_image_dirty.get()
                && cached_gen == generation
            {
                cached_dirty
            } else {
                let d = !std::sync::Arc::ptr_eq(&doc.bytes, baseline) && doc.bytes.as_slice() != baseline.as_slice();
                v.imported_image_dirty.set(Some((generation, d)));
                d
            }
        } else {
            doc.dirty
        };
        dirty || self.has_unsaved_typing(index)
    }

    /// Whether tab `index` holds work of its own that isn't in its document yet: form typing not
    /// committed, an edit waiting, text being typed. (The document's own edits are shared with
    /// any other tab of it, in split view.)
    pub(crate) fn has_unsaved_typing(&self, index: usize) -> bool {
        let Some(v) = self.views.get(index) else { return false };
        let Some(doc) = self.session.get(v.id) else { return false };
        v.session.pending_edit.is_some()
            || v.session.forms.scroll_commit.is_some()
            || v.session.content.blocked().is_some()
            || v.session.forms.focus.as_ref().is_some_and(|f| crate::forms_ui::draft_edit(f, &doc.form).is_some())
            || v.session.fill_text.as_ref().is_some_and(|t| !t.text.trim().is_empty())
            || new_text_typed(v)
            || v.session.line_editor.as_ref().is_some_and(|ed| ed.has_unsaved_text())
    }
}

fn rect_matches(a: [f64; 4], b: [f64; 4]) -> bool {
    a.iter().zip(b.iter()).all(|(x, y)| (x - y).abs() < 1e-3)
}

/// The picture an arrange edit moves, and whether another picture on its page looks the same
/// (same name, object and box), before the edit is applied.
fn arrange_image_target(doc: Option<&pdfcraft_engine::Document>, edit: &Edit) -> Option<(pdfcraft_engine::PageImage, bool)> {
    let Edit::EditPageImage { page, index, change: pdfcraft_engine::ImageEdit::Arrange(_) } = edit else { return None };
    let images = doc?.page_images(*page);
    let target = images.get(*index).cloned()?;
    let ambiguous =
        images.iter().filter(|img| img.name == target.name && img.object == target.object && rect_matches(img.rect, target.rect)).count() > 1;
    Some((target, ambiguous))
}

fn re_resolve_image_selection(
    view: &mut crate::DocView,
    page: usize,
    target: &pdfcraft_engine::PageImage,
    ambiguous_before: bool,
    page_images: &[pdfcraft_engine::PageImage],
) {
    let exact_matches: Vec<usize> = page_images
        .iter()
        .enumerate()
        .filter(|(_, img)| img.name == target.name && img.object == target.object && rect_matches(img.rect, target.rect))
        .map(|(idx, _)| idx)
        .collect();
    let new_idx = if !ambiguous_before && exact_matches.len() == 1 {
        exact_matches.first().copied()
    } else if !ambiguous_before && exact_matches.is_empty() {
        let name_obj_matches: Vec<usize> =
            page_images.iter().enumerate().filter(|(_, img)| img.name == target.name && img.object == target.object).map(|(idx, _)| idx).collect();
        if name_obj_matches.len() == 1 {
            name_obj_matches.first().copied()
        } else if name_obj_matches.is_empty() {
            let name_matches: Vec<usize> = page_images.iter().enumerate().filter(|(_, img)| img.name == target.name).map(|(idx, _)| idx).collect();
            if name_matches.len() == 1 { name_matches.first().copied() } else { None }
        } else {
            None
        }
    } else {
        None
    };
    if let Some(s) = view.session.image_selection.as_mut().filter(|s| s.page == page) {
        if let Some(idx) = new_idx {
            s.index = idx;
        } else {
            view.session.image_selection = None;
        }
    }
}

/// The single page a content edit changes (`None` for other edits). Like comment edits,
/// these leave every other page's bytes, geometry and text alone, so their rasters stay valid.
fn content_page(edit: &Edit) -> Option<usize> {
    match edit {
        Edit::MoveObjects { page, .. }
        | Edit::DeleteObjects { page, .. }
        | Edit::EditTextLine { page, .. }
        | Edit::EditTextBlock { page, .. }
        | Edit::EditPageImage { page, .. }
        | Edit::AddText { page, .. }
        | Edit::AddImage { page, .. }
        | Edit::UpdateContent { page, .. }
        | Edit::DeleteContent { page, .. }
        | Edit::ReplaceImage { page, .. }
        | Edit::PasteObjects { page, .. }
        | Edit::ResizePageGraphic { page, .. }
        | Edit::DeletePageGraphic { page, .. }
        | Edit::DeletePageGraphics { page, .. }
        | Edit::RestackObject { page, .. }
        | Edit::RestackObjects { page, .. } => Some(*page),
        _ => None,
    }
}

/// A signature shows its state on its own page, which an edit elsewhere can change (a
/// certification forbidding it, say): every page redraws. An edit that moves no page (a form edit,
/// or one to a page's comments or content) keeps the values typed, in it and before it, showing
/// until their pages redraw.
fn signatures_changed_after_edit(
    ctx: &egui::Context,
    view: &mut crate::DocView,
    edit: &Edit,
    info: &pdfcraft_render::DocInfo,
    annots_before: &[pdfcraft_render::Annotation],
    form_unbaked: Option<Vec<(String, usize)>>,
    one_page: Option<usize>,
) {
    let waiting = (form_unbaked.is_some() || one_page.is_some()).then(|| std::mem::take(&mut view.session.forms.unbaked));
    if let Edit::DeleteAnnotation { page, index } = edit {
        // Remap surviving comments before generic slot pruning loses their state.
        view.session.comments.annotation_deleted(annots_before, info, (*page, *index));
    }
    view.document_changed(ctx, info);
    if let Some(waiting) = waiting {
        view.session.forms.unbaked = waiting;
    }
    if let Some(unbaked) = form_unbaked {
        view.session.forms.unbaked.extend(unbaked);
    }
}

/// A comment or content edit changes one page, `page`: keep every other raster. Opening, closing
/// or moving a pop-up changes none: the window is drawn over the page, and a /Popup annotation
/// paints nothing in the raster (ISO 32000-2 §12.5.6.14).
fn one_page_changed(
    view: &mut crate::DocView,
    edit: &Edit,
    page: usize,
    annots_before: &[pdfcraft_render::Annotation],
    info: &pdfcraft_render::DocInfo,
) {
    if !matches!(edit, Edit::SetAnnotationPopup { .. }) {
        view.page_changed(page);
    }
    if let Edit::DeleteAnnotation { page, index } = edit {
        // Remap surviving comments before generic slot pruning loses their state.
        view.session.comments.annotation_deleted(annots_before, info, (*page, *index));
    } else {
        view.session.comments.document_changed(info);
    }
}

/// `frame_overlays` can group the directly queued placement with a pop-up's edit. Inspect
/// those direct batch members too, without recursively walking arbitrary edit trees.
fn places_fill_text(edit: &Edit, draft: &crate::fill_sign::TypeBox) -> bool {
    let edits = match edit {
        Edit::Batch { edits, .. } => edits.as_slice(),
        _ => std::slice::from_ref(edit),
    };
    edits.iter().any(|edit| {
        matches!(edit, Edit::AddAnnotation(a)
            if a.page == draft.page && a.contents == draft.text && matches!(a.shape, pdfcraft_engine::Shape::Typewriter { .. }))
    })
}

fn comment_page(edit: &Edit) -> Option<usize> {
    match edit {
        Edit::AddAnnotation(a) => Some(a.page),
        Edit::DeleteAnnotation { page, .. }
        | Edit::SetAnnotationContents { page, .. }
        | Edit::ReplyToAnnotation { page, .. }
        | Edit::SetAnnotationStatus { page, .. }
        | Edit::MoveAnnotation { page, .. }
        | Edit::ReshapeAnnotation { page, .. }
        | Edit::SetAnnotationPopup { page, .. }
        | Edit::SetMarkupRange { page, .. }
        | Edit::ResizeAnnotation { page, .. }
        | Edit::StyleAnnotation { page, .. }
        | Edit::FillAnnotation { page, .. }
        | Edit::PartOpacity { page, .. }
        | Edit::FontSizeAnnotation { page, .. }
        | Edit::BorderColorAnnotation { page, .. }
        | Edit::BorderShapeAnnotation { page, .. }
        | Edit::SetAnnotationInfo { page, .. } => Some(*page),
        _ => None,
    }
}

/// The pages of a batch that only adds annotations (markup on a text selection across pages),
/// each of which changes only its own page; `None` for anything else.
fn annotated_pages(edit: &Edit) -> Option<Vec<usize>> {
    let Edit::Batch { edits, .. } = edit else { return None };
    let pages: Vec<usize> = edits
        .iter()
        .map(|e| match e {
            Edit::AddAnnotation(a) => Some(a.page),
            _ => None,
        })
        .collect::<Option<_>>()?;
    (!pages.is_empty()).then_some(pages)
}

/// Whether `edit` is a form-related modification.
fn is_form_edit(edit: &Edit) -> bool {
    matches!(
        edit,
        Edit::SetFieldValue { .. }
            | Edit::ResetForm { .. }
            | Edit::AddField { .. }
            | Edit::DeleteField { .. }
            | Edit::DeleteWidget { .. }
            | Edit::DuplicateField { .. }
            | Edit::CopyField { .. }
            | Edit::PasteField { .. }
            | Edit::SetFieldProps { .. }
            | Edit::SetFieldImage { .. }
            | Edit::SetFieldImageTarget { .. }
            | Edit::SetFieldScript { .. }
            | Edit::SetCalculationOrder { .. }
            | Edit::ApplyScriptChanges { .. }
    )
}

impl PdfCraftApp {
    /// Carry out a Bookmarks-panel action as an undoable edit.
    pub fn bookmark_action(&mut self, ctx: &egui::Context, action: crate::panels::BmAction) {
        use crate::panels::BmAction as A;
        let Some((i, id)) = self.active_ids() else { return };
        let current = self.views[i].current();
        let parent_of = |p: &[usize]| p[..p.len() - 1].to_vec();
        let refresh_open = matches!(action, A::FromStructure | A::Indent(_));
        let indent_parent = match &action {
            A::Indent(path) if !path.is_empty() => {
                let mut to_parent = parent_of(path);
                to_parent.push(path[path.len() - 1].saturating_sub(1));
                Some(to_parent)
            }
            _ => None,
        };
        let edit = match action {
            A::New => {
                let n = self.session.get(id).map_or(0, |d| d.info.outline.len());
                // Where the reader is: the selection's corner, else the top of the window.
                let (page, [left, top]) =
                    self.session.get(id).and_then(|d| self.views.get(i)?.bookmark_position(&d.info)).unwrap_or((current, [None, None]));
                let (left, top) = (left.map(f64::from), top.map(f64::from));
                self.apply_edit(ctx, Edit::AddBookmark { parent: vec![], index: n, title: "Untitled".into(), page, left, top });
                // Like Acrobat: the new bookmark starts in rename mode.
                crate::panels::bookmarks::start_rename(ctx, id, &[n]);
                self.set_right(Some(crate::RightPanel::Bookmarks));
                return;
            }
            A::StartRename(path) => {
                crate::panels::bookmarks::start_rename(ctx, id, &path);
                return;
            }
            A::Rename(path, title) => Edit::RenameBookmark { path, title },
            A::SetToCurrentPage(path) => Edit::SetBookmarkPage { path, page: current },
            A::SetStyle(path, bold, italic) => Edit::SetBookmarkStyle { path, bold, italic },
            A::SetColor(path, color) => Edit::SetBookmarkColor { path, color: Some(color) },
            A::Delete(path) => Edit::DeleteBookmark { path },
            A::MoveUp(path) => {
                let at = path[path.len() - 1].saturating_sub(1);
                Edit::MoveBookmark { to_parent: parent_of(&path), from: path, index: at }
            }
            A::MoveDown(path) => {
                let at = path[path.len() - 1] + 1;
                Edit::MoveBookmark { to_parent: parent_of(&path), from: path, index: at }
            }
            A::Indent(path) => {
                let mut to_parent = parent_of(&path);
                to_parent.push(path[path.len() - 1].saturating_sub(1));
                Edit::MoveBookmark { from: path, to_parent, index: usize::MAX }
            }
            A::Outdent(path) => {
                let parent = parent_of(&path);
                let grand = parent_of(&parent);
                let at = parent[parent.len() - 1] + 1;
                Edit::MoveBookmark { from: path, to_parent: grand, index: at }
            }
            A::Copy(path) => {
                self.copy_bookmark(id, &path);
                return;
            }
            A::Cut(path) => match self.copy_bookmark(id, &path) {
                Some(false) => Edit::DeleteBookmark { path },
                // Paste could not bring back what the copy left out, so the bookmarks stay.
                Some(true) => {
                    self.notify_tr("Bookmarks nested too deep to list could not be copied, so nothing was cut.");
                    return;
                }
                None => return,
            },
            A::Paste { parent, index } => {
                self.paste_bookmarks(ctx, id, parent, index);
                return;
            }
            A::FromStructure => {
                self.set_right(Some(crate::RightPanel::Bookmarks));
                Edit::BookmarksFromStructure
            }
            // A dialog chooses the styles; it makes the edit.
            A::FromTextStyles => {
                self.open_text_style_bookmarks(ctx, id);
                return;
            }
        };
        if self.apply_edit(ctx, edit) && refresh_open {
            if let Some(parent) = indent_parent {
                if let Some(view) = self.views.get_mut(i) {
                    view.bookmarks_open.set(&parent, true);
                }
            } else if let (Some(doc), Some(view)) = (self.session.get(id), self.views.get_mut(i)) {
                view.bookmarks_open = crate::panels::bookmarks::opened_as_filed(&doc.info.outline);
            }
        }
    }
}

impl PdfCraftApp {
    /// Put the bookmark at `path` and its subtree on the bookmark clipboard. `Some(true)` when
    /// bookmarks nested too deep to list were left out; `None` if it could not be read (the reason
    /// is shown).
    fn copy_bookmark(&mut self, id: pdfcraft_engine::DocId, path: &[usize]) -> Option<bool> {
        match self.session.outline_tree(id, path) {
            Some(Ok(tree)) => {
                if tree.truncated {
                    self.notify_tr("Bookmarks nested too deep to list were left out of the copy.");
                }
                self.bookmark_clipboard = Some(tree.nodes);
                Some(tree.truncated)
            }
            Some(Err(e)) => {
                self.notify_error(e);
                None
            }
            None => None,
        }
    }

    /// Paste the bookmark clipboard as one undoable edit. Bookmarks whose page this document lacks
    /// arrive without a destination, and the toast says how many.
    fn paste_bookmarks(&mut self, ctx: &egui::Context, id: pdfcraft_engine::DocId, parent: Vec<usize>, index: usize) {
        let Some(bookmarks) = self.bookmark_clipboard.clone() else { return };
        let pages = self.session.get(id).map_or(0, |d| d.info.pages.len());
        let unmapped = pdfcraft_engine::outline_unmapped(&bookmarks, pages).len();
        if self.apply_edit(ctx, Edit::ImportBookmarks { parent, index, bookmarks, replace: false }) && unmapped > 0 {
            let n = u64::try_from(unmapped).unwrap_or(u64::MAX);
            self.notify(crate::i18n::trn(
                crate::i18n::current(),
                n,
                "{n} pasted bookmark points past the last page of this document and has no destination.",
                "{n} pasted bookmarks point past the last page of this document and have no destination.",
            ));
        }
    }
}

/// The open box's own Undo or Redo, as its keys do it: the box's text, selection and line
/// alignments one step back (or forward) in its typing history. False when the history has no
/// such step, and then nothing changes.
fn step_typing(
    history: &mut crate::edit_text_ui::TypingHistory,
    text: &mut String,
    selection: &mut Option<craft::text::ui::editor::TextSelection>,
    aligns: &mut Vec<Option<pdfcraft_engine::TextAlign>>,
    step: Step,
) -> bool {
    let mut now = crate::edit_text_ui::Typed::of(std::mem::take(text), selection.take(), std::mem::take(aligns));
    let stepped = history.step(&mut now, step);
    *text = now.text;
    // A restored byte range belonged to the old text; the editor will place a fresh caret.
    *selection = if stepped { None } else { now.selection };
    *aligns = now.aligns;
    stepped
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod fill_text_placement_tests {
    use super::*;

    #[test]
    fn a_batched_fill_text_placement_finishes_the_draft_once() {
        let ctx = egui::Context::default();
        let mut app = PdfCraftApp::new(&ctx);
        app.open_bytes(&ctx, "form.pdf", None, include_bytes!("../tests/data/form.pdf").to_vec()).unwrap();
        let draft = crate::fill_sign::TypeBox {
            page: 0,
            at: [30.0, 100.0],
            text: "Retried text".into(),
            size: 10.0,
            color: [0.0; 3],
            border: crate::fill_sign::TextBorder::NONE,
            focus: false,
        };
        let placement = crate::fill_sign::typed(0, draft.at, &draft.text, draft.size, 0, "test");
        let view = &mut app.views[0];
        view.session.fill_text = Some(draft);
        view.session.fill_text_placement = Some(crate::fill_sign::TextPlacement { next: None });
        view.session.pending_edit = Some(Edit::Batch { label: "Place text".into(), edits: vec![placement] });
        assert!(app.apply_queued_edit(&ctx, 0).0);
        assert!(app.views[0].session.fill_text.is_none());
        assert!(app.apply_queued_edit(&ctx, 0).0);
        let doc = app.session.get(app.views[0].id).unwrap();
        assert_eq!(doc.info.annotations.iter().filter(|a| a.contents.as_deref() == Some("Retried text")).count(), 1);
    }
}

#[cfg(test)]
mod revert_draft_tests {
    use super::*;
    use crate::forms_ui::Focus;
    use pdfcraft_engine::FieldValue;

    /// An open editor on the first widget of the field "name", holding `text` as typed.
    fn focus(text: &str) -> Focus {
        Focus {
            name: "name".into(),
            obj: None,
            widget: 0,
            text: text.into(),
            picked: Vec::new(),
            // PLAN: assumed forms-w7's new fields `selection: TextSelection` (with `Default`), `list_open`, `calendar_open` (pdf-forms-w7 sheet :14)
            selection: Default::default(),
            list_open: false,
            calendar_open: false,
        }
    }

    fn app() -> PdfCraftApp {
        let mut app = PdfCraftApp::for_unit_tests();
        app.open_bytes(&egui::Context::default(), "source.pdf", None, include_bytes!("../tests/data/form.pdf").to_vec()).unwrap();
        app
    }

    /// `app` in a window, so its dialogs are drawn and answered by their buttons.
    fn shown(app: PdfCraftApp) -> egui_kittest::Harness<'static, PdfCraftApp> {
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
            crate::PdfCraftApp::install_runtime(&cc.egui_ctx);
            app
        });
        h.run_steps(2);
        h
    }

    /// Presses the button called `label` of the dialog on top (the last such node drawn: the
    /// toolbar may have one of the same name), then lets the app take the answer.
    fn press(h: &mut egui_kittest::Harness<'static, PdfCraftApp>, label: &str) {
        use egui_kittest::kittest::Queryable;
        h.get_all_by_label(label).last().unwrap_or_else(|| panic!("no {label:?} button on screen")).click();
        h.run_steps(3);
    }

    /// The text of the notices posted since the last call.
    fn posted(app: &mut PdfCraftApp) -> String {
        crate::notices::texts(app, &egui::Context::default()).join("; ")
    }

    fn queue_draft(app: &mut PdfCraftApp, index: usize, text: &str) {
        app.views[index].session.forms.focus = Some(focus(text));
        let form = app.session.get(app.views[index].id).unwrap().form.clone();
        crate::forms_ui::commit(&mut app.views[index].session, &form);
        assert!(app.views[index].session.forms.committed.is_some() && app.views[index].session.pending_edit.is_some());
    }

    fn value_of(app: &PdfCraftApp, name: &str) -> Vec<String> {
        app.session.get(app.views[0].id).unwrap().form.iter().find(|f| f.name == name).unwrap().value.clone()
    }

    /// The typing of "name" committed as its page scrolled away, and the edit the same pass queued.
    fn scroll_commit_and_edit(app: &mut PdfCraftApp, text: &str) {
        app.views[0].session.forms.focus = Some(focus(text));
        let form = app.session.get(app.views[0].id).unwrap().form.clone();
        crate::forms_ui::commit_off_screen(&mut app.views[0].session, &form);
        assert!(app.views[0].session.forms.scroll_commit.is_some() && app.views[0].session.pending_edit.is_none());
        app.views[0].session.pending_edit = Some(Edit::SetFieldValue { name: "city".into(), value: FieldValue::Text("Oslo".into()) });
    }

    /// The scrolled-away field's text and the pass's own edit both land, each as an undo step of its own.
    #[test]
    fn a_scroll_commit_and_the_passes_edit_land_as_separate_steps() {
        let mut app = app();
        let ctx = egui::Context::default();
        scroll_commit_and_edit(&mut app, "Typed");
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, false));
        assert_eq!(value_of(&app, "name"), ["Typed"]);
        assert_eq!(value_of(&app, "city"), ["Oslo"]);
        app.undo(&ctx);
        assert!(value_of(&app, "city").is_empty(), "the pass's edit is the last step");
        assert_eq!(value_of(&app, "name"), ["Typed"], "the field's commit, applied first, is a step of its own");
        app.undo(&ctx);
        assert!(value_of(&app, "name").is_empty());
    }

    /// A widget opened before the scroll commit applies starts with the old value.
    #[test]
    fn a_scroll_commit_refreshes_an_untouched_editor_without_overwriting_new_typing() {
        let ctx = egui::Context::default();
        for (new_draft, expected) in [("", "Typed"), ("New typing", "New typing")] {
            let mut app = app();
            scroll_commit_and_edit(&mut app, "Typed");
            app.views[0].session.forms.focus = Some(focus(new_draft));
            assert!(app.process_pending_edits(&ctx));
            assert_eq!(app.views[0].session.forms.focus.as_ref().unwrap().text, expected);
            assert!(app.commit_form_typing(&ctx));
            assert_eq!(value_of(&app, "name"), [expected]);
        }
    }

    #[test]
    fn a_scroll_commit_refreshes_an_untouched_editor_in_the_other_pane() {
        let ctx = egui::Context::default();
        for (draft, expected) in [("", "Typed"), ("New typing", "New typing")] {
            let mut app = app();
            let id = app.views[0].id;
            app.split_tab(&ctx, 0, false);
            let other = app.views.iter().position(|v| v.place() == crate::panes::Place::Second).unwrap();
            let main = 1 - other;
            app.active = Some(main);
            app.views[main].session.forms.focus = Some(focus(draft));
            app.views[other].session.forms.focus = Some(focus("Typed"));
            let form = app.session.get(id).unwrap().form.clone();
            crate::forms_ui::commit_off_screen(&mut app.views[other].session, &form);
            assert!(app.process_pending_edits(&ctx));
            assert_eq!(app.views[main].session.forms.focus.as_ref().unwrap().text, expected);
            assert!(app.commit_typing_in(&ctx, id));
            assert_eq!(value_of(&app, "name"), [expected]);
        }
    }

    #[test]
    fn a_split_scroll_commit_does_not_apply_a_stale_positional_edit() {
        let ctx = egui::Context::default();
        let mut app = app();
        let id = app.views[0].id;
        app.split_tab(&ctx, 0, false);
        let other = app.views.iter().position(|v| v.place() == crate::panes::Place::Second).unwrap();
        let main = 1 - other;
        app.active = Some(main);
        app.views[main].session.pending_edit = Some(Edit::RotatePages { pages: vec![0], degrees: 90 });
        let forms = &mut app.views[other].session.forms;
        forms.focus = Some(focus("Typed"));
        let form = app.session.get(id).unwrap().form.clone();
        crate::forms_ui::commit_off_screen(&mut app.views[other].session, &form);

        assert!(!app.process_pending_edits(&ctx));
        assert_eq!(value_of(&app, "name"), ["Typed"]);
        assert_eq!(app.session.get(id).unwrap().info.pages[0].rotation, 0);
        assert!(posted(&mut app).contains("The document changed before this edit could be applied"));
        app.undo(&ctx);
        assert!(value_of(&app, "name").is_empty());
        app.views[main].session.pending_edit = Some(Edit::RotatePages { pages: vec![0], degrees: 90 });
        assert!(app.process_pending_edits(&ctx));
        assert_eq!(app.session.get(id).unwrap().info.pages[0].rotation, 90);
    }

    /// A Note composer posted on page 2 comes back on that page once a page before it is deleted, and
    /// is dropped when its own page is the one deleted.
    #[test]
    fn a_stale_split_edit_restores_a_posted_composer_on_its_own_page() {
        let ctx = egui::Context::default();
        for (deleted, expected) in [(0, Some(0)), (1, None)] {
            let mut app = PdfCraftApp::for_unit_tests();
            let bytes = app.session.create_blank(300.0, 500.0, 2).unwrap();
            app.open_bytes(&ctx, "two.pdf", None, (*bytes).clone()).unwrap();
            let id = app.views[0].id;
            let page_object = app.session.get(id).unwrap().page_objects().and_then(|objects| objects.get(1).copied());
            assert!(page_object.is_some());
            let composer =
                crate::comments::Composer { page: 1, at: [10.0, 10.0], kind: crate::comments::ComposerKind::Note, text: "kept".into(), focus: true };
            app.views[0].session.applied_composer = Some(crate::comments::PostedComposer { composer, replace: None, page_object, annotation: None });
            let before = app.session.get(id).unwrap().edit_generation();
            app.session.apply(id, Edit::DeletePages { pages: vec![deleted] }).unwrap();
            assert!(app.discard_stale_split_edit(0, Some(before), None, None));
            let restored = app.views[0].session.comments.composer.as_ref().map(|c| (c.page, c.text.clone()));
            assert_eq!(restored, expected.map(|page| (page, "kept".to_string())));
        }
    }

    /// An existing comment's Post comes back with its text once the other pane has moved the comment's
    /// `/Annots` position or its page, pointing at the same annotation; it is dropped when the comment
    /// itself is deleted.
    #[test]
    fn a_stale_split_edit_restores_an_edited_comment_by_its_object() {
        let ctx = egui::Context::default();
        // The other pane deletes a page before it, the other comment, or the edited comment.
        for (case, expected) in [(0, Some(0)), (1, Some(1)), (2, None)] {
            let mut app = PdfCraftApp::for_unit_tests();
            let bytes = app.session.create_blank(300.0, 500.0, 2).unwrap();
            app.open_bytes(&ctx, "two.pdf", None, (*bytes).clone()).unwrap();
            let id = app.views[0].id;
            for at in [[10.0, 10.0], [100.0, 100.0]] {
                let note = pdfcraft_engine::NewAnnotation {
                    page: 1,
                    shape: pdfcraft_engine::Shape::Note { at, icon: pdfcraft_engine::NoteIcon::Comment },
                    style: Default::default(),
                    contents: format!("{at:?}"),
                    author: String::new(),
                };
                app.session.apply(id, Edit::AddAnnotation(note)).unwrap();
            }
            let doc = app.session.get(id).unwrap();
            let listed: Vec<_> = doc.info.annotations.iter().filter(|a| a.page == 1).map(|a| (a.index, a.contents.clone())).collect();
            assert!(listed.len() >= 2, "two notes on the page: {listed:?}");
            // The comment being edited is the second one listed.
            let (edited, edited_text) = listed[1].clone();
            let other = listed[0].0;
            let edit = match case {
                0 => Edit::DeletePages { pages: vec![0] },
                1 => Edit::DeleteAnnotation { page: 1, index: other },
                _ => Edit::DeleteAnnotation { page: 1, index: edited },
            };
            let page_object = doc.page_objects().and_then(|objects| objects.get(1).copied());
            let annotation = doc.annotation_object(1, edited);
            assert!(page_object.is_some() && annotation.is_some());
            let composer = crate::comments::Composer {
                page: 1,
                at: [10.0, 10.0],
                kind: crate::comments::ComposerKind::Edit(edited),
                text: "new text".into(),
                focus: true,
            };
            app.views[0].session.applied_composer = Some(crate::comments::PostedComposer { composer, replace: None, page_object, annotation });
            let before = app.session.get(id).unwrap().edit_generation();
            app.session.apply(id, edit).unwrap();
            assert!(app.discard_stale_split_edit(0, Some(before), None, None));
            let doc = app.session.get(id).unwrap();
            let restored = app.views[0].session.comments.composer.as_ref().map(|c| {
                let crate::comments::ComposerKind::Edit(index) = c.kind else { panic!("an Edit composer") };
                let still = doc.info.annotations.iter().find(|a| a.page == c.page && a.index == index).and_then(|a| a.contents.clone());
                (c.page, c.text.clone(), still)
            });
            assert_eq!(restored, expected.map(|page| (page, "new text".to_string(), edited_text)));
        }
    }

    #[test]
    fn a_stale_split_edit_restores_a_text_draft_on_its_own_page() {
        use crate::content_ui::{TextDraft, default_style};
        let ctx = egui::Context::default();
        // Moving page 1 to the front, or deleting page 0, shifts the draft's page to index 0;
        // deleting the draft's own page drops it.
        let cases = [
            (Edit::MovePages { pages: vec![1], to: 0 }, Some(0)),
            (Edit::DeletePages { pages: vec![0] }, Some(0)),
            (Edit::DeletePages { pages: vec![1] }, None),
        ];
        for (edit, expected) in cases {
            let mut app = PdfCraftApp::for_unit_tests();
            let bytes = app.session.create_blank(300.0, 500.0, 2).unwrap();
            app.open_bytes(&ctx, "two.pdf", None, (*bytes).clone()).unwrap();
            let id = app.views[0].id;
            let page_object = app.session.get(id).unwrap().page_objects().and_then(|objects| objects.get(1).copied());
            assert!(page_object.is_some());
            let mut draft = TextDraft::new(1, None, [0.0; 4], "kept".into(), default_style());
            draft.focus = true;
            app.views[0].session.applied_draft = Some((draft, None, None, page_object));
            app.views[0].session.pending_edit = Some(Edit::DeleteContent { page: 1, index: 0 });
            let before = app.session.get(id).unwrap().edit_generation();
            app.session.apply(id, edit).unwrap();
            assert!(app.discard_stale_split_edit(0, Some(before), None, None));
            let restored = app.views[0].session.content.draft.as_ref().map(|d| (d.page, d.text.clone()));
            assert_eq!(restored, expected.map(|page| (page, "kept".to_string())));
        }
    }

    #[test]
    fn a_stale_split_batch_reopens_the_field_draft_without_toggling() {
        let ctx = egui::Context::default();
        let mut app = app();
        let id = app.views[0].id;
        app.split_tab(&ctx, 0, false);
        let other = app.views.iter().position(|v| v.place() == crate::panes::Place::Second).unwrap();
        let main = 1 - other;
        app.active = Some(main);
        queue_draft(&mut app, main, "Keep my typing");
        let typed = app.views[main].session.pending_edit.take().unwrap();
        app.views[main].session.pending_edit = Some(Edit::Batch {
            label: "Edit field".into(),
            edits: vec![typed, Edit::SetFieldValue { name: "city".into(), value: FieldValue::Text("Changed by batch".into()) }],
        });
        app.views[other].session.forms.focus = Some(focus("Other pane"));
        let form = app.session.get(id).unwrap().form.clone();
        crate::forms_ui::commit_off_screen(&mut app.views[other].session, &form);

        assert!(!app.process_pending_edits(&ctx));
        assert_eq!(value_of(&app, "name"), ["Other pane"]);
        assert!(value_of(&app, "city").is_empty());
        assert_eq!(app.views[main].session.forms.focus.as_ref().unwrap().text, "Keep my typing");
        assert!(app.views[main].session.forms.refused_off_screen.is_none());
        let form = app.session.get(id).unwrap().form.clone();
        crate::forms_ui::commit_off_screen(&mut app.views[main].session, &form);
        assert!(app.process_pending_edits(&ctx));
        assert_eq!(value_of(&app, "name"), ["Keep my typing"]);
    }

    #[test]
    fn dropping_a_split_draft_cannot_write_to_its_deleted_fields_twin() {
        let mut app = PdfCraftApp::for_unit_tests();
        let ctx = egui::Context::default();
        app.open_bytes(&ctx, "twins.pdf", None, twins_pdf()).unwrap();
        app.try_apply_edit(&ctx, Edit::DeleteWidget { name: "dup".into(), widget: 0 }).unwrap();
        let id = app.views[0].id;
        let form = app.session.get(id).unwrap().form.clone();
        assert_eq!(form[0].widgets.len(), 1);
        app.split_tab(&ctx, 0, false);
        let other = app.views.iter().position(|v| v.place() == crate::panes::Place::Second).unwrap();
        let main = 1 - other;
        app.active = Some(main);
        app.views[main].session.forms.focus = Some(Focus { name: "dup".into(), obj: Some(form[0].obj), ..focus("Do not put this on B") });
        crate::forms_ui::commit_off_screen(&mut app.views[main].session, &form);
        app.views[main].session.pending_edit = Some(Edit::RotatePages { pages: vec![0], degrees: 90 });
        app.views[other].session.forms.focus = Some(Focus { name: "dup".into(), obj: Some(form[1].obj), ..focus("02/03/2026") });
        crate::forms_ui::commit_off_screen(&mut app.views[other].session, &form);
        app.views[other].session.pending_edit = Some(Edit::DeleteWidget { name: "dup".into(), widget: 0 });

        assert!(!app.process_pending_edits(&ctx));
        let form = &app.session.get(id).unwrap().form;
        assert_eq!(form.len(), 1);
        assert_eq!(form[0].value, ["02/03/2026"]);
    }

    #[test]
    fn a_split_scroll_draft_survives_xfa_relayout_and_unrelated_row_removal() {
        let ctx = egui::Context::default();
        for remove in [false, true] {
            let mut app = PdfCraftApp::for_unit_tests();
            let action = if remove { "table._row.removeInstance(0);" } else { "details.presence = 'visible';" };
            let event =
                format!(r#"</validate><event activity="change"><script contentType="application/x-javascript">{action}</script></event></field>"#);
            let xml = pdfcraft_xfa::fixtures::scripted_template().replacen("</validate></field>", &event, 1);
            app.open_bytes(&ctx, "rows.pdf", None, pdfcraft_xfa::fixtures::shell(&xml)).unwrap();
            let id = app.views[0].id;
            if remove {
                app.session.run_javascript(id, "", Some("addRow")).unwrap();
            }

            app.split_tab(&ctx, 0, false);
            let other = app.views.iter().position(|v| v.place() == crate::panes::Place::Second).unwrap();
            let main = 1 - other;
            app.active = Some(main);
            let doc = app.session.get(id).unwrap();
            let epoch = doc.xfa_removal_epoch();
            let form = doc.form.clone();
            for (pane, name, text) in [(main, "price", "7"), (other, "qty", "3")] {
                let field = form.iter().find(|f| f.name == name).unwrap();
                app.views[pane].session.forms.focus = Some(Focus { name: field.name.clone(), obj: Some(field.obj), ..focus(text) });
                crate::forms_ui::commit_off_screen(&mut app.views[pane].session, &form);
                assert!(app.views[pane].session.forms.scroll_commit.is_some());
            }

            assert!(app.process_pending_edits(&ctx));
            let doc = app.session.get(id).unwrap();
            assert_eq!(doc.xfa_removal_epoch() != epoch, remove);
            if !remove {
                assert!(doc.form.iter().any(|field| field.name == "note" && field.widgets.iter().any(|widget| !widget.hidden)));
            }
            assert_eq!(value_of(&app, "price"), ["7"]);
        }
    }

    /// A one-page XFA form in two panes, with `lines` lines of text queued in the pane not in use.
    /// 60 lines lay it out on two pages; a few fit on the first.
    fn growing_form(ctx: &egui::Context, lines: usize) -> (PdfCraftApp, pdfcraft_engine::DocId) {
        let mut app = PdfCraftApp::for_unit_tests();
        app.set_option(ctx, "language", "en").unwrap();
        let notes = r#"<field name="notes" w="7.5in" minH="0.5in"><ui><textEdit multiLine="1"/></ui></field>"#;
        let xml = pdfcraft_xfa::fixtures::presence_growth_template(false, notes, "", "");
        app.open_bytes(ctx, "grows.pdf", None, pdfcraft_xfa::fixtures::shell(&xml)).unwrap();
        let id = app.views[0].id;
        app.split_tab(ctx, 0, false);
        let other = app.views.iter().position(|v| v.place() == crate::panes::Place::Second).unwrap();
        app.active = Some(1 - other);
        let text: String = (1..=lines).map(|i| format!("line {i}\n")).collect();
        app.views[other].session.pending_edit = Some(Edit::SetFieldValue { name: "notes".into(), value: FieldValue::Text(text) });
        app.print_draft.printer = Some("Office".into());
        app.spooler = Some(std::sync::Arc::new(|_, _| Ok(String::new())));
        assert_eq!(app.page_count(id), Some(1));
        (app, id)
    }

    /// Typing in another pane that lays the form out on more pages is not printed unseen: the dialog
    /// says so, and prints when asked again.
    #[test]
    fn typing_in_another_pane_that_adds_a_page_is_shown_before_it_prints() {
        let ctx = egui::Context::default();
        let (mut app, id) = growing_form(&ctx, 60);
        let refused = app.print_now(&ctx).err().unwrap();
        assert!(refused.contains("number of pages"), "{refused}");
        assert_eq!(app.page_count(id), Some(2));
        assert!(app.print_now(&ctx).is_ok());
    }

    /// Label printing crops to what's on the page after the typing is in the document, not before.
    #[test]
    fn label_printing_measures_the_page_again_after_committing_typing() {
        let ctx = egui::Context::default();
        let (mut app, id) = growing_form(&ctx, 3);
        app.print_draft.handling = crate::print_ui::Handling::Label;
        app.read_label_crops(id);
        let before = app.print_draft.crops.clone();
        assert!(app.print_now(&ctx).is_ok());
        assert_eq!(app.page_count(id), Some(1));
        assert_ne!(format!("{:?}", app.print_draft.crops), format!("{before:?}"));
    }

    /// An export of chosen pages, and Print area, stop when the typing moves those pages.
    #[test]
    fn chosen_pages_are_not_exported_or_printed_after_the_page_count_changes() {
        let ctx = egui::Context::default();
        let (mut app, id) = growing_form(&ctx, 60);
        app.export_draft.range.scope = craft::pages::PageScope::Current;
        app.start_export(&ctx, crate::export_ui::ExportKind::Text);
        assert_eq!(app.page_count(id), Some(2));
        let said = crate::notices::texts(&mut app, &ctx).join("; ");
        assert!(said.contains("number of pages"), "{said}");
        assert!(!app.picks_pending());

        let (mut app, id) = growing_form(&ctx, 60);
        let active = app.active.unwrap();
        app.views[active].session.area_pick = Some((0, [10.0, 10.0, 50.0, 50.0]));
        let note =
            crate::comments::Composer { page: 0, at: [10.0, 10.0], kind: crate::comments::ComposerKind::Note, text: "draft".into(), focus: true };
        app.views[active].session.comments.composer = Some(note.clone());
        app.open_print_area(&ctx, 0, [10.0, 10.0, 50.0, 50.0]);
        assert_eq!(app.page_count(id), Some(2));
        assert!(!app.dialogs.is_open::<craft::print::ui::HostedPrint>());
        assert_eq!(app.active, Some(active));
        assert_eq!(app.views[active].session.area_pick, None);
        assert_eq!(app.views[active].session.comments.composer, Some(note));
        let said = crate::notices::texts(&mut app, &ctx).join("; ");
        assert!(said.contains("number of pages"), "{said}");
    }

    #[test]
    fn a_queued_list_pick_keeps_the_original_duplicate_occurrence() {
        let option = |value: &str| (value.to_string(), value.to_string());
        let before = [option("x"), option("y"), option("x")];
        let after = [option("x"), option("x"), option("y")];
        assert_eq!(remap_choice_indices(&before, &after, &[2, 1]), Some(vec![1, 2]));
        assert_eq!(remap_choice_indices(&before, &after[..1], &[2]), None);
        assert_eq!(remap_choice_indices(&before, &before, &[2, 1]), Some(vec![2, 1]));
        assert_eq!(remap_choice_indices(&before, &before, &[3]), None);
    }

    #[test]
    fn sequential_scroll_and_pass_edits_run_the_xfa_focus_exit_once() {
        let ctx = egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        let xml = pdfcraft_xfa::fixtures::focus_template();
        app.open_bytes(&ctx, "focus.pdf", None, pdfcraft_xfa::fixtures::shell(&xml)).unwrap();
        let id = app.views[0].id;
        let form = app.session.get(id).unwrap().form.clone();
        let field = form.iter().find(|f| f.name == "probe").unwrap();
        let forms = &mut app.views[0].session.forms;
        forms.focus = Some(Focus { name: field.name.clone(), obj: Some(field.obj), ..focus("typed") });
        forms.focused = Some((field.name.clone(), Some(field.obj), 0));
        crate::forms_ui::commit_off_screen(&mut app.views[0].session, &form);
        app.views[0].session.pending_edit = Some(Edit::SetFieldValue { name: "hint".into(), value: FieldValue::Text("separate edit".into()) });
        assert!(app.process_pending_edits(&ctx));
        assert_eq!(value_of(&app, "hint"), ["separate edit"]);
        assert_eq!(value_of(&app, "exits"), ["1"]);
    }

    #[test]
    fn a_pass_first_batch_keeps_its_xfa_focus_exit_through_the_scroll_commit() {
        let ctx = egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        let xml = pdfcraft_xfa::fixtures::focus_template();
        app.open_bytes(&ctx, "focus.pdf", None, pdfcraft_xfa::fixtures::shell(&xml)).unwrap();
        let id = app.views[0].id;
        let form = app.session.get(id).unwrap().form.clone();
        let probe = form.iter().find(|f| f.name == "probe").unwrap();
        let hint = form.iter().find(|f| f.name == "hint").unwrap();
        let forms = &mut app.views[0].session.forms;
        forms.focus = Some(Focus { name: hint.name.clone(), obj: Some(hint.obj), ..focus("scrolled") });
        forms.focused = Some((probe.name.clone(), Some(probe.obj), 0));
        crate::forms_ui::commit_off_screen(&mut app.views[0].session, &form);
        app.views[0].session.pending_edit = Some(Edit::Batch {
            label: "Edit field".into(),
            edits: vec![Edit::SetFieldValue { name: probe.name.clone(), value: FieldValue::Text("pass".into()) }],
        });
        assert!(app.process_pending_edits(&ctx));
        assert_eq!(value_of(&app, "hint"), ["scrolled"]);
        assert_eq!(value_of(&app, "exits"), ["1"]);
    }

    #[test]
    fn a_scroll_draft_does_not_follow_a_removed_xfa_instances_path() {
        let ctx = egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        let xml = pdfcraft_xfa::fixtures::scripted_template()
            .replace("if (table._row.count > 1) { table._row.removeInstance(table._row.count - 1); }", "table._row.removeInstance(0);");
        app.open_bytes(&ctx, "rows.pdf", None, pdfcraft_xfa::fixtures::shell(&xml)).unwrap();
        let id = app.views[0].id;
        app.session.run_javascript(id, "", Some("addRow")).unwrap();
        let som = "form[0].page1[0].table[0].row[0].amount[0]";
        let doc = app.session.get(id).unwrap();
        let (name, object) = doc.xfa_field_objects().remove(som).unwrap();
        let form = doc.form.clone();
        app.views[0].session.forms.focus = Some(Focus { name, obj: Some(object), ..focus("123") });
        crate::forms_ui::commit_off_screen(&mut app.views[0].session, &form);
        assert!(app.views[0].session.forms.scroll_commit.is_some());

        app.views[0].session.pending_edit = Some(Edit::XfaEvent { som: "form[0].page1[0].removeRow[0]".into(), activity: "click".into() });
        assert!(app.process_pending_edits(&ctx));
        let doc = app.session.get(id).unwrap();
        let (_, survivor) = doc.xfa_field_objects().remove(som).expect("the surviving row inherited the removed row's path");
        let field = doc.form.iter().find(|field| field.obj == survivor).unwrap();
        assert!(field.value.iter().all(|value| value != "123"), "the surviving row did not receive the removed row's draft");
        assert!(app.views[0].session.forms.scroll_commit.is_none());
    }

    #[test]
    fn a_partial_reset_refreshes_an_untouched_calculated_editor() {
        let ctx = egui::Context::default();
        for (draft, expected) in [("99", "7"), ("New typing", "New typing")] {
            let mut app = app();
            assert!(app.apply_edit(
                &ctx,
                Edit::SetFieldProps {
                    name: "city".into(),
                    props: Box::new(pdfcraft_engine::FieldProps { default_value: Some(Some("7".into())), ..Default::default() }),
                },
            ));
            assert!(app.apply_edit(&ctx, Edit::SetFieldValue { name: "city".into(), value: FieldValue::Text("99".into()) }));
            assert!(app.apply_edit(
                &ctx,
                Edit::SetFieldScript { name: "name".into(), event: "calculate".into(), script: Some("event.value = getField('city').value;".into()) },
            ));
            app.session.set_javascript(true);
            let id = app.views[0].id;
            app.session.run_javascript(id, "calculateNow();", None).unwrap();
            assert_eq!(value_of(&app, "name"), ["99"]);
            app.views[0].session.forms.focus = Some(Focus { picked: vec!["99".into()], ..focus(draft) });
            app.views[0].session.pending_edit = Some(Edit::ResetForm { names: Some(vec!["city".into()]) });
            assert!(app.process_pending_edits(&ctx));
            assert_eq!(value_of(&app, "name"), ["7"]);
            assert_eq!(app.views[0].session.forms.focus.as_ref().unwrap().text, expected);
        }
    }

    #[test]
    fn changing_a_combo_label_refreshes_the_draft_without_replacing_its_export_value() {
        let mut app = app();
        let ctx = egui::Context::default();
        assert!(app.apply_edit(
            &ctx,
            Edit::AddField {
                page: 0,
                rect: [20.0, 50.0, 200.0, 100.0],
                kind: pdfcraft_engine::NewField::Combo { options: vec!["Oslo".into()], editable: true },
                name: Some("place".into()),
            }
        ));
        assert!(app.apply_edit(&ctx, Edit::SetFieldValue { name: "place".into(), value: FieldValue::Choice(vec!["Oslo".into()]) }));
        assert!(app.apply_edit(
            &ctx,
            Edit::SetFieldScript {
                name: "name".into(),
                event: "validate".into(),
                script: Some("getField('place').setItems([['Oslo, Norway', 'Oslo']]);".into()),
            }
        ));
        app.session.set_javascript(true);
        scroll_commit_and_edit(&mut app, "Queued");
        app.views[0].session.forms.focus = Some(Focus { name: "place".into(), picked: vec!["Oslo".into()], ..focus("Oslo") });
        assert!(app.process_pending_edits(&ctx));
        assert_eq!(app.views[0].session.forms.focus.as_ref().unwrap().text, "Oslo, Norway");
        assert!(app.commit_form_typing(&ctx));
        assert_eq!(value_of(&app, "place"), ["Oslo"]);
    }

    #[test]
    fn a_scroll_commit_rejected_by_validation_blocks_save_without_reopening() {
        let mut app = app();
        let ctx = egui::Context::default();
        assert!(
            app.apply_edit(&ctx, Edit::SetFieldScript { name: "name".into(), event: "validate".into(), script: Some("event.rc = false;".into()) })
        );
        scroll_commit_and_edit(&mut app, "Rejected");
        app.views[0].pending_action = Some(crate::canvas::ViewAction::Save);
        assert!(!app.process_pending_edits(&ctx));
        assert!(app.typing_refused);
        assert!(!app.modal_open(), "the queued Save did not open the save dialog");
        let view = &app.views[0];
        assert!(view.session.forms.focus.is_none() && view.session.forms.refused_off_screen.is_none());
        assert!(view.session.pending_page.is_none());
        assert!(value_of(&app, "name").is_empty());
        assert_eq!(value_of(&app, "city"), ["Oslo"], "the pass's own edit still landed");
    }

    /// A refused scroll commit reopens the draft, held there, and the pass's edit still lands.
    #[test]
    fn a_refused_scroll_commit_reopens_the_draft_and_keeps_the_passes_edit() {
        let mut app = app();
        let ctx = egui::Context::default();
        assert!(app.apply_edit(
            &ctx,
            Edit::SetFieldProps {
                name: "name".into(),
                props: Box::new(pdfcraft_engine::FieldProps {
                    format: Some(pdfcraft_engine::form_scripts::Format::Date("mm/dd/yyyy".into())),
                    ..Default::default()
                }),
            }
        ));
        scroll_commit_and_edit(&mut app, "12/");
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, true), "the pass's edit landed; the scroll refusal is reported apart");
        let forms = &app.views[0].session.forms;
        assert_eq!(forms.focus.as_ref().map(|f| f.text.as_str()), Some("12/"), "the typing is not lost");
        let obj = forms.focus.as_ref().and_then(|f| f.obj);
        assert!(obj.is_some(), "the draft carries the object the field was found at");
        assert_eq!(forms.refused_off_screen, Some(("name".into(), obj, 0, "12/".into())), "and not committed again");
        assert_eq!(value_of(&app, "city"), ["Oslo"], "the other edit is not lost");
    }

    fn date_format_on_name(app: &mut PdfCraftApp, ctx: &egui::Context) {
        assert!(app.apply_edit(
            ctx,
            Edit::SetFieldProps {
                name: "name".into(),
                props: Box::new(pdfcraft_engine::FieldProps {
                    format: Some(pdfcraft_engine::form_scripts::Format::Date("mm/dd/yyyy".into())),
                    ..Default::default()
                }),
            }
        ));
    }

    /// A press of the same pass that opened another field's editor (a check box, a list, a combo) must not make
    /// the refused scroll draft vanish. If both are refused the scroll draft wins.
    /// Fails on 2231cf94b (the draft was restored only when the focus was empty).
    #[test]
    fn a_refused_scroll_draft_is_kept_when_the_pass_opened_another_field() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        scroll_commit_and_edit(&mut app, "12/");
        let mut other = focus("");
        other.name = "city".into();
        app.views[0].session.forms.focus = Some(other);
        let _ = app.apply_queued_edit(&ctx, 0);
        let f = app.views[0].session.forms.focus.as_ref().map(|f| (f.name.clone(), f.text.clone()));
        assert_eq!(f, Some(("name".to_string(), "12/".to_string())), "the typing is not lost");
        assert_eq!(value_of(&app, "city"), ["Oslo"]);
    }

    /// A refused scroll draft brings its page back, so the notice is next to the field; the pass's own edit
    /// that landed is what the pass reports (the generation bump of a scroll commit is not it).
    #[test]
    fn a_scroll_commit_is_not_taken_for_the_passes_own_edit_landing() {
        let mut app = app();
        let ctx = egui::Context::default();
        scroll_commit_and_edit(&mut app, "Typed");
        // The pass's own edit names a field the document does not have: refused, nothing changed.
        app.views[0].session.pending_edit = Some(Edit::SetFieldValue { name: "nope".into(), value: FieldValue::Text("x".into()) });
        let (_, landed, _) = app.apply_queued_edit(&ctx, 0);
        assert_eq!(value_of(&app, "name"), ["Typed"], "the scroll commit landed");
        assert!(!landed, "but the pass's own edit did not, so a check box's Mouse Up must not run");
    }

    /// Typing discarded on purpose (Form > Clear) takes the queued scroll commit and the refusal hold with it.
    /// Fails on 2231cf94b (only the focus was cleared, so the typing was written back over the reset).
    #[test]
    fn form_clear_discards_a_queued_scroll_commit() {
        let mut app = app();
        let ctx = egui::Context::default();
        app.views[0].session.forms.focus = Some(focus("Typed"));
        let form = app.session.get(app.views[0].id).unwrap().form.clone();
        crate::forms_ui::commit_off_screen(&mut app.views[0].session, &form);
        app.views[0].session.forms.refused_off_screen = Some(("name".into(), None, 0, "Typed".into()));
        assert!(app.views[0].session.forms.scroll_commit.is_some());
        app.execute(&ctx, "form.clear");
        let forms = &app.views[0].session.forms;
        assert!(forms.scroll_commit.is_none() && forms.refused_off_screen.is_none() && forms.focus.is_none());
        let _ = app.apply_queued_edit(&ctx, 0);
        assert!(value_of(&app, "name").is_empty(), "the reset is not overwritten by the old typing");
    }

    #[test]
    fn form_reset_discards_covered_writes_inside_pending_checkbox_batches() {
        let mut app = app();
        let view = &mut app.views[0];
        let id = view.id;
        let set = |name: &str| Edit::SetFieldValue { name: name.into(), value: pdfcraft_engine::FieldValue::Text("typed".into()) };
        view.session.pending_edit = Some(Edit::Batch { label: "Edit field".into(), edits: vec![set("name"), set("covered"), set("other")] });
        view.session.forms.triggers.push((("covered".into(), 1, 0), pdfcraft_engine::FieldTrigger::MouseUp));
        view.session.forms.triggers.push((("other".into(), 2, 0), pdfcraft_engine::FieldTrigger::MouseUp));
        app.discard_form_typing(id, Some(&["name".into(), "covered".into()]));
        let session = &app.views[0].session;
        let Some(Edit::Batch { edits, .. }) = &session.pending_edit else { panic!("unrelated write was discarded") };
        assert!(matches!(edits.as_slice(), [Edit::SetFieldValue { name, .. }] if name == "other"));
        assert!(matches!(session.forms.triggers.as_slice(), [((name, ..), _)] if name == "other"));
    }

    #[test]
    fn form_clear_discards_a_queued_scroll_commit_in_the_other_pane() {
        let mut app = app();
        let ctx = egui::Context::default();
        let id = app.views[0].id;
        app.split_tab(&ctx, 0, false);
        let other = app.views.iter().position(|v| v.place() == crate::panes::Place::Second).unwrap();
        app.active = Some(1 - other);
        app.views[other].session.forms.focus = Some(focus("Unsaved typing"));
        let form = app.session.get(id).unwrap().form.clone();
        crate::forms_ui::commit_off_screen(&mut app.views[other].session, &form);
        assert!(app.views[other].session.forms.scroll_commit.is_some());
        assert!(app.execute(&ctx, "form.clear"));
        assert!(app.process_pending_edits(&ctx));
        assert!(value_of(&app, "name").is_empty());
    }

    #[test]
    fn a_list_pick_keeps_the_option_the_user_saw_before_a_scroll_commit() {
        for (split, save) in [(false, false), (true, false), (true, true)] {
            let mut app = app();
            let ctx = egui::Context::default();
            assert!(app.apply_edit(
                &ctx,
                Edit::AddField {
                    page: 0,
                    rect: [20.0, 50.0, 200.0, 100.0],
                    kind: pdfcraft_engine::NewField::List { options: vec!["Red".into(), "Blue".into()], multi: false },
                    name: Some("colour".into()),
                },
            ));
            assert!(app.apply_edit(
                &ctx,
                Edit::SetFieldScript {
                    name: "name".into(),
                    event: "validate".into(),
                    script: Some("getField('colour').setItems(['Blue', 'Red']);".into()),
                },
            ));
            app.session.set_javascript(true);
            let id = app.views[0].id;
            let (main, other) = if split {
                app.split_tab(&ctx, 0, false);
                let other = app.views.iter().position(|v| v.place() == crate::panes::Place::Second).unwrap();
                if save { (1, 0) } else { (1 - other, other) }
            } else {
                (0, 0)
            };
            app.active = Some(main);
            app.views[other].session.forms.focus = Some(focus("Queued"));
            let form = app.session.get(id).unwrap().form.clone();
            crate::forms_ui::commit_off_screen(&mut app.views[other].session, &form);
            app.views[main].session.pending_edit = Some(Edit::SetFieldValue { name: "colour".into(), value: FieldValue::ChoiceIndices(vec![0]) });
            if save {
                assert!(app.commit_typing_in(&ctx, id));
            } else {
                assert!(app.process_pending_edits(&ctx));
            }
            assert_eq!(value_of(&app, "name"), ["Queued"]);
            assert_eq!(value_of(&app, "colour"), ["Red"], "the clicked option survives the reorder");
            app.active = Some(main);
            app.undo(&ctx);
            assert_eq!(value_of(&app, "name"), ["Queued"], "the earlier typing survives undoing the selection");
        }
    }

    #[test]
    fn a_refused_scroll_draft_is_not_restored_after_the_pass_locks_its_field() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        scroll_commit_and_edit(&mut app, "12/");
        app.views[0].session.pending_edit = Some(Edit::SetFieldProps {
            name: "name".into(),
            props: Box::new(pdfcraft_engine::FieldProps { read_only: Some(true), ..Default::default() }),
        });
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, true));
        let session = &app.views[0].session;
        assert!(session.forms.focus.is_none() && session.forms.refused_off_screen.is_none() && session.pending_page.is_none());
    }

    #[test]
    fn a_refused_scroll_draft_reopens_after_the_pass_renames_its_field() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        scroll_commit_and_edit(&mut app, "12/");
        app.views[0].session.pending_edit = Some(Edit::SetFieldProps {
            name: "name".into(),
            props: Box::new(pdfcraft_engine::FieldProps { name: Some("deadline".into()), ..Default::default() }),
        });
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, true));
        let draft = app.views[0].session.forms.focus.as_ref().unwrap();
        assert_eq!((draft.name.as_str(), draft.text.as_str()), ("deadline", "12/"));
    }

    /// Save, Print and the like (`commit_form_typing`) stop on a refused scroll commit and say it once: the
    /// restored draft is not committed a second time. Fails on 6121c90c6 (a second notice, from that re-commit).
    #[test]
    fn commit_form_typing_stops_on_a_refused_scroll_commit_and_says_it_once() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        app.views[0].session.forms.focus = Some(focus("12/"));
        let form = app.session.get(app.views[0].id).unwrap().form.clone();
        crate::forms_ui::commit_off_screen(&mut app.views[0].session, &form);
        assert!(!app.commit_form_typing(&ctx), "the refusal stops the save");
        assert_eq!(crate::notices::texts(&mut app, &ctx).len(), 1, "one notice, not a second for the restored draft");
        assert_eq!(app.views[0].session.forms.focus.as_ref().map(|f| f.text.as_str()), Some("12/"));
    }

    /// An edit addressed by position was built against the document as it stood: a scroll commit's scripts may change
    /// it, so the pass's edit goes first and the commit after it.
    #[test]
    fn a_scroll_commit_waits_for_a_pass_edit_addressed_by_position() {
        let mut app = app();
        let ctx = egui::Context::default();
        scroll_commit_and_edit(&mut app, "Typed");
        app.views[0].session.pending_edit = Some(Edit::RotatePages { pages: vec![0], degrees: 90 });
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, false));
        assert_eq!(value_of(&app, "name"), ["Typed"], "the commit landed too");
        app.undo(&ctx);
        assert!(value_of(&app, "name").is_empty(), "the commit came last, after the page edit");
    }

    /// A commit (a refused one) for the field the pass deletes is dropped quietly: no reopened draft, no hold, no
    /// scrolling and no notice.
    #[test]
    fn a_refused_scroll_commit_for_a_field_the_pass_deletes_is_dropped_quietly() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        scroll_commit_and_edit(&mut app, "12/");
        app.views[0].session.pending_edit = Some(Edit::DeleteField { name: "name".into() });
        crate::notices::texts(&mut app, &ctx);
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, false));
        let forms = &app.views[0].session.forms;
        assert!(forms.focus.is_none() && forms.scroll_commit.is_none() && forms.refused_off_screen.is_none());
        assert!(app.views[0].session.pending_page.is_none());
        assert!(crate::notices::texts(&mut app, &ctx).is_empty(), "nothing is reported");
    }

    /// The commit's field is found as the editor finds it: by object first, then by name alone. A field whose object
    /// changed keeps the typing.
    #[test]
    fn a_scroll_commit_finds_a_field_whose_object_changed() {
        let mut app = app();
        let ctx = egui::Context::default();
        scroll_commit_and_edit(&mut app, "Typed");
        app.views[0].session.pending_edit = None;
        if let Some((_, draft)) = app.views[0].session.forms.scroll_commit.as_mut() {
            draft.obj = Some(pdfcraft_cos::ObjRef { num: 999_999, generation: 0 });
        }
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, false, false));
        assert_eq!(value_of(&app, "name"), ["Typed"]);
    }

    /// Choosing a field tool goes through the frame's queued-edit path: the pass's own pending edit lands too.
    #[test]
    fn choosing_a_field_tool_applies_the_pending_edit_with_the_commit() {
        let mut app = app();
        let ctx = egui::Context::default();
        scroll_commit_and_edit(&mut app, "Typed");
        assert_eq!(app.run_form_command(&ctx, "form.add.text", Some(0)), Some(true));
        assert_eq!(value_of(&app, "name"), [] as [&str; 0], "nothing is applied until the frame's edit path runs");
        app.process_pending_edits(&ctx);
        assert_eq!(value_of(&app, "name"), ["Typed"]);
        assert_eq!(value_of(&app, "city"), ["Oslo"]);
        assert!(app.views[0].session.pending_edit.is_none());
    }

    /// A duplicated field carries page numbers of the old document: the pass's edit goes first, the commit after.
    #[test]
    fn a_duplicate_field_pass_edit_is_applied_before_the_scroll_commit() {
        let mut app = app();
        let ctx = egui::Context::default();
        let widgets = |app: &PdfCraftApp| app.session.get(app.views[0].id).unwrap().form.iter().find(|f| f.name == "city").unwrap().widgets.len();
        app.try_apply_edit(&ctx, Edit::InsertBlankPage { at: 1, width: 612.0, height: 792.0 }).unwrap();
        let before = widgets(&app);
        scroll_commit_and_edit(&mut app, "Typed");
        app.views[0].session.pending_edit = Some(Edit::DuplicateField { name: "city".into(), pages: vec![1] });
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, false));
        assert_eq!(value_of(&app, "name"), ["Typed"]);
        assert!(widgets(&app) > before);
        app.undo(&ctx);
        assert!(value_of(&app, "name").is_empty(), "the commit came last");
        assert!(widgets(&app) > before, "the duplicate was applied first");
    }

    /// Flatten takes the form with it: the commit goes first, so the typed value is what is flattened.
    #[test]
    fn a_flatten_pass_applies_the_scroll_commit_first() {
        let mut app = app();
        let ctx = egui::Context::default();
        scroll_commit_and_edit(&mut app, "Typed");
        app.views[0].session.pending_edit = Some(Edit::Flatten { comments: false, fields: true });
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, false));
        app.undo(&ctx);
        assert_eq!(value_of(&app, "name"), ["Typed"], "the commit landed before the flatten");
    }

    /// A commit whose field is already gone when the pass runs (its page edit is addressed by index) is dropped quietly too.
    #[test]
    fn a_scroll_commit_for_a_field_already_gone_is_dropped_quietly() {
        let mut app = app();
        let ctx = egui::Context::default();
        scroll_commit_and_edit(&mut app, "Typed");
        app.try_apply_edit(&ctx, Edit::DeleteField { name: "name".into() }).unwrap();
        crate::notices::texts(&mut app, &ctx);
        app.views[0].session.pending_edit = Some(Edit::RotatePages { pages: vec![0], degrees: 90 });
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, false));
        let forms = &app.views[0].session.forms;
        assert!(forms.focus.is_none() && forms.scroll_commit.is_none() && forms.refused_off_screen.is_none());
        assert!(app.views[0].session.pending_page.is_none());
        assert!(crate::notices::texts(&mut app, &ctx).is_empty(), "nothing is reported");
    }

    /// A refused commit for a field whose object changed reopens on the field it was found at, and shows that widget.
    #[test]
    fn a_refused_scroll_commit_finds_a_field_whose_object_changed_and_reopens_on_it() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        scroll_commit_and_edit(&mut app, "12/");
        app.views[0].session.pending_edit = None;
        if let Some((_, draft)) = app.views[0].session.forms.scroll_commit.as_mut() {
            draft.obj = Some(pdfcraft_cos::ObjRef { num: 999_999, generation: 0 });
        }
        let real = app.session.get(app.views[0].id).unwrap().form.iter().find(|f| f.name == "name").unwrap().obj;
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, false, true));
        let forms = &app.views[0].session.forms;
        assert_eq!(forms.focus.as_ref().and_then(|f| f.obj), Some(real));
        assert_eq!(forms.refused_off_screen.as_ref().and_then(|h| h.1), Some(real));
        assert!(app.views[0].session.pending_page.is_some(), "the widget is shown");
    }

    /// Choosing a field tool in the frame of a refused queued edit: the click's Mouse Up does not run, as on the frame's path.
    #[test]
    fn a_field_tool_and_a_refused_queued_edit_drop_the_mouse_up_trigger() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        assert!(app.apply_edit(
            &ctx,
            Edit::SetFieldScript { name: "city".into(), event: "mouse_up".into(), script: Some("this.getField(\"city\").value = \"Ran\";".into()) }
        ));
        let city = app.session.get(app.views[0].id).unwrap().form.iter().find(|f| f.name == "city").unwrap().obj;
        let trigger = ("city".to_owned(), pdfcraft_engine::js::field_object_id(city), 0);
        // Control: a trigger whose queued edit landed does run.
        app.views[0].session.pending_edit = Some(Edit::SetFieldValue { name: "name".into(), value: FieldValue::Text("01/02/2020".into()) });
        app.views[0].session.forms.triggers.push((trigger.clone(), pdfcraft_engine::FieldTrigger::MouseUp));
        app.process_pending_edits(&ctx);
        assert_eq!(value_of(&app, "city"), ["Ran"], "the script ran");
        app.apply_edit(&ctx, Edit::SetFieldValue { name: "city".into(), value: FieldValue::Text("Oslo".into()) });
        // The refused toggle and a field tool in one frame.
        app.views[0].session.pending_edit = Some(Edit::SetFieldValue { name: "name".into(), value: FieldValue::Text("12/".into()) });
        app.views[0].session.forms.triggers.push((trigger, pdfcraft_engine::FieldTrigger::MouseUp));
        assert_eq!(app.run_form_command(&ctx, "form.add.text", Some(0)), Some(true));
        app.process_pending_edits(&ctx);
        assert_eq!(value_of(&app, "city"), ["Oslo"], "the refused click's Mouse Up did not run");
    }

    /// A refused typed value queued with the field tool: the frame is told (Save stops), but the editor is not reopened.
    #[test]
    fn a_field_tool_and_a_refused_typed_value_report_the_refusal_without_reopening() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        queue_draft(&mut app, 0, "12/");
        assert_eq!(app.run_form_command(&ctx, "form.add.text", Some(0)), Some(true));
        assert!(!app.process_pending_edits(&ctx));
        assert!(app.typing_refused);
        let forms = &app.views[0].session.forms;
        assert!(forms.focus.is_none() && forms.refused_off_screen.is_none());
        assert!(app.views[0].session.pending_page.is_none());
    }

    /// A signature placement queued in the frame of a field tool does not switch the tool back to Select.
    #[test]
    fn a_field_tool_survives_a_queued_signature_placement() {
        let mut app = app();
        let ctx = egui::Context::default();
        app.views[0].session.fill_signature = Some(0);
        app.views[0].session.pending_edit = Some(Edit::SetFieldValue { name: "city".into(), value: FieldValue::Text("Oslo".into()) });
        assert_eq!(app.run_form_command(&ctx, "form.add.text", Some(0)), Some(true));
        app.process_pending_edits(&ctx);
        assert_eq!(value_of(&app, "city"), ["Oslo"]);
        assert!(matches!(app.quick_tool, crate::QuickTool::Field(_)));
        assert!(app.placed_signatures.contains(&app.views[0].id));
    }

    /// Split view: a refused commit on the other pane, then a field tool: nothing reopens, holds or scrolls on either pane.
    #[test]
    fn a_field_tool_settles_the_other_panes_refused_commit_quietly() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        app.split_tab(&ctx, 0, false);
        assert_eq!(app.views.len(), 2);
        let other = app.views.iter().position(|v| v.place() == crate::panes::Place::Second).unwrap();
        let main = 1 - other;
        app.active = Some(main);
        app.views[other].session.forms.focus = Some(focus("12/"));
        let form = app.session.get(app.views[other].id).unwrap().form.clone();
        crate::forms_ui::commit_off_screen(&mut app.views[other].session, &form);
        assert!(app.views[other].session.forms.scroll_commit.is_some());
        crate::notices::texts(&mut app, &ctx);
        assert_eq!(app.run_form_command(&ctx, "form.add.text", Some(main)), Some(true));
        app.process_pending_edits(&ctx);
        for v in &app.views {
            let forms = &v.session.forms;
            assert!(forms.focus.is_none() && forms.scroll_commit.is_none() && forms.refused_off_screen.is_none());
            assert!(v.session.pending_page.is_none());
        }
        assert!(value_of(&app, "name").is_empty());
        assert_eq!(app.active, Some(main), "the next click still lands on the pane the user chose the tool on");
    }

    /// The other pane's open editor on another field is not the refused draft, and survives the quiet settle.
    #[test]
    fn a_field_tool_keeps_an_editor_open_on_another_field_of_the_other_pane() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        app.split_tab(&ctx, 0, false);
        let other = app.views.iter().position(|v| v.place() == crate::panes::Place::Second).unwrap();
        let main = 1 - other;
        app.active = Some(main);
        app.views[other].session.forms.focus = Some(focus("12/"));
        let form = app.session.get(app.views[other].id).unwrap().form.clone();
        crate::forms_ui::commit_off_screen(&mut app.views[other].session, &form);
        let mut editor = focus("Oslo");
        editor.name = "city".into();
        app.views[other].session.forms.focus = Some(editor);
        assert_eq!(app.run_form_command(&ctx, "form.add.text", Some(main)), Some(true));
        app.process_pending_edits(&ctx);
        let kept = app.views[other].session.forms.focus.as_ref().map(|f| (f.name.as_str(), f.text.as_str()));
        assert_eq!(kept, Some(("city", "Oslo")));
        assert!(value_of(&app, "name").is_empty(), "the refused commit was dropped");
    }

    /// Split view: the other pane's typed value is refused (queued as the pass's edit) and a field tool is chosen:
    /// that tab does not come forward, so the next click still lands on the pane the tool was chosen on.
    #[test]
    fn a_field_tool_keeps_the_active_tab_when_the_other_panes_typed_value_is_refused() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        app.split_tab(&ctx, 0, false);
        let other = app.views.iter().position(|v| v.place() == crate::panes::Place::Second).unwrap();
        let main = 1 - other;
        app.active = Some(main);
        queue_draft(&mut app, other, "12/");
        assert_eq!(app.run_form_command(&ctx, "form.add.text", Some(main)), Some(true));
        app.process_pending_edits(&ctx);
        assert_eq!(app.active, Some(main));
        assert!(app.views[other].session.forms.focus.is_none());
    }

    /// A mark left on a tab that was not processed (nothing queued on the other pane's tab) is gone after the frame, so
    /// a real refusal there later reopens the editor.
    #[test]
    fn a_settle_mark_lasts_one_frame() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        app.split_tab(&ctx, 0, false);
        let other = app.views.iter().position(|v| v.place() == crate::panes::Place::Second).unwrap();
        let main = 1 - other;
        app.active = Some(main);
        app.views[other].session.forms.settle_quietly = true;
        assert!(app.process_pending_edits(&ctx));
        assert!(!app.views[other].session.forms.settle_quietly);
        app.views[other].session.forms.focus = Some(focus("12/"));
        let form = app.session.get(app.views[other].id).unwrap().form.clone();
        crate::forms_ui::commit_off_screen(&mut app.views[other].session, &form);
        let _ = app.apply_queued_edit(&ctx, other);
        assert!(app.views[other].session.forms.focus.is_some(), "a real refusal reopens the editor");
    }

    /// "name" with a second widget on a new page, and `text` committed off screen for its first widget.
    fn two_widgets_with_commit(app: &mut PdfCraftApp, ctx: &egui::Context, text: &str, widget: usize) {
        app.try_apply_edit(ctx, Edit::InsertBlankPage { at: 1, width: 612.0, height: 792.0 }).unwrap();
        app.try_apply_edit(ctx, Edit::DuplicateField { name: "name".into(), pages: vec![1] }).unwrap();
        let mut draft = focus(text);
        draft.widget = widget;
        app.views[0].session.forms.focus = Some(draft);
        let form = app.session.get(app.views[0].id).unwrap().form.clone();
        crate::forms_ui::commit_off_screen(&mut app.views[0].session, &form);
        assert!(app.views[0].session.forms.scroll_commit.is_some());
        app.views[0].session.pending_edit = Some(Edit::DeleteWidget { name: "name".into(), widget });
    }

    /// The commit addresses the field, not the widget: deleting the widget it was typed into keeps the value.
    #[test]
    fn deleting_the_widget_a_commit_was_typed_into_keeps_the_value() {
        let mut app = app();
        let ctx = egui::Context::default();
        two_widgets_with_commit(&mut app, &ctx, "Typed", 0);
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, false));
        assert!(crate::notices::texts(&mut app, &ctx).is_empty(), "nothing is reported");
        assert_eq!(value_of(&app, "name"), ["Typed"]);
        let forms = &app.views[0].session.forms;
        assert!(forms.focus.is_none() && forms.scroll_commit.is_none() && forms.refused_off_screen.is_none());
    }

    #[test]
    fn a_widget_position_edit_applies_before_the_queued_scroll_commit() {
        let mut app = app();
        let ctx = egui::Context::default();
        two_widgets_with_commit(&mut app, &ctx, "Typed", 0);
        let rect = [30.0, 40.0, 160.0, 62.0];
        app.views[0].session.pending_edit = Some(Edit::SetFieldProps {
            name: "name".into(),
            props: Box::new(pdfcraft_engine::FieldProps { rect: Some((1, rect)), ..Default::default() }),
        });
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, false));
        app.undo(&ctx);
        assert!(value_of(&app, "name").is_empty());
        let doc = app.session.get(app.views[0].id).unwrap();
        let field = doc.form.iter().find(|f| f.name == "name").unwrap();
        assert_eq!(field.widgets[1].rect, rect);
    }

    #[test]
    fn a_scroll_commit_keeps_typing_when_the_pass_renames_and_moves_the_field() {
        let mut app = app();
        let ctx = egui::Context::default();
        two_widgets_with_commit(&mut app, &ctx, "Typed", 0);
        let rect = [30.0, 40.0, 160.0, 62.0];
        app.views[0].session.pending_edit = Some(Edit::SetFieldProps {
            name: "name".into(),
            props: Box::new(pdfcraft_engine::FieldProps { name: Some("deadline".into()), rect: Some((1, rect)), ..Default::default() }),
        });
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, false));
        assert_eq!(value_of(&app, "deadline"), ["Typed"]);
        app.undo(&ctx);
        assert!(value_of(&app, "deadline").is_empty(), "Undo only reverted the queued typing");
        let doc = app.session.get(app.views[0].id).unwrap();
        let field = doc.form.iter().find(|f| f.name == "deadline").unwrap();
        assert_eq!(field.widgets[1].rect, rect);
    }

    /// The same with a value the format refuses: the editor reopens on the widget that is left.
    #[test]
    fn a_refused_commit_for_a_deleted_widget_reopens_on_the_surviving_widget() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        two_widgets_with_commit(&mut app, &ctx, "12/", 0);
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, true));
        let left = app.session.get(app.views[0].id).unwrap().form.iter().find(|f| f.name == "name").unwrap().widgets.len();
        assert_eq!(left, 1);
        let forms = &app.views[0].session.forms;
        assert_eq!(forms.focus.as_ref().map(|f| (f.widget, f.text.as_str())), Some((0, "12/")));
        assert_eq!(forms.refused_off_screen.as_ref().map(|h| h.2), Some(0));
        assert!(app.views[0].session.pending_page.is_some(), "the surviving widget is revealed");
    }

    /// The last of two widgets is the one deleted: the draft moves to the widget that is left, which exists.
    #[test]
    fn a_refused_commit_for_the_deleted_last_widget_reopens_on_the_one_before() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        two_widgets_with_commit(&mut app, &ctx, "12/", 1);
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, true));
        let forms = &app.views[0].session.forms;
        assert_eq!(forms.focus.as_ref().map(|f| f.widget), Some(0));
        assert!(app.views[0].session.pending_page.is_some());
    }

    #[test]
    fn a_refused_scroll_draft_can_only_reopen_on_an_editable_widget() {
        let mut app = app();
        let ctx = egui::Context::default();
        two_widgets_with_commit(&mut app, &ctx, "Typed", 0);
        let doc = app.session.get(app.views[0].id).unwrap();
        let mut form = doc.form.as_ref().clone();
        let field = form.iter_mut().find(|f| f.name == "name").unwrap();
        let id = field.obj;
        field.widgets[0].read_only = true;
        assert_eq!(super::reopen_widget(&form, &doc.info, id, 0), Some(1));
        let field = form.iter_mut().find(|f| f.obj == id).unwrap();
        field.widgets[1].read_only = true;
        assert_eq!(super::reopen_widget(&form, &doc.info, id, 0), None);
    }

    /// The field's only widget deleted takes the field with it: the commit goes quietly, as for DeleteField.
    #[test]
    fn deleting_the_only_widget_of_the_commits_field_drops_the_commit_quietly() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        app.views[0].session.forms.focus = Some(focus("12/"));
        let form = app.session.get(app.views[0].id).unwrap().form.clone();
        crate::forms_ui::commit_off_screen(&mut app.views[0].session, &form);
        app.views[0].session.pending_edit = Some(Edit::DeleteWidget { name: "name".into(), widget: 0 });
        crate::notices::texts(&mut app, &ctx);
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, false));
        assert!(app.session.get(app.views[0].id).unwrap().form.iter().all(|f| f.name != "name"), "the field went with its widget");
        let forms = &app.views[0].session.forms;
        assert!(forms.focus.is_none() && forms.scroll_commit.is_none() && forms.refused_off_screen.is_none());
        assert!(app.views[0].session.pending_page.is_none());
        assert!(crate::notices::texts(&mut app, &ctx).is_empty(), "nothing is reported");
    }

    /// Twins: two fields named "dup" (A with two widgets, B with three), a date format on both, and a refused value
    /// queued for widget 2 of B.
    fn twins_pdf() -> Vec<u8> {
        let widget = |parent: usize, y: usize| {
            format!("<< /Type /Annot /Subtype /Widget /FT /Tx /Parent {parent} 0 R /Rect [20 {y} 120 {}] /P 3 0 R /F 4 >>", y + 14)
        };
        let ids = |a: &[usize]| a.iter().map(|n| format!("{n} 0 R")).collect::<Vec<_>>().join(" ");
        let fmt = "/AA << /F << /S /JavaScript /JS (AFDate_FormatEx\\(\"mm/dd/yyyy\"\\);) >> >>";
        let mut objs = vec![
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 5 0 R] /DA (/Helv 10 Tf 0 g) /DR << /Font << /Helv 14 0 R >> >> >> >>"
                .to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 400 400] >>".to_string(),
            format!("<< /Type /Page /Parent 2 0 R /Annots [{}] >>", ids(&[6, 7, 8, 9, 10])),
            format!("<< /FT /Tx /T (dup) {fmt} /Kids [{}] >>", ids(&[6, 7])),
            format!("<< /FT /Tx /T (dup) {fmt} /Kids [{}] >>", ids(&[8, 9, 10])),
        ];
        for (k, parent) in [4, 4, 5, 5, 5].into_iter().enumerate() {
            objs.push(widget(parent, 20 + 30 * k));
        }
        while objs.len() < 13 {
            objs.push("null".into());
        }
        objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into());
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
        out
    }

    fn twins_with_refused_draft_on_b(pending: Edit) -> (PdfCraftApp, egui::Context) {
        let mut app = PdfCraftApp::for_unit_tests();
        let ctx = egui::Context::default();
        app.open_bytes(&ctx, "twins.pdf", None, twins_pdf()).unwrap();
        let form = app.session.get(app.views[0].id).unwrap().form.clone();
        assert_eq!(form.iter().map(|f| f.widgets.len()).collect::<Vec<_>>(), [2, 3], "two twins");
        let mut draft = focus("12/");
        draft.name = "dup".into();
        draft.obj = Some(form[1].obj);
        draft.widget = 2;
        app.views[0].session.forms.focus = Some(draft);
        crate::forms_ui::commit_off_screen(&mut app.views[0].session, &form);
        assert!(app.views[0].session.forms.scroll_commit.is_some());
        app.views[0].session.pending_edit = Some(pending);
        (app, ctx)
    }

    /// A DeleteWidget hits the first field with the name: a draft on a same-name twin keeps its widget.
    #[test]
    fn deleting_a_widget_of_one_twin_leaves_the_draft_on_the_other_twin_alone() {
        let (mut app, ctx) = twins_with_refused_draft_on_b(Edit::DeleteWidget { name: "dup".into(), widget: 0 });
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, true));
        let form = &app.session.get(app.views[0].id).unwrap().form;
        assert_eq!(form.iter().map(|f| f.widgets.len()).collect::<Vec<_>>(), [1, 3], "twin A lost a widget");
        let forms = &app.views[0].session.forms;
        assert_eq!(forms.focus.as_ref().map(|f| f.widget), Some(2));
        assert_eq!(forms.refused_off_screen.as_ref().map(|h| h.2), Some(2));
    }

    /// Prepare's multi-select delete is a Batch of DeleteWidget, latest widget first: the draft follows each.
    #[test]
    fn a_batch_of_widget_deletes_moves_the_draft_down_for_each() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        app.try_apply_edit(&ctx, Edit::InsertBlankPage { at: 1, width: 612.0, height: 792.0 }).unwrap();
        app.try_apply_edit(&ctx, Edit::InsertBlankPage { at: 2, width: 612.0, height: 792.0 }).unwrap();
        app.try_apply_edit(&ctx, Edit::DuplicateField { name: "name".into(), pages: vec![1] }).unwrap();
        app.try_apply_edit(&ctx, Edit::DuplicateField { name: "name".into(), pages: vec![2] }).unwrap();
        let mut draft = focus("12/");
        draft.widget = 2;
        app.views[0].session.forms.focus = Some(draft);
        let form = app.session.get(app.views[0].id).unwrap().form.clone();
        assert_eq!(form.iter().find(|f| f.name == "name").map(|f| f.widgets.len()), Some(3));
        crate::forms_ui::commit_off_screen(&mut app.views[0].session, &form);
        app.views[0].session.pending_edit = Some(Edit::Batch {
            label: "Delete 2 fields".into(),
            edits: vec![Edit::DeleteWidget { name: "name".into(), widget: 1 }, Edit::DeleteWidget { name: "name".into(), widget: 0 }],
        });
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, true));
        let forms = &app.views[0].session.forms;
        assert_eq!(forms.focus.as_ref().map(|f| f.widget), Some(0));
        assert_eq!(forms.refused_off_screen.as_ref().map(|h| h.2), Some(0));
        assert!(app.views[0].session.pending_page.is_some());
    }

    /// Twins as `twins_with_refused_draft_on_b`, but with a draft built to order: `delete_a_first` removes widget 0 of
    /// A beforehand (A has one widget left), `obj` is how it names the field,
    /// `widget` its widget.
    fn twins_with_draft(delete_a_first: bool, obj: Option<pdfcraft_cos::ObjRef>, widget: usize, pending: Edit) -> (PdfCraftApp, egui::Context) {
        let mut app = PdfCraftApp::for_unit_tests();
        let ctx = egui::Context::default();
        app.open_bytes(&ctx, "twins.pdf", None, twins_pdf()).unwrap();
        if delete_a_first {
            app.try_apply_edit(&ctx, Edit::DeleteWidget { name: "dup".into(), widget: 0 }).unwrap();
        }
        let form = app.session.get(app.views[0].id).unwrap().form.clone();
        let mut draft = focus("12/");
        draft.name = "dup".into();
        draft.obj = obj;
        draft.widget = widget;
        app.views[0].session.forms.focus = Some(draft);
        crate::forms_ui::commit_off_screen(&mut app.views[0].session, &form);
        assert!(app.views[0].session.forms.scroll_commit.is_some());
        app.views[0].session.pending_edit = Some(pending);
        (app, ctx)
    }

    /// The `name` field grown to `n` widgets (one per page), a date format on it, a refused draft on `widget`, and
    /// `edits` queued as a Batch.
    fn name_field_batch(n: usize, widget: usize, edits: Vec<Edit>) -> (PdfCraftApp, egui::Context) {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        for k in 1..n {
            app.try_apply_edit(&ctx, Edit::InsertBlankPage { at: k, width: 612.0, height: 792.0 }).unwrap();
            app.try_apply_edit(&ctx, Edit::DuplicateField { name: "name".into(), pages: vec![k] }).unwrap();
        }
        let mut draft = focus("12/");
        draft.widget = widget;
        app.views[0].session.forms.focus = Some(draft);
        let form = app.session.get(app.views[0].id).unwrap().form.clone();
        assert_eq!(form.iter().find(|f| f.name == "name").map(|f| f.widgets.len()), Some(n));
        crate::forms_ui::commit_off_screen(&mut app.views[0].session, &form);
        app.views[0].session.pending_edit = Some(Edit::Batch { label: "Delete fields".into(), edits });
        (app, ctx)
    }

    fn del(name: &str, widget: usize) -> Edit {
        Edit::DeleteWidget { name: name.into(), widget }
    }

    /// A Batch moves the draft with the running widget count, not the final one: 4 widgets, draft on 3, delete 3 then
    /// 0 leaves the draft on the old widget 2 (now 1); delete 2 then 0 with the draft on 2 leaves the old widget 3.
    #[test]
    fn a_batch_follows_with_the_running_count_not_the_final_one() {
        for (draft, edits, want) in [(3, [3, 0], 1), (2, [2, 0], 1)] {
            let (mut app, ctx) = name_field_batch(4, draft, edits.iter().map(|w| del("name", *w)).collect());
            assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, true));
            let forms = &app.views[0].session.forms;
            assert_eq!(forms.focus.as_ref().map(|f| f.widget), Some(want), "draft {draft}, deletes {edits:?}");
            assert_eq!(forms.refused_off_screen.as_ref().map(|h| h.2), Some(want));
        }
    }

    /// A draft that does not name its field's object is resolved by name before the pass: twin A (one widget) goes
    /// whole, so the commit is dropped quietly and does not land on twin B.
    #[test]
    fn a_draft_without_an_object_is_dropped_when_its_twin_goes_whole() {
        let (mut app, ctx) = twins_with_draft(true, None, 0, del("dup", 0));
        crate::notices::texts(&mut app, &ctx);
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, false));
        let form = &app.session.get(app.views[0].id).unwrap().form;
        assert_eq!(form.iter().map(|f| f.widgets.len()).collect::<Vec<_>>(), [3], "twin A went whole");
        let forms = &app.views[0].session.forms;
        assert!(forms.focus.is_none() && forms.scroll_commit.is_none() && forms.refused_off_screen.is_none());
        assert!(crate::notices::texts(&mut app, &ctx).is_empty());
    }

    /// An object that is not in the form any more still follows the delete, by name.
    #[test]
    fn a_draft_with_a_stale_object_follows_a_delete_by_name() {
        let stale = Some(pdfcraft_cos::ObjRef { num: 999_999, generation: 0 });
        let (mut app, ctx) = twins_with_draft(false, stale, 1, del("dup", 1));
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, true));
        let form = &app.session.get(app.views[0].id).unwrap().form;
        assert_eq!(form.iter().map(|f| f.widgets.len()).collect::<Vec<_>>(), [1, 3]);
        let forms = &app.views[0].session.forms;
        assert_eq!(forms.focus.as_ref().map(|f| f.widget), Some(0));
        assert_eq!(forms.refused_off_screen.as_ref().map(|h| h.2), Some(0));
    }

    /// In a Batch the first delete takes twin A whole, so the second hits twin B: the draft on B widget 2 ends on 1.
    #[test]
    fn a_batch_whose_first_delete_removes_a_twin_whole_hits_the_next_twin() {
        let (mut app, ctx) =
            twins_with_draft(true, None, 2, Edit::Batch { label: "Delete 2 fields".into(), edits: vec![del("dup", 0), del("dup", 1)] });
        // Draft on B by object (A has one widget left).
        let form = app.session.get(app.views[0].id).unwrap().form.clone();
        if let Some((_, f)) = app.views[0].session.forms.scroll_commit.as_mut() {
            f.obj = Some(form[1].obj);
        }
        assert_eq!(form.iter().map(|f| f.widgets.len()).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, true));
        let form = &app.session.get(app.views[0].id).unwrap().form;
        assert_eq!(form.iter().map(|f| f.widgets.len()).collect::<Vec<_>>(), [2], "A went, B lost a widget");
        let forms = &app.views[0].session.forms;
        assert_eq!(forms.focus.as_ref().map(|f| f.widget), Some(1));
        assert_eq!(forms.refused_off_screen.as_ref().map(|h| h.2), Some(1));
    }

    /// A draft whose object is another field than the one its name addresses (renamed since the draft opened) is
    /// resolved like `focused_field` does: by object AND name, else by name. Deleting the only widget of the field
    /// the object belongs to must not drop or move the commit for the field the name addresses.
    #[test]
    fn a_draft_whose_object_is_a_differently_named_field_is_resolved_by_name() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        let form = app.session.get(app.views[0].id).unwrap().form.clone();
        let other = form.iter().find(|f| f.name == "city").unwrap();
        assert_eq!(other.widgets.len(), 1);
        let mut draft = focus("12/");
        draft.obj = Some(other.obj);
        app.views[0].session.forms.focus = Some(draft);
        crate::forms_ui::commit_off_screen(&mut app.views[0].session, &form);
        assert!(app.views[0].session.forms.scroll_commit.is_some());
        app.views[0].session.pending_edit = Some(del("city", 0));
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, true));
        let form = &app.session.get(app.views[0].id).unwrap().form;
        assert!(form.iter().all(|f| f.name != "city") && form.iter().any(|f| f.name == "name"));
        let forms = &app.views[0].session.forms;
        assert_eq!(forms.focus.as_ref().map(|f| (f.name.as_str(), f.widget)), Some(("name", 0)));
        assert_eq!(forms.refused_off_screen.as_ref().map(|h| h.2), Some(0));
    }

    /// A DeleteWidget the document refuses (it allows filling but not changing) leaves the commit as it was: the
    /// typed value still lands.
    #[test]
    fn a_refused_delete_widget_leaves_the_scroll_commit_alone() {
        let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(include_bytes!("../tests/data/form.pdf").to_vec())).unwrap();
        doc.set_encryption(&pdfcraft_cos::NewEncryption {
            algorithm: pdfcraft_cos::Algorithm::Aes256,
            user_password: "",
            owner_password: "owner",
            permissions: -1 ^ 8,
            encrypt_metadata: true,
            seed: [5; 32],
        })
        .unwrap();
        let bytes = pdfcraft_cos::write_full(&doc, &Default::default()).unwrap();
        let mut app = PdfCraftApp::for_unit_tests();
        let ctx = egui::Context::default();
        app.open_bytes(&ctx, "restricted.pdf", None, bytes).unwrap();
        app.views[0].session.forms.focus = Some(focus("Typed"));
        let form = app.session.get(app.views[0].id).unwrap().form.clone();
        crate::forms_ui::commit_off_screen(&mut app.views[0].session, &form);
        app.views[0].session.pending_edit = Some(Edit::DeleteWidget { name: "name".into(), widget: 0 });
        // (applied, the pass landed, refused): the delete is refused, so the pass did not land; the commit did.
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, false, false));
        assert_eq!(value_of(&app, "name"), ["Typed"]);
    }

    /// The document refuses the delete of a widget of a two-widget field: the draft on widget 1 with a refused value
    /// stays on widget 1 (it must not follow a delete that did not happen) and the editor reopens there.
    #[test]
    fn a_refused_delete_widget_does_not_move_the_draft_of_a_two_widget_field() {
        let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(twins_pdf())).unwrap();
        doc.set_encryption(&pdfcraft_cos::NewEncryption {
            algorithm: pdfcraft_cos::Algorithm::Aes256,
            user_password: "",
            owner_password: "owner",
            permissions: -1 ^ 8,
            encrypt_metadata: true,
            seed: [5; 32],
        })
        .unwrap();
        let bytes = pdfcraft_cos::write_full(&doc, &Default::default()).unwrap();
        let mut app = PdfCraftApp::for_unit_tests();
        let ctx = egui::Context::default();
        app.open_bytes(&ctx, "restricted.pdf", None, bytes).unwrap();
        let form = app.session.get(app.views[0].id).unwrap().form.clone();
        assert_eq!(form.first().map(|f| f.widgets.len()), Some(2));
        let mut draft = focus("12/");
        draft.name = "dup".into();
        draft.obj = Some(form[0].obj);
        draft.widget = 1;
        app.views[0].session.forms.focus = Some(draft);
        crate::forms_ui::commit_off_screen(&mut app.views[0].session, &form);
        app.views[0].session.pending_edit = Some(Edit::DeleteWidget { name: "dup".into(), widget: 0 });
        // The delete is refused (the pass did not land); the typed value is refused by the format.
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, false, true));
        let form = &app.session.get(app.views[0].id).unwrap().form;
        assert_eq!(form.first().map(|f| f.widgets.len()), Some(2), "nothing was deleted");
        let forms = &app.views[0].session.forms;
        assert_eq!(forms.focus.as_ref().map(|f| f.widget), Some(1));
        assert_eq!(forms.refused_off_screen.as_ref().map(|h| h.2), Some(1));
    }

    /// A typed value refused by the format (queued as the pass's own edit) with a field tool chosen leaves an editor
    /// open on another field of the other pane alone.
    #[test]
    fn a_field_tool_keeps_an_editor_open_when_the_other_panes_typed_value_is_refused() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        app.split_tab(&ctx, 0, false);
        let other = app.views.iter().position(|v| v.place() == crate::panes::Place::Second).unwrap();
        let main = 1 - other;
        app.active = Some(main);
        queue_draft(&mut app, other, "12/");
        let mut editor = focus("Oslo");
        editor.name = "city".into();
        app.views[other].session.forms.focus = Some(editor);
        assert_eq!(app.run_form_command(&ctx, "form.add.text", Some(main)), Some(true));
        app.process_pending_edits(&ctx);
        let kept = app.views[other].session.forms.focus.as_ref().map(|f| (f.name.as_str(), f.text.as_str()));
        assert_eq!(kept, Some(("city", "Oslo")));
        assert!(value_of(&app, "name").is_empty());
    }

    /// With no active tab the pass returns at once; the mark is still gone after the frame.
    #[test]
    fn a_settle_mark_is_cleared_when_there_is_no_active_tab() {
        let mut app = app();
        let ctx = egui::Context::default();
        app.views[0].session.forms.settle_quietly = true;
        app.active = None;
        assert!(app.process_pending_edits(&ctx));
        assert!(!app.views[0].session.forms.settle_quietly);
    }

    /// A widget before the draft's own deleted in the pass: the pass goes first, and the reopened draft and the
    /// reveal land on the widget the draft was on, whose index moved down.
    #[test]
    fn deleting_an_earlier_widget_of_the_commits_field_keeps_the_draft_on_its_widget() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        app.try_apply_edit(&ctx, Edit::InsertBlankPage { at: 1, width: 612.0, height: 792.0 }).unwrap();
        app.try_apply_edit(&ctx, Edit::DuplicateField { name: "name".into(), pages: vec![1] }).unwrap();
        let widgets = |app: &PdfCraftApp| app.session.get(app.views[0].id).unwrap().form.iter().find(|f| f.name == "name").unwrap().widgets.len();
        assert_eq!(widgets(&app), 2);
        let page_of =
            |app: &PdfCraftApp, w: usize| app.session.get(app.views[0].id).unwrap().form.iter().find(|f| f.name == "name").unwrap().widgets[w].page;
        let second_page = page_of(&app, 1);
        let mut draft = focus("12/");
        draft.widget = 1;
        app.views[0].session.forms.focus = Some(draft);
        let form = app.session.get(app.views[0].id).unwrap().form.clone();
        crate::forms_ui::commit_off_screen(&mut app.views[0].session, &form);
        assert!(app.views[0].session.forms.scroll_commit.is_some());
        app.views[0].session.pending_edit = Some(Edit::DeleteWidget { name: "name".into(), widget: 0 });
        assert_eq!(app.apply_queued_edit(&ctx, 0), (true, true, true));
        assert_eq!(widgets(&app), 1);
        let forms = &app.views[0].session.forms;
        assert_eq!(forms.focus.as_ref().map(|f| f.widget), Some(0), "the draft follows its widget");
        assert_eq!(forms.refused_off_screen.as_ref().map(|h| h.2), Some(0));
        assert_eq!(app.views[0].session.pending_page.map(|(p, _)| p), second_page);
    }

    #[test]
    fn a_split_pane_refusal_follows_the_widget_after_an_earlier_widget_is_deleted() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        for page in 1..=2 {
            app.try_apply_edit(&ctx, Edit::InsertBlankPage { at: page, width: 612.0, height: 792.0 }).unwrap();
        }
        app.try_apply_edit(&ctx, Edit::DuplicateField { name: "name".into(), pages: vec![1, 2] }).unwrap();
        let id = app.views[0].id;
        app.split_tab(&ctx, 0, false);
        let other = app.views.iter().position(|v| v.place() == crate::panes::Place::Second).unwrap();
        let main = 1 - other;
        app.active = Some(main);
        app.views[other].session.pending_edit = Some(Edit::DeleteWidget { name: "name".into(), widget: 0 });
        let mut draft = focus("12/");
        draft.widget = 1;
        app.views[main].session.forms.focus = Some(draft);
        let form = app.session.get(id).unwrap().form.clone();
        crate::forms_ui::commit_off_screen(&mut app.views[main].session, &form);
        assert!(!app.process_pending_edits(&ctx));
        let forms = &app.views[main].session.forms;
        assert_eq!(forms.refused_off_screen.as_ref().map(|hold| hold.2), Some(0));
    }

    #[test]
    fn split_view_sync_keeps_the_other_panes_open_form_draft_after_a_scroll_commit() {
        let mut app = app();
        let ctx = egui::Context::default();
        app.try_apply_edit(
            &ctx,
            Edit::AddField {
                page: 0,
                rect: [20.0, 50.0, 200.0, 100.0],
                kind: pdfcraft_engine::NewField::Text { multiline: false },
                name: Some("other".into()),
            },
        )
        .unwrap();
        let id = app.views[0].id;
        app.split_tab(&ctx, 0, false);
        let other = app.views.iter().position(|v| v.place() == crate::panes::Place::Second).unwrap();
        app.active = Some(1 - other);
        app.settle_panes(&ctx);
        let form = app.session.get(id).unwrap().form.clone();
        let session = &mut app.views[other].session;
        session.forms.focus = Some(focus("Scrolled"));
        crate::forms_ui::commit_off_screen(session, &form);
        let mut open = crate::forms_ui::open_focus(form.iter().find(|f| f.name == "other").unwrap(), 0);
        open.text = "Still typing".into();
        session.forms.focus = Some(open);
        app.views[1 - other].session.pending_edit = Some(Edit::SetFieldValue { name: "city".into(), value: FieldValue::Text("Active pane".into()) });
        assert!(app.process_pending_edits(&ctx));
        assert_eq!(value_of(&app, "city"), ["Active pane"]);
        assert_eq!(value_of(&app, "name"), ["Scrolled"]);
        app.settle_panes(&ctx);
        assert_eq!(app.views[other].session.forms.focus.as_ref().map(|f| f.text.as_str()), Some("Still typing"));
    }

    /// Choosing a form-field tool applies a queued scroll commit: the user finished that typing.
    #[test]
    fn choosing_a_field_tool_saves_a_queued_scroll_commit() {
        let mut app = app();
        let ctx = egui::Context::default();
        app.views[0].session.forms.focus = Some(focus("Typed"));
        let form = app.session.get(app.views[0].id).unwrap().form.clone();
        crate::forms_ui::commit_off_screen(&mut app.views[0].session, &form);
        assert!(app.views[0].session.forms.scroll_commit.is_some());
        assert_eq!(app.run_form_command(&ctx, "form.add.text", Some(0)), Some(true));
        app.process_pending_edits(&ctx);
        assert_eq!(value_of(&app, "name"), ["Typed"]);
        let forms = &app.views[0].session.forms;
        assert!(forms.focus.is_none() && forms.scroll_commit.is_none() && forms.refused_off_screen.is_none());
    }

    /// A refused commit is said once and dropped: nothing reopens, holds or scrolls while the user places a field.
    #[test]
    fn choosing_a_field_tool_reports_a_refused_scroll_commit_once_and_drops_it() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        crate::notices::texts(&mut app, &ctx);
        app.views[0].session.forms.focus = Some(focus("12/"));
        let form = app.session.get(app.views[0].id).unwrap().form.clone();
        crate::forms_ui::commit_off_screen(&mut app.views[0].session, &form);
        assert!(app.views[0].session.forms.scroll_commit.is_some());
        assert_eq!(app.run_form_command(&ctx, "form.add.text", Some(0)), Some(true));
        assert!(!app.process_pending_edits(&ctx), "the dropped refusal still blocks queued actions such as Save");
        assert!(app.typing_refused);
        let forms = &app.views[0].session.forms;
        assert!(forms.focus.is_none() && forms.scroll_commit.is_none() && forms.refused_off_screen.is_none());
        assert!(app.views[0].session.pending_page.is_none());
        assert!(value_of(&app, "name").is_empty());
        let said = crate::notices::texts(&mut app, &ctx);
        assert_eq!(said.iter().filter(|t| t.contains("failed")).count(), 1, "{said:?}");
    }

    #[test]
    fn choosing_a_field_tool_through_control_keeps_a_refused_scroll_draft_closed() {
        let mut app = app();
        let ctx = egui::Context::default();
        date_format_on_name(&mut app, &ctx);
        scroll_commit_and_edit(&mut app, "12/");
        app.set_option(&ctx, "quick", "field-text").unwrap();
        assert!(!app.process_pending_edits(&ctx));
        let session = &app.views[0].session;
        assert!(session.forms.focus.is_none() && session.forms.refused_off_screen.is_none() && session.pending_page.is_none());
    }

    #[test]
    fn control_quit_prompts_for_uncommitted_typing_and_cancel_retains_it() {
        for queued in [false, true] {
            let mut app = app();
            let id = app.views[0].id;
            app.open_bytes(&egui::Context::default(), "other.pdf", None, include_bytes!("../tests/data/form.pdf").to_vec()).unwrap();
            if queued {
                queue_draft(&mut app, 0, "Unsaved typing");
            } else {
                app.views[0].session.forms.focus = Some(focus("Unsaved typing"));
            }
            assert!(!app.session.get(id).unwrap().dirty);
            assert_eq!(app.active, Some(1));
            let mut h = shown(app);
            let ctx = h.ctx.clone();
            assert!(!h.state_mut().request_quit(&ctx), "the typing holds the quit");
            assert_eq!(h.state().close_guard.as_ref().and_then(|g| g.current()), Some(&id), "the question is about the typed document");
            h.run_steps(2);
            press(&mut h, "Cancel");
            let app = h.state();
            assert!(app.close_guard.is_none(), "Cancel ends the quit");
            assert_eq!(app.views.len(), 2);
            assert!(app.has_unsaved_work(0));
            assert_eq!(app.views[0].id, id);
            assert!(!app.session.get(id).unwrap().dirty);
            if queued {
                assert!(
                    matches!(&app.views[0].session.pending_edit, Some(Edit::SetFieldValue { value: FieldValue::Text(text), .. }) if text == "Unsaved typing")
                );
            } else {
                assert_eq!(app.views[0].session.forms.focus.as_ref().unwrap().text, "Unsaved typing");
            }
        }
    }

    /// A value the field's font can't draw is kept, and the user is told why it shows `?`, in the
    /// interface language; a drawable value says nothing.
    #[test]
    fn a_value_its_font_cannot_draw_is_kept_and_explained() {
        if !crate::i18n::needs_catalogs() {
            return;
        }
        let mut app = app();
        let fill = |app: &mut PdfCraftApp, text: &str| {
            app.apply_edit(&egui::Context::default(), Edit::SetFieldValue { name: "name".into(), value: FieldValue::Text(text.into()) })
        };
        assert!(fill(&mut app, "张三"));
        let toast = posted(&mut app);
        assert!(toast.contains("“张” (U+5F20)") && toast.contains("other PDF viewers redraw the field"), "{toast}");
        assert_eq!(app.session.get(app.views[0].id).unwrap().form.iter().find(|f| f.name == "name").unwrap().value, ["张三"]);
        // The shell sets the drawing language each frame; here, directly (per thread).
        let previous = crate::i18n::current();
        crate::i18n::set_current(crate::i18n::Lang::from_code("zh-hans").expect("registered"));
        assert!(fill(&mut app, "李四"));
        crate::i18n::set_current(previous);
        let toast = posted(&mut app);
        assert!(toast.contains("此字段的字体无法显示“李”（U+674E）"), "{toast}");
        assert!(fill(&mut app, "Ada"));
        let silent = posted(&mut app);
        assert!(silent.is_empty(), "{silent:?}");
    }

    /// Text typed into a new text box is lost on close unless the save prompt appears; an empty
    /// box has nothing to lose.
    #[test]
    fn text_typed_into_a_new_text_box_counts_as_unsaved_work() {
        use crate::content_ui::{TextDraft, default_style};
        let mut app = app();
        let draft = |text: &str| {
            let mut draft = TextDraft::new(0, None, [0.0; 4], text.into(), default_style());
            draft.focus = true;
            draft
        };
        assert!(!app.has_unsaved_work(0));
        app.views[0].session.content.draft = Some(draft("  \n"));
        assert!(!app.has_unsaved_work(0));
        app.views[0].session.content.draft = Some(draft("Typed"));
        assert!(!app.session.get(app.views[0].id).unwrap().dirty);
        assert!(app.has_unsaved_work(0));
    }

    /// Close ▸ Save, and Quit ▸ Save, write the text typed into a new text box before the tab
    /// closes.
    #[test]
    fn saving_on_close_keeps_text_typed_into_a_new_text_box() {
        use crate::content_ui::{TextDraft, default_style};
        use pdfcraft_engine::AddedContent;
        for quit in [false, true] {
            let dir = std::env::temp_dir().join(format!("pdfcraft-ui-new-text-{}-{quit}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("source.pdf").to_string_lossy().into_owned();
            let bytes = include_bytes!("../tests/data/form.pdf").to_vec();
            std::fs::write(&path, &bytes).unwrap();
            let mut app = PdfCraftApp::for_unit_tests();
            app.open_bytes(&egui::Context::default(), "source.pdf", Some(path.clone()), bytes).unwrap();
            let rect = [72.0, 72.0, 272.0, 92.0];
            let mut draft = TextDraft::new(0, None, rect, "Typed".into(), default_style());
            draft.focus = true;
            app.views[0].session.content.draft = Some(draft);
            let mut h = shown(app);
            let ctx = h.ctx.clone();
            if quit {
                assert!(!h.state_mut().request_quit(&ctx));
            } else {
                let ctx_h = h.ctx.clone();
                h.state_mut().request_close_tab(&ctx_h, 0);
            }
            assert!(h.state().close_guard.is_some(), "the typed box holds the close");
            h.run_steps(2);
            // The question's "save it" answer: the app words it as a document app does on every platform.
            let save = {
                use craft::i18n::WordSet as _;
                let words = craft::ui::dialog::DialogWords::english();
                words.unsaved_save.as_str().to_string()
            };
            press(&mut h, &save);
            assert!(h.state().views.is_empty(), "the tab closes once saved");

            let mut reopened = PdfCraftApp::for_unit_tests();
            reopened.open_bytes(&egui::Context::default(), "source.pdf", Some(path.clone()), std::fs::read(&path).unwrap()).unwrap();
            let doc = reopened.session.get(reopened.views[0].id).unwrap();
            assert!(doc.added().iter().any(|a| matches!(&a.content, AddedContent::Text(t) if t.text == "Typed")), "quit: {quit}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// Revert drops the focus without running the exit of the field that had it: the document
    /// is the saved one again, and nothing changes it after.
    #[test]
    fn revert_runs_no_exit_for_the_field_that_had_the_focus() {
        let mut app = PdfCraftApp::for_unit_tests();
        app.open_bytes(&egui::Context::default(), "focus.pdf", None, pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::focus_template()))
            .unwrap();
        let id = app.views[0].id;
        let count = |app: &PdfCraftApp, name: &str| {
            app.session.get(id).unwrap().form.iter().find(|f| f.name == name).and_then(|f| f.value.first().cloned()).unwrap_or_default()
        };
        app.views[0].session.forms.focus = Some(Focus { name: "probe".into(), ..focus("") });
        let ctx = egui::Context::default();
        assert!(app.process_pending_edits(&ctx));
        assert_eq!(count(&app, "enters"), "1", "reaching probe ran its enter");
        app.revert_active(&egui::Context::default());
        assert_eq!(count(&app, "enters"), "0");
        assert!(app.process_pending_edits(&ctx));
        assert_eq!(count(&app, "exits"), "0", "no exit ran on the reverted document");
        assert!(!app.session.get(id).unwrap().dirty);
    }

    /// A focus move whose scripts the frame hasn't run yet (Save pressed as the focus reaches a
    /// field) runs them before anything reads the document: `hint`'s enter clears its "Type here".
    #[test]
    fn committing_the_form_runs_the_focus_scripts_of_a_move_not_yet_run() {
        let mut app = PdfCraftApp::for_unit_tests();
        app.open_bytes(&egui::Context::default(), "focus.pdf", None, pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::focus_template()))
            .unwrap();
        let hint = |app: &PdfCraftApp| {
            app.session
                .get(app.views[0].id)
                .unwrap()
                .form
                .iter()
                .find(|f| f.name == "hint")
                .and_then(|f| f.value.first().cloned())
                .unwrap_or_default()
        };
        assert_eq!(hint(&app), "Type here");
        // As the editor opens on it: its text and value.
        app.views[0].session.forms.focus =
            Some(Focus { name: "hint".into(), text: "Type here".into(), picked: vec!["Type here".into()], ..focus("") });
        assert!(app.commit_form_typing(&egui::Context::default()));
        assert_eq!(hint(&app), "", "hint's enter ran before the document is read");
        assert_eq!(app.views[0].session.forms.focus.as_ref().map(|f| f.text.as_str()), Some(""), "and its editor shows it");
    }
    /// A pointer trigger whose script changes the field being edited shows the change in its
    /// editor, unless the user already typed there: then the typed draft is kept.
    #[test]
    fn a_pointer_trigger_changing_the_edited_field_refreshes_an_untouched_draft() {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 6 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 5 0 R >> >> >> >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".into(),
            "<< /Type /Page /Parent 2 0 R /Annots [4 0 R 6 0 R] >>".into(),
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (old) /Rect [20 250 180 270] /P 3 0 R /F 4 >>".into(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (hot) /V () /Rect [20 200 180 220] /P 3 0 R /F 4 /AA << /E << /S /JavaScript /JS (getField\\('name'\\).value = 'new';) >> >> >>".into(),
        ];
        let mut pdf = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offsets {
            pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
        for (typed, shown) in [(false, "new"), (true, "typed")] {
            let mut app = PdfCraftApp::for_unit_tests();
            app.open_bytes(&egui::Context::default(), "hot.pdf", None, pdf.clone()).unwrap();
            let hot = app.session.get(app.views[0].id).unwrap().form.iter().find(|f| f.name == "hot").unwrap().obj;
            let text = if typed { "typed" } else { "old" };
            app.views[0].session.forms.focus = Some(Focus { text: text.into(), picked: vec!["old".into()], ..focus("") });
            let hot = ("hot".to_string(), pdfcraft_engine::js::field_object_id(hot), 0);
            app.views[0].session.forms.triggers.push((hot, pdfcraft_engine::FieldTrigger::MouseEnter));
            app.run_field_triggers(&egui::Context::default(), 0);
            assert_eq!(app.views[0].session.forms.focus.as_ref().map(|f| f.text.as_str()), Some(shown), "typed: {typed}");
        }
    }

    #[test]
    fn successful_revert_clears_focused_or_queued_drafts_only_on_its_document() {
        for queued in [false, true] {
            let mut app = app();
            let source = app.views[0].id;
            assert!(app.apply_edit(
                &egui::Context::default(),
                Edit::SetFieldValue { name: "name".into(), value: FieldValue::Text("Committed change".into()) }
            ));
            if queued {
                queue_draft(&mut app, 0, "Queued source draft");
            } else {
                app.views[0].session.forms.focus = Some(focus("Focused source draft"));
            }
            app.open_bytes(&egui::Context::default(), "other.pdf", None, include_bytes!("../tests/data/form.pdf").to_vec()).unwrap();
            let other = app.views[1].id;
            assert!(app.apply_edit(
                &egui::Context::default(),
                Edit::SetFieldValue { name: "name".into(), value: FieldValue::Text("Other committed value".into()) }
            ));
            queue_draft(&mut app, 1, "Other queued draft");
            app.views[1].session.forms.focus = Some(focus("Other focused draft"));
            let other_bytes = app.session.get(other).unwrap().bytes.clone();
            let other_generation = app.session.get(other).unwrap().edit_generation();
            let source_generation = app.session.get(source).unwrap().edit_generation();
            app.active = Some(0);
            app.revert_active(&egui::Context::default());
            let reverted = app.session.get(source).unwrap();
            assert!(!reverted.dirty);
            assert_eq!(reverted.edit_generation(), source_generation + 1);
            assert!(reverted.form.iter().find(|field| field.name == "name").unwrap().value.is_empty());
            assert!(
                app.views[0].session.forms.focus.is_none()
                    && app.views[0].session.forms.committed.is_none()
                    && app.views[0].session.pending_edit.is_none()
            );
            assert!(!app.has_unsaved_work(0));
            assert_eq!(app.views[1].session.forms.focus.as_ref().unwrap().text, "Other focused draft");
            assert_eq!(app.views[1].session.forms.committed.as_ref().unwrap().text, "Other queued draft");
            assert!(
                matches!(&app.views[1].session.pending_edit, Some(Edit::SetFieldValue { name, value: FieldValue::Text(text) }) if name == "name" && text == "Other queued draft")
            );
            let untouched = app.session.get(other).unwrap();
            assert_eq!(untouched.bytes, other_bytes);
            assert_eq!(untouched.edit_generation(), other_generation);
            assert!(untouched.dirty && app.has_unsaved_work(1));
            assert_eq!(app.active_ids(), Some((0, source)));
        }
    }

    #[test]
    fn revert_discards_a_scroll_commit_from_the_other_pane() {
        let mut app = app();
        let ctx = egui::Context::default();
        let id = app.views[0].id;
        app.split_tab(&ctx, 0, false);
        let other = app.views.iter().position(|v| v.place() == crate::panes::Place::Second).unwrap();
        let form = app.session.get(id).unwrap().form.clone();
        app.views[other].session.forms.focus = Some(focus("Unsaved typing"));
        crate::forms_ui::commit_off_screen(&mut app.views[other].session, &form);
        assert!(app.views[other].session.forms.scroll_commit.is_some());
        app.views[other].session.fill_signature = Some(0);
        app.active = Some(1 - other);
        app.revert_active(&ctx);
        assert!(app.views[other].session.fill_signature.is_none(), "Revert also discarded the other pane's queued signature");
        assert!(app.commit_typing_in(&ctx, id));
        assert!(value_of(&app, "name").is_empty(), "settling the other pane did not restore discarded typing");
    }

    #[test]
    fn failed_revert_preserves_focused_and_queued_drafts() {
        let mut app = app();
        let source = app.views[0].id;
        queue_draft(&mut app, 0, "Queued draft");
        app.views[0].session.forms.focus = Some(focus("Focused draft"));
        // Exercise the ordinary NoDocument error boundary without a corrupt fixture.
        // This verifies UI failure preservation, not other engine refresh failures.
        app.session.close(source);
        app.revert_active(&egui::Context::default());
        assert_eq!(app.views[0].session.forms.focus.as_ref().unwrap().text, "Focused draft");
        assert_eq!(app.views[0].session.forms.committed.as_ref().unwrap().text, "Queued draft");
        assert!(
            matches!(&app.views[0].session.pending_edit, Some(Edit::SetFieldValue { name, value: FieldValue::Text(text) }) if name == "name" && text == "Queued draft")
        );
        assert_eq!(app.active_ids(), Some((0, source)));
        assert_eq!(posted(&mut app), pdfcraft_engine::EditError::NoDocument.to_string());
    }

    /// The old half of a side-by-side comparison applies its queued edit in the active tab's
    /// frame. When its field refuses the typing, the pass reports it, as for the active tab's own
    /// field, and the old half's editor reopens with the typing.
    #[test]
    fn a_refusal_in_the_old_half_of_a_comparison_is_reported() {
        let ctx = egui::Context::default();
        let mut app = app();
        app.open_bytes(&ctx, "new.pdf", None, include_bytes!("../tests/data/form.pdf").to_vec()).unwrap();
        let (old, new) = (app.views[0].id, app.views[1].id);
        assert_eq!(app.active, Some(1));
        app.compare = Some(crate::compare_ui::CompareState {
            old,
            new,
            result: Default::default(),
            pages: Vec::new(),
            visual: Vec::new(),
            similarity: Vec::new(),
            unscored: 0,
            selected: None,
            side_by_side: true,
            views: Default::default(),
            show_text: true,
            show_visual: true,
        });
        assert_eq!(crate::compare_ui::side_by_side(&app, 1), Some((0, 1)));
        queue_draft(&mut app, 0, "Refused typing");
        // The old document's edit fails (NoDocument), as a field refusing its value does.
        app.session.close(old);
        assert!(!app.process_pending_edits(&ctx), "the old half's refusal is reported");
        assert_eq!(app.views[0].session.forms.focus.as_ref().map(|f| f.text.as_str()), Some("Refused typing"), "the editor reopens");
    }
}

#[cfg(test)]
mod content_page_tests {
    use super::content_page;
    use pdfcraft_engine::{Edit, ObjectKind, ObjectTarget};

    /// Single-page content edits keep every other page's rasters; anything else still
    /// invalidates the whole document.
    #[test]
    fn single_page_content_edits_map_to_their_page() {
        let moved = Edit::MoveObjects { page: 3, objects: vec![ObjectTarget { kind: ObjectKind::Text, index: 0 }], offset: [1.0, 0.0] };
        assert_eq!(content_page(&moved), Some(3));
        // Resizing and deleting artwork rewrite one page's content only.
        for edit in [Edit::ResizePageGraphic { page: 2, index: 0, rect: [0.0, 0.0, 1.0, 1.0] }, Edit::DeletePageGraphic { page: 2, index: 0 }] {
            assert_eq!(content_page(&edit), Some(2), "{edit:?}");
        }
        // Restacking rewrites one page's content only.
        let object = ObjectTarget { kind: ObjectKind::Text, index: 0 };
        for edit in [
            Edit::RestackObject { page: 2, object, direction: pdfcraft_engine::Restack::Front },
            Edit::RestackObjects { page: 2, objects: vec![object], direction: pdfcraft_engine::Restack::Back },
        ] {
            assert_eq!(content_page(&edit), Some(2), "{edit:?}");
        }
        assert_eq!(content_page(&Edit::RotatePages { pages: vec![0], degrees: 90 }), None);
        assert_eq!(content_page(&Edit::SetInfo { key: "Title".into(), value: "x".into() }), None);
    }
}
