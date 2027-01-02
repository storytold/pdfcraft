#[cfg(test)]
use super::check_refresh_panic;
use super::{
    Arc, DocId, Document, Edit, EditCtx, EditError, Label, MAX_UNDO, ObjectKind, OnceLock, RenderPool, SaveOptions, Scope, Session,
    XFA_REMOVED_PREFIX, XFA_SCRIPTS_OFF, carry_verdict_marks, check_permission, comment_list, display_bytes, display_config, editor_signatures,
    guard, info_fields, inspect, js, keys_after, note_warnings, render_threads, run_edit, scan_colours, scope_of, shown_under_redactions,
    sync_xfa_state, undrawn_notices, uses_scripts, write_incremental, xfa,
};
use crate::edit::{comments_without_permission, keep_comments};
use crate::{EditNotice, MarkKind, print_preview_layers};

/// Add scan cover and ink to edits of invisible OCR text, returning no edit for an unchanged draft.
fn prepare_ocr_text_edit(editor: &mut crate::history::Editor, info: &pdfcraft_render::DocInfo, edit: Edit) -> Option<Edit> {
    // Rewriting an OCR word (invisible text over a scan) also hides the scanned word: cover it
    // in the paper's colour and draw the new text in the ink's.
    Some(match edit {
        Edit::EditTextBlock { page, block, text, mut style } => {
            let plain = style == pdfcraft_edit::BlockStyle::default();
            // Only invisible text is sampled; the blocks are usually cached from opening it.
            if style.cover.is_none()
                && let Some(info) = info.pages.get(page)
                && let Some(b) = editor.text_blocks(page).ok().and_then(|b| b.get(block).filter(|b| b.invisible).cloned())
                && let Some((paper, ink)) =
                    crate::doc_state::guard_logged("sampling the scan colours", || scan_colours::sample(&editor.cos, info, page, &b)).flatten()
            {
                style.cover = Some(paper);
                style.color = style.color.or(Some(ink));
                // A text edit alone leaves the words it doesn't change as the scan shows them.
                style.changed_words_only = plain;
                // Nothing to redraw: leave undo history and the dirty flag alone.
                if plain && b.same_words(&text) {
                    return None;
                }
            }
            Edit::EditTextBlock { page, block, text, style }
        }
        other => other,
    })
}

/// The template for sharing values among copies of a field: the one the edit or the document
/// already has (`known`), else the unfiltered one, parsed once and kept in `kept` only if a field
/// shares a data node.
fn sharing_template(
    known: Option<std::sync::Arc<pdfcraft_xfa::model::Template>>,
    kept: &mut Option<Option<std::sync::Arc<pdfcraft_xfa::model::Template>>>,
    next: &pdfcraft_cos::Document,
) -> Option<std::sync::Arc<pdfcraft_xfa::model::Template>> {
    known.or_else(|| {
        kept.get_or_insert_with(|| pdfcraft_xfa::template_of(next).ok().filter(pdfcraft_xfa::has_shared_bindings).map(std::sync::Arc::new)).clone()
    })
}

/// Give the copies of each field in `written` that share a data node the value the edit gave
/// it (with `tpl`, the form's template, if it is an XFA form), reporting what could not be
/// shared. Returns the copies that refused the value, which the data write leaves out.
fn share_bound_values(
    next: &mut pdfcraft_cos::Document,
    tpl: Option<&pdfcraft_xfa::model::Template>,
    written: &[crate::xfa_form::WrittenField],
    cx: &mut EditCtx,
) -> Result<std::collections::HashSet<pdfcraft_cos::ObjRef>, EditError> {
    let Some(tpl) = tpl.filter(|_| !written.is_empty()) else {
        return Ok(std::collections::HashSet::new());
    };
    let datasets = &mut cx.xfa_datasets;
    let shared = guard(|| crate::xfa_form::xfa_share_bound_values(next, tpl, written, datasets))
        .unwrap_or_else(|m| Err(format!("sharing a value among the copies of an XFA field failed unexpectedly ({m})")))
        .map_err(EditError::Write)
        .inspect_err(|_| discard_edit_callbacks(cx))?;
    cx.xfa_out.errors.extend(shared.warnings);
    Ok(shared.skipped)
}

/// Whether `edit` changes which pages the document has, or their order, size or rotation, by
/// the pages' places as shown ([`crate::document::Document::check_page_tree`]).
fn edits_pages(edit: &Edit) -> bool {
    match edit {
        Edit::RotatePages { .. }
        | Edit::DeletePages { .. }
        | Edit::MovePages { .. }
        | Edit::ReversePages { .. }
        | Edit::InsertBlankPage { .. }
        | Edit::DuplicatePages { .. }
        | Edit::SpawnTemplate { .. }
        | Edit::SetTemplateHidden { .. }
        | Edit::ReplacePages { .. }
        | Edit::SetPageBox { .. }
        | Edit::ScalePages { .. }
        | Edit::InsertPagesFrom { .. } => true,
        Edit::Batch { edits, .. } => edits.iter().any(edits_pages),
        _ => false,
    }
}

/// How many pages `edit` leaves of the `shown` ones, for the page edits whose result needs no
/// other document to tell: a rotation, scaling, page box, move or reversal keeps them all, and a deletion
/// takes the distinct pages it names. A batch that edits pages is followed member by member in
/// the order they run, its other members keeping the count; it has a count only when each of its
/// page edits has one. `None` for any other edit.
fn pages_after(edit: &Edit, shown: usize) -> Option<usize> {
    match edit {
        Edit::RotatePages { .. } | Edit::SetPageBox { .. } | Edit::ScalePages { .. } | Edit::MovePages { .. } | Edit::ReversePages { .. } => {
            Some(shown)
        }
        Edit::DeletePages { pages } => shown.checked_sub(pages.iter().filter(|p| **p < shown).collect::<std::collections::HashSet<_>>().len()),
        Edit::Batch { edits, .. } if edits_pages(edit) => {
            edits.iter().try_fold(shown, |n, e| if edits_pages(e) { pages_after(e, n) } else { Some(n) })
        }
        _ => None,
    }
}

/// The check on what a page edit's written result reads as: refused as a damaged page tree when
/// it reads with another page count than the edit leaves, and as a result the viewer can't open
/// ([`EditError::Reopen`], as the other checks of written bytes say) when it doesn't read at all.
fn page_count_after(edit: &Edit, expected: usize, read: Result<usize, pdfcraft_render::OpenError>) -> Result<(), EditError> {
    match read {
        Ok(pages) if pages == expected => Ok(()),
        Ok(_) => Err(EditError::Invalid(format!(
            "{} isn't possible here: this document's page tree is damaged, and the change would leave it showing other than {expected} page(s) (nothing was changed)",
            edit.label()
        ))),
        Err(e) => Err(EditError::Reopen(e.to_string())),
    }
}

/// Whether the edit, or any edit inside a batch, deletes pages.
fn deletes_pages(edit: &Edit) -> bool {
    match edit {
        Edit::DeletePages { .. } => true,
        Edit::Batch { edits, .. } => edits.iter().any(deletes_pages),
        _ => false,
    }
}

/// Keep edits to the working copy until both the operation and its script callbacks succeed.
pub(crate) fn run_checked_edit(next: &mut pdfcraft_cos::Document, edit: &Edit, cx: &mut EditCtx) -> Result<(), EditError> {
    let result = guard(|| run_edit(next, edit, cx))
        .unwrap_or_else(|m| Err(EditError::Invalid(format!("{} failed unexpectedly ({m}); the document was not changed", edit.label()))));
    let result = result.and_then(|()| drop_stale_measurement_entries(next, cx));
    let refusal = cx.js.as_mut().and_then(|runner| runner.refused.take());
    if refusal.is_some() || result.is_err() {
        discard_edit_callbacks(cx);
    }
    refusal.map_or(result, |reason| Err(EditError::Invalid(reason)))
}

/// After an edit, drop the measurement-group entries of annotations the edit took off the pages
/// (deleted, redacted, or on a deleted page): an entry's live reference would keep the
/// annotation's text and geometry in a full save. Fails the edit, leaving the document as it was,
/// when the record can't be rewritten without a date.
fn drop_stale_measurement_entries(doc: &mut pdfcraft_cos::Document, cx: &mut EditCtx) -> Result<(), EditError> {
    crate::measure::groups::prune(doc, || cx.meta())
        .map(drop)
        .map_err(|e| EditError::Invalid(format!("the measurement groups of a removed annotation couldn't be cleared: {e}")))
}

/// Discard callback effects if PDF commit fails after any code entered the retained realm.
fn discard_edit_callbacks(cx: &EditCtx) {
    if let Some(runner) = cx.js.as_ref()
        && runner.callbacks_touched_realm
        && let Ok(mut runtime) = runner.runtime.lock()
    {
        runtime.reset_after_refusal();
    }
}

/// Compare the icon and all of its indirect resources. Conservatively retire on budget exhaustion.
fn icon_changed(previous: &pdfcraft_cos::Document, restored: &pdfcraft_cos::Document, root: pdfcraft_cos::ObjRef, budget: &mut usize) -> bool {
    use pdfcraft_cos::Object;

    fn visit(object: &Object, refs: &mut Vec<pdfcraft_cos::ObjRef>, budget: &mut usize, depth: usize) -> Option<()> {
        *budget = budget.checked_sub(1)?;
        if depth == 128 {
            return None;
        }
        match object {
            Object::Ref(reference) => refs.push(*reference),
            Object::Array(values) => {
                for value in values {
                    visit(value, refs, budget, depth + 1)?;
                }
            }
            _ => {
                if let Some(dict) = object.as_dict() {
                    for (_, value) in dict.iter() {
                        visit(value, refs, budget, depth + 1)?;
                    }
                }
            }
        }
        Some(())
    }

    let mut pending = vec![root];
    let mut seen = std::collections::HashSet::new();
    while let Some(reference) = pending.pop() {
        if !seen.insert(reference) {
            continue;
        }
        if *budget == 0 {
            return true;
        }
        let before = previous.get(reference);
        let after = restored.get(reference);
        if (!Arc::ptr_eq(&before, &after) && before != after) || visit(&before, &mut pending, budget, 0).is_none() {
            return true;
        }
    }
    false
}

fn sync_script_history(doc: &Document, previous: &pdfcraft_cos::Document, restored: &pdfcraft_cos::Document) {
    if let Ok(mut runtime) = doc.js_runtime.lock() {
        let mut budget = 250_000;
        runtime.retire_changed_icons(|id| {
            let object = pdfcraft_cos::ObjRef::new((id >> 16) as u32, id as u16);
            icon_changed(previous, restored, object, &mut budget)
        });
        runtime.sync_field_ids(doc.form.iter().map(|f| crate::js::field_object_id(f.obj)));
    }
}

/// Whether `edit`, or an edit it batches, imports a data file.
fn imports_data(edit: &Edit) -> bool {
    match edit {
        Edit::ImportData { .. } => true,
        Edit::Batch { edits, .. } => edits.iter().any(imports_data),
        _ => false,
    }
}

/// An edit between [`Session::begin_edit`] and [`Session::finish_edit`]: the copy of the
/// document it runs on (`next`) and its context. Send, so an XFA button click can run on a
/// worker while the app goes on drawing and asks the click's questions.
pub(crate) struct BegunEdit {
    pub(crate) edit: Edit,
    pub(crate) next: pdfcraft_cos::Document,
    pub(crate) cx: EditCtx,
    scope: Scope,
    is_xfa: bool,
    signed: bool,
    /// The document's generation it was made from: a changed document doesn't take it.
    generation: u64,
    /// The comments the file's security does not let an edit take away, when `edit` imports data:
    /// checked once the last layout is done, before the edit is kept.
    comments_before: Option<std::collections::HashSet<pdfcraft_cos::ObjRef>>,
}

impl Session {
    /// Apply an edit. On success the previous state is undoable and the view data is refreshed.
    pub fn apply(&mut self, id: DocId, edit: Edit) -> Result<(), EditError> {
        self.apply_reporting(id, edit).map(|_| ())
    }

    /// Edit a PDF ▸ Edit text: make the grouped text on `page` (0-based) editable, as one undoable
    /// [`Edit::PrepareText`], and say what it prepared, which fonts' maps it repaired and which
    /// groups it left as they were (and why). The counts are this edit's own, not a preview's.
    pub fn prepare_text(&mut self, id: DocId, page: usize) -> Result<pdfcraft_edit::text::forms::Preparation, EditError> {
        self.apply_reporting(id, Edit::PrepareText { page })?
            .ok_or_else(|| EditError::Invalid("preparing grouped text gave no result; the document was not changed".into()))
    }

    /// Unembed fonts as one undoable [`Edit::UnembedFonts`], and say what it did to each font. The
    /// plan is this edit's own, made in the one pass that changed the document, not a preview's.
    pub fn unembed_fonts(
        &mut self,
        id: DocId,
        fonts: Option<Vec<String>>,
        keep_subset_tag: bool,
    ) -> Result<pdfcraft_optimize::unembed::Plan, EditError> {
        let nothing = || EditError::Invalid("unembedding fonts gave no result; the document was not changed".into());
        let mut begun = self.begin_edit(id, Edit::UnembedFonts { fonts, keep_subset_tag })?.ok_or_else(nothing)?;
        let checked = run_checked_edit(&mut begun.next, &begun.edit, &mut begun.cx);
        let plan = begun.cx.unembedded.take();
        self.finish_edit(id, begun, checked)?;
        plan.ok_or_else(nothing)
    }

    /// [`Session::apply`], giving back what an [`Edit::PrepareText`] did (`None` for other edits).
    fn apply_reporting(&mut self, id: DocId, edit: Edit) -> Result<Option<pdfcraft_edit::text::forms::Preparation>, EditError> {
        let Some(mut begun) = self.begin_edit(id, edit)? else { return Ok(None) };
        // `next` is a copy: if the edit fails or crashes, the document is unchanged.
        let checked = run_checked_edit(&mut begun.next, &begun.edit, &mut begun.cx);
        self.finish_edit(id, begun, checked)
    }

    /// The first part of [`Session::apply`]: check that `edit` may be made, and make the copy of
    /// the document it runs on, with its context. `None`: there is nothing to do.
    pub(crate) fn begin_edit(&mut self, id: DocId, edit: Edit) -> Result<Option<BegunEdit>, EditError> {
        let now = self.now();
        let today = self.today();
        let js_off = self.js_off;
        let highlight = self.field_highlight;
        let xfa_time_scale = self.xfa_time_scale.unwrap_or(1);
        let xfa_answers = self.xfa_answers.take().unwrap_or_default();
        let doc = self.doc_mut(id)?;
        // A script of an XFA click run on a worker ran away: the form's scripts go off, whether
        // or not the click was kept.
        if doc.xfa_ran_away.swap(false, std::sync::atomic::Ordering::Relaxed) {
            take_xfa_output(doc, js::JsOutput::default(), true);
        }
        // An edit must never read globals from a completed-but-unapplied button invocation.
        // Fork its realm before any edit-triggered calculation, even if the edit later fails.
        #[cfg(not(target_arch = "wasm32"))]
        if doc.js_runtime.lock().map_err(|_| EditError::Invalid("script runtime unavailable".into()))?.is_pending() {
            js::replace_runtime(&mut doc.js_runtime);
        }
        doc.edit_notices.clear();
        let name = doc.name.clone();
        let is_xfa = doc.info.xfa.is_some();
        let scope = scope_of(&edit);
        let mut cx = EditCtx::new(now, doc.generation ^ (id.0 << 48));
        if !js_off {
            cx.xfa = doc.xfa_template.clone();
        }
        cx.xfa_time_scale = xfa_time_scale;
        cx.xfa_answers = xfa_answers;
        cx.pages = doc.info.pages.len();
        cx.highlight = highlight;
        cx.today = today;
        let reason = doc.read_only_reason.clone().unwrap_or_default();
        let signed = doc.is_signed();
        if edits_pages(&edit) {
            doc.check_page_tree()?;
        }
        let editor = doc.editor.as_mut().ok_or(EditError::ReadOnly(reason))?;
        cx.permissions = editor.cos.permissions();
        if let Some(p) = &cx.permissions {
            check_permission(&edit, p)?;
        }
        let Some(edit) = prepare_ocr_text_edit(editor, &doc.info, edit) else {
            return Ok(None);
        };
        // Nothing to bake: leave undo history and the dirty flag alone.
        if matches!(&edit, Edit::FlattenFillSign) && !pdfcraft_annot::has_visible_fill_sign(&editor.cos) {
            return Ok(None);
        }
        // Laying a form out again replaces its pages' annotations with the ones it generates, so
        // an import of data can take a comment with it, in the edit itself or in the layout that
        // follows it. Without the permission to comment (or change the document), the comments
        // are taken now and checked once the last layout is done, before the edit is kept.
        let comments_before = if imports_data(&edit) { comments_without_permission(cx.permissions.as_ref(), &editor.cos) } else { None };
        let next = editor.cos.clone();
        if !js_off && uses_scripts(&edit) {
            let mut runner = js::JsRunner::new(&next, &name, highlight);
            runner.runtime = doc.js_runtime.clone();
            runner.doc.zoom = doc.js_zoom;
            runner.doc.page = doc.js_page;
            runner.doc.layers = crate::live_scripts::js_layers(&doc.info);
            cx.js = Some(runner);
        }
        cx.renamed_fields.clear();
        cx.redaction_overlays.clear();
        cx.redaction_marks.clear();
        Ok(Some(BegunEdit { edit, next, cx, scope, is_xfa, signed, generation: doc.generation, comments_before }))
    }

    /// The last part of [`Session::apply`]: keep the edit [`Session::begin_edit`] prepared once
    /// it ran (`checked`), as one undo step, unless it failed or the document changed meanwhile
    /// (an XFA button click runs on a worker: [`Session::start_javascript_target`]).
    pub(crate) fn finish_edit(
        &mut self,
        id: DocId,
        begun: BegunEdit,
        checked: Result<(), EditError>,
    ) -> Result<Option<pdfcraft_edit::text::forms::Preparation>, EditError> {
        let BegunEdit { edit, mut next, mut cx, mut scope, is_xfa, signed, generation, comments_before } = begun;
        let doc = self.doc_mut(id)?;
        if doc.generation != generation {
            discard_edit_callbacks(&cx);
            return Err(EditError::Invalid("the document changed while the form's script ran; what it did was not kept".into()));
        }
        let reason = doc.read_only_reason.clone().unwrap_or_default();
        let editor = doc.editor.as_mut().ok_or(EditError::ReadOnly(reason))?;
        checked?;
        // A field's enter or exit scripts that changed nothing leave no edit behind (no undo step,
        // nothing unsaved); what they showed or asked for still goes out. Only an event on its own:
        // a batch keeps the other edits it holds.
        if cx.xfa_unchanged && matches!(edit, Edit::XfaEvent { .. }) {
            take_xfa_output(doc, cx.xfa_out, cx.xfa_ran_away);
            return Ok(None);
        }
        // An import's scope was decided before its file was read, so it was everything. Now that it
        // ran, one that changed comments alone is a comment edit: the view, and Undo and Redo, read
        // the comments again and not the whole document.
        scope = scope_of_import(&edit, is_xfa, &editor.cos, &next).unwrap_or(scope);
        // Redaction removed what its own interpreter places under the marks. The marks were drawn
        // over the page as the renderer shows it, so the renderer has the last word: on every
        // apply the edit ran, a batch's included.
        if !cx.redaction_marks.is_empty() {
            // A batch that deletes a marked page and adds pages cannot be tied back to the marks:
            // a copy of a page may carry the text the redaction removed from the original only.
            // Fail closed.
            let before: std::collections::HashSet<_> = pdfcraft_model::pages(&editor.cos).iter().map(|p| p.obj).collect();
            let after: std::collections::HashSet<_> = pdfcraft_model::pages(&next).iter().map(|p| p.obj).collect();
            // Either refusal also discards what the batch's field scripts left in the realm.
            if cx.redaction_marks.iter().any(|(o, _)| !after.contains(o)) && after.iter().any(|o| !before.contains(o)) {
                discard_edit_callbacks(&cx);
                return Err(EditError::Invalid(
                    "a batch that deletes a page with a redaction mark and adds pages can't be verified; the document was not changed".into(),
                ));
            }
            guard(|| shown_under_redactions(&editor.cos, &next, &cx.redaction_marks, &cx.redaction_overlays, doc.password.as_deref()))
                .unwrap_or_else(|m| Err(EditError::Invalid(format!("{} failed unexpectedly ({m}); the document was not changed", edit.label()))))
                .inspect_err(|_| discard_edit_callbacks(&cx))?;
        }
        // Renamed fields are said, not slipped in: a repair-log note (with the caveat that
        // scripts were left alone) and a count in the undo step's label.
        let renamed_note = |renamed: &[(String, String)]| {
            (!renamed.is_empty()).then(|| {
                let shown: Vec<String> = renamed.iter().take(5).map(|(old, new)| format!("{old} → {new}")).collect();
                let more = renamed.len().saturating_sub(shown.len());
                let more = if more > 0 { format!(", and {more} more") } else { String::new() };
                format!(
                    "inserted pages renamed {} form field{} to keep their names separate ({}{more}); scripts that refer to the old names were not rewritten",
                    renamed.len(),
                    if renamed.len() == 1 { "" } else { "s" },
                    shown.join(", ")
                )
            })
        };
        if let Some(note) = renamed_note(&cx.renamed_fields) {
            next.note_repair(note);
        }
        // Only Insert from File renames fields; its label says so in a wording the interface
        // translates (the count lives in the repair note).
        let label = match (&edit, cx.renamed_fields.len()) {
            (_, 0) => edit.label(),
            (Edit::InsertPagesFrom { name, .. }, n) => Label::with(
                if n == 1 { "Insert pages from {name} — 1 field renamed" } else { "Insert pages from {name} — fields renamed" },
                name.as_str(),
            ),
            _ => edit.label(),
        };
        // An XFA form's scripts answer the change: exit and validate scripts of the field, then
        // every calculation (and a reset recalculates). They read the data, so it is brought up
        // to date first. The fields whose exit scripts ran are noted once the edit is kept.
        let mut exited: Vec<String> = Vec::new();
        /// The fields edit `e` (and the edits it batches) gives new values, and whether it
        /// resets the form. `changed`: the fields typed into, whose scripts run. `written`: every
        /// field given a value, typed or set by a script change, in the order the edit applies
        /// them, for sharing among copies, each with the field object a script change named (a
        /// form with duplicate field names); kept apart so script changes run no extra scripts.
        fn collect(e: &Edit, changed: &mut Vec<String>, written: &mut Vec<crate::xfa_form::WrittenField>, reset: &mut bool) {
            match e {
                Edit::SetFieldValue { name, .. } => {
                    changed.push(name.clone());
                    written.push((name.clone(), None));
                }
                Edit::ApplyScriptChanges { changes } => {
                    written.extend(changes.iter().filter(|c| c.value.is_some()).map(|c| (c.name.clone(), c.object)));
                }
                // A reset gives its fields their defaults, in batch order: a named one shares the
                // default it gave; a whole-form one undoes every value the batch gave before it.
                Edit::ResetForm { names } => {
                    *reset = true;
                    match names {
                        Some(names) => written.extend(names.iter().map(|n| (n.clone(), None))),
                        None => written.clear(),
                    }
                }
                Edit::Batch { edits, .. } => edits.iter().for_each(|e| collect(e, changed, written, reset)),
                _ => {}
            }
        }
        let mut changed: Vec<String> = Vec::new();
        let mut written: Vec<crate::xfa_form::WrittenField> = Vec::new();
        let mut reset = false;
        collect(&edit, &mut changed, &mut written, &mut reset);
        // Copies of a field that share one data node (`match="global"`) take the value the edit
        // gave one of them, before every field's value is written into the data (where an
        // unchanged copy would put the old value back) and before scripts read it. Scripts on or
        // off: the binding is the form's, not a script's, so a form without scripts (whose
        // template `xfa::template` leaves out) parses its template once, kept only if a field
        // shares a node, so the edits after skip the parse.
        let shared_tpl = if is_xfa && (!written.is_empty() || matches!(scope_of(&edit), Scope::Form | Scope::Full | Scope::Content)) {
            sharing_template(cx.xfa.clone().or_else(|| doc.xfa_template.clone()), &mut doc.xfa_shared_template, &next)
        } else {
            None
        };
        let mut xfa_skipped = share_bound_values(&mut next, shared_tpl.as_deref().filter(|_| is_xfa), &written, &mut cx)?;
        let sync_skip = |cos: &pdfcraft_cos::Document, skipped: &std::collections::HashSet<pdfcraft_cos::ObjRef>| {
            let mut all = skipped.clone();
            if let Some(tpl) = shared_tpl.as_deref() {
                all.extend(crate::xfa_form::unchanged_shared_copies(cos, tpl, &doc.form, &written));
            }
            all
        };
        if let Some(tpl) = cx.xfa.clone() {
            if is_xfa && matches!(scope_of(&edit), Scope::Form | Scope::Full | Scope::Content) {
                let skip = sync_skip(&next, &xfa_skipped);
                let datasets = &mut cx.xfa_datasets;
                let notes = guard(|| crate::xfa_form::xfa_sync_datasets_except(&mut next, Some(&tpl), datasets, &skip))
                    .unwrap_or_else(|m| Err(format!("writing the XFA data failed unexpectedly ({m})")))
                    .map_err(EditError::Write)?;
                cx.xfa_out.errors.extend(notes);
            }
            if !changed.is_empty() || reset {
                let highlight = cx.highlight();
                let mut run = xfa::XfaRun {
                    page_count: cx.pages,
                    out: &mut cx.xfa_out,
                    datasets: cx.xfa_datasets,
                    ran_away: false,
                    highlight,
                    time_scale: cx.xfa_time_scale,
                    answers: Default::default(),
                    relaid: false,
                    instances_removed: &mut cx.xfa_instances_removed,
                };
                // Every changed field's scripts, then the calculations once (after a reset,
                // only those). The values before the edit tell a click from a value set again.
                let before: std::collections::HashMap<String, Vec<String>> =
                    doc.form.iter().filter(|f| changed.contains(&f.name)).map(|f| (f.name.clone(), f.value.clone())).collect();
                let ran = guard(|| xfa::on_changes(&mut next, &tpl, &changed, &before, &mut run, &mut exited))
                    .unwrap_or_else(|m| Err(format!("the form's scripts failed unexpectedly ({m})")));
                cx.xfa_datasets = run.datasets;
                cx.xfa_ran_away |= run.ran_away;
                cx.xfa_relaid |= run.relaid;
                // A relayout here replaced field objects after sharing ran, so earlier object refs
                // in `xfa_skipped` no longer apply; an earlier relayout in the batch (such as an
                // import before sharing) must not clear exclusions recorded after it.
                if run.relaid {
                    xfa_skipped.clear();
                }
                // The next edit of a batch reads the highlight this one's scripts set.
                // The next XFA run of a batch starts from the page count this one left.
                cx.pages = run.page_count;
                let on = run.highlight;
                cx.set_highlight(on);
                if let Err(e) = ran {
                    cx.xfa_out.errors.push(e);
                }
            }
        }
        // The form's scripts (a check box showing a section) or its new data (a picture) laid
        // it out again, even if a later script then failed: as with text growth below, its
        // pages, widgets and fields were replaced, whether or not the page count changed. The
        // view and undo/redo rebuild them instead of refreshing only field values.
        if cx.xfa_relaid {
            scope = Scope::Full;
        }
        // XFA forms keep their values in the datasets packet too, for Adobe's viewers.
        let mut xfa_notes = Vec::new();
        if is_xfa && matches!(scope_of(&edit), Scope::Form | Scope::Full | Scope::Content) {
            let skip = sync_skip(&next, &xfa_skipped);
            let (tpl, datasets) = (shared_tpl.as_deref().or(cx.xfa.as_deref()), &mut cx.xfa_datasets);
            xfa_notes = guard(|| crate::xfa_form::xfa_sync_datasets_except(&mut next, tpl, datasets, &skip))
                .unwrap_or_else(|m| Err(format!("writing the XFA data failed unexpectedly ({m})")))
                .map_err(EditError::Write)
                .inspect_err(|_| discard_edit_callbacks(&cx))?;
            // Rebuilding from stale data would discard accepted widget values.
            if xfa_notes.is_empty() {
                let reflow = guard(|| xfa::relayout_changed_text(&mut next, tpl, &doc.form))
                    .unwrap_or_else(|m| Err(format!("laying out the XFA text failed unexpectedly ({m})")))
                    .map_err(EditError::Write)
                    .inspect_err(|_| discard_edit_callbacks(&cx))?;
                if let Some(warnings) = reflow {
                    xfa_notes.extend(warnings);
                    // Layout replaces pages and widgets, even if the page count is unchanged.
                    // Undo/redo must rebuild these too instead of refreshing only field values.
                    scope = Scope::Full;
                    rerun_layout_ready(&mut next, &mut cx);
                }
            }
        }
        keep_comments(comments_before, &next).inspect_err(|_| discard_edit_callbacks(&cx))?;
        // Signed documents are only ever saved incrementally: an edit that needs a full rewrite
        // (applying redactions, changing security, sanitizing) would invalidate the signatures.
        // So does any edit to a file rebuilt from object headers: it has no chain to append to.
        // Deleted pages remain in earlier incremental revisions (#3407), so rewrite
        // unsigned files in full. Signed files must retain their signed bytes.
        if !signed && deletes_pages(&edit) {
            next.require_full_save();
        }
        let rewrites = |c: &pdfcraft_cos::Document| c.full_save_required() || c.encryption_changed();
        if signed && ((rewrites(&next) && !rewrites(&editor.cos)) || (next.is_modified() && next.revisions().is_empty())) {
            discard_edit_callbacks(&cx);
            return Err(EditError::SignedRewrite(edit.label().to_string()));
        }
        // A damaged page tree the editor walks like the viewer can still be written so that the
        // viewer reads another number of pages from it (a page that loses its place in the tree):
        // the page edit is refused before it is kept. Counted from the pages shown when the edit
        // began (`doc.info`, refreshed only once the edit is kept), not from `cx.pages`, which an
        // XFA run of the edit moves to the page count its layout left.
        // The bytes written for the check are what the refresh below would write again, so a full
        // refresh takes them over instead of writing the file a second time.
        let mut checked_bytes = None;
        if let Some(expected) = pages_after(&edit, doc.info.pages.len()) {
            let written = write_incremental(&next, &SaveOptions::default()).map_err(|e| EditError::Write(e.to_string()));
            let written = Arc::new(written.inspect_err(|_| discard_edit_callbacks(&cx))?);
            let read = pdfcraft_render::page_count(written.clone(), doc.password.as_deref());
            page_count_after(&edit, expected, read).inspect_err(|_| discard_edit_callbacks(&cx))?;
            checked_bytes = Some(written);
        }
        let mut notices = edit_notices(&edit, &editor.cos, &next);
        // Places applied redactions left that still hold the removed text, and what became of
        // the PDF/A or PDF/UA identification in the XMP they removed: said, not silent.
        notices.extend(cx.redaction_elsewhere.filter(|e| e.total() > 0 || e.unsearched).map(EditNotice::RedactionElsewhere));
        if cx.redaction_identification != pdfcraft_redact::Identification::default() {
            notices.push(EditNotice::RedactionIdentification(cx.redaction_identification));
        }
        let previous = std::mem::replace(&mut editor.cos, next);
        let keys = keys_after(&edit).unwrap_or_else(|| editor.keys.clone());
        let previous_keys = std::mem::replace(&mut editor.keys, keys);
        editor.undo.push((label, previous, previous_keys, scope, editor.redaction_lineage.clone(), crate::HistoryStep::next()));
        if editor.undo.len() > MAX_UNDO {
            editor.undo.remove(0);
        }
        editor.redo.clear();
        Self::adopt_keys(doc);
        let refreshed = guard(|| match checked_bytes {
            Some(bytes) if scope == Scope::Full => Self::refresh_written(doc, bytes),
            _ if scope == Scope::Content => Self::refresh_content(doc, Some(&edit)),
            _ => Self::refresh_scoped(doc, scope),
        })
        .unwrap_or_else(|m| Err(EditError::Reopen(m)));
        if let Err(e) = refreshed {
            discard_edit_callbacks(&cx);
            // Roll back: the edit produced something we cannot display.
            if let Some(ed) = doc.editor.as_mut()
                && let Some((_, prev, keys, _, lineage, _)) = ed.undo.pop()
            {
                ed.cos = prev;
                ed.keys = keys;
                ed.redaction_lineage = lineage;
            }
            Self::adopt_keys(doc);
            if !matches!(guard(|| Self::refresh(doc)), Ok(Ok(()))) {
                Self::show_released(doc);
            }
            return Err(e);
        }
        doc.dirty = true;
        if let Ok(mut runtime) = doc.js_runtime.lock() {
            runtime.sync_field_ids(doc.form.iter().map(|f| crate::js::field_object_id(f.obj)));
        }
        doc.generation += 1;
        doc.content_generation += 1;
        if crate::history::applies_redactions(&edit)
            && let Some(editor) = doc.editor.as_mut()
        {
            Arc::make_mut(&mut editor.redaction_lineage).push(doc.generation);
        }
        doc.edit_notices = notices;
        // Only this edit's exits are skipped on the next focus loss: one an earlier change ran is
        // no reason to skip a later one.
        doc.xfa_exited.clear();
        doc.xfa_exited.extend(exited);
        if !cx.xfa_removed.is_empty() {
            let removed: Vec<String> = cx.xfa_removed.iter().map(|n| format!("{XFA_REMOVED_PREFIX}{n}")).collect();
            doc.xfa_warnings.retain(|w| w.starts_with(XFA_REMOVED_PREFIX));
            note_warnings(&mut doc.xfa_warnings, &removed);
            note_warnings(&mut doc.info.warnings, &removed);
        }
        note_warnings(&mut doc.xfa_warnings, &xfa_notes);
        let notes = doc.xfa_warnings.clone();
        note_warnings(&mut doc.info.warnings, &notes);
        if let Some(js) = cx.js {
            doc.js_output.append(js.output);
        }
        doc.record_xfa_removals(cx.xfa_instances_removed);
        take_xfa_output(doc, cx.xfa_out, cx.xfa_ran_away);
        Ok(cx.prepared)
    }

    /// Undo the last edit of document `id`, keeping it for [`Session::redo`]. Returns its label.
    pub fn undo(&mut self, id: DocId) -> Result<Label, EditError> {
        let doc = self.doc_mut(id)?;
        let editor = doc.editor.as_mut().ok_or(EditError::NothingToUndo)?;
        let (label, prev, keys, scope, lineage, step) = editor.undo.pop().ok_or(EditError::NothingToUndo)?;
        let current = std::mem::replace(&mut editor.cos, prev);
        let current_keys = std::mem::replace(&mut editor.keys, keys);
        let current_lineage = std::mem::replace(&mut editor.redaction_lineage, lineage);
        editor.redo.push((label.clone(), current, current_keys, scope, current_lineage, step));
        Self::adopt_keys(doc);
        let refreshed = guard(|| Self::refresh_restored(doc, scope)).unwrap_or_else(|m| Err(EditError::Reopen(m)));
        if let Err(e) = refreshed {
            if let Some(ed) = doc.editor.as_mut()
                && let Some((label, current, current_keys, scope, current_lineage, step)) = ed.redo.pop()
            {
                let prev = std::mem::replace(&mut ed.cos, current);
                let keys = std::mem::replace(&mut ed.keys, current_keys);
                let lineage = std::mem::replace(&mut ed.redaction_lineage, current_lineage);
                ed.undo.push((label, prev, keys, scope, lineage, step));
            }
            Self::adopt_keys(doc);
            if !matches!(guard(|| Self::refresh(doc)), Ok(Ok(()))) {
                Self::show_released(doc);
            }
            return Err(e);
        }
        doc.edit_notices.clear();
        Self::sync_dirty(doc);
        if let Some(editor) = doc.editor.as_ref()
            && let Some((_, previous, ..)) = editor.redo.last()
        {
            sync_script_history(doc, previous, &editor.cos);
        }
        // The change whose exit ran is undone (or redone without its scripts): skip no exit.
        doc.xfa_exited.clear();
        doc.generation += 1;
        doc.content_generation += 1;
        Ok(label)
    }

    /// Redo the last edit of document `id` that [`Session::undo`] took back. Returns its label.
    pub fn redo(&mut self, id: DocId) -> Result<Label, EditError> {
        let doc = self.doc_mut(id)?;
        let editor = doc.editor.as_mut().ok_or(EditError::NothingToRedo)?;
        let (label, next, keys, scope, lineage, step) = editor.redo.pop().ok_or(EditError::NothingToRedo)?;
        let current = std::mem::replace(&mut editor.cos, next);
        let current_keys = std::mem::replace(&mut editor.keys, keys);
        let current_lineage = std::mem::replace(&mut editor.redaction_lineage, lineage);
        editor.undo.push((label.clone(), current, current_keys, scope, current_lineage, step));
        Self::adopt_keys(doc);
        let refreshed = guard(|| Self::refresh_restored(doc, scope)).unwrap_or_else(|m| Err(EditError::Reopen(m)));
        if let Err(e) = refreshed {
            if let Some(ed) = doc.editor.as_mut()
                && let Some((label, current, current_keys, scope, current_lineage, step)) = ed.undo.pop()
            {
                let next = std::mem::replace(&mut ed.cos, current);
                let keys = std::mem::replace(&mut ed.keys, current_keys);
                let lineage = std::mem::replace(&mut ed.redaction_lineage, current_lineage);
                ed.redo.push((label, next, keys, scope, lineage, step));
            }
            Self::adopt_keys(doc);
            if !matches!(guard(|| Self::refresh(doc)), Ok(Ok(()))) {
                Self::show_released(doc);
            }
            return Err(e);
        }
        doc.edit_notices.clear();
        Self::sync_dirty(doc);
        if let Some(editor) = doc.editor.as_ref()
            && let Some((_, previous, ..)) = editor.undo.last()
        {
            sync_script_history(doc, previous, &editor.cos);
        }
        // The change whose exit ran is undone (or redone without its scripts): skip no exit.
        doc.xfa_exited.clear();
        doc.generation += 1;
        doc.content_generation += 1;
        Ok(label)
    }

    /// Unsaved when the working graph is not the last opened or saved file. Undo back to that
    /// file is clean; undo past a later save is not, because the restored snapshot's own base
    /// is an earlier revision.
    pub(super) fn sync_dirty(doc: &mut Document) {
        doc.dirty = doc.editor.as_ref().is_some_and(|e| e.unsaved_file || e.cos.is_modified() || !Arc::ptr_eq(e.cos.bytes(), &e.saved));
    }

    /// Use the current state's password for viewing (protection edits change it).
    pub(super) fn adopt_keys(doc: &mut Document) {
        if let Some(e) = doc.editor.as_ref() {
            doc.password = e.keys.render.clone();
            doc.config.password = e.keys.render.as_deref().map(Arc::from);
        }
    }

    /// [`Self::refresh_scoped`] for a graph undo or redo just brought back. The history survives a
    /// full save, which renumbers the objects, so the graph may name the layers by other numbers
    /// than the open document's: the user's layer choices then follow their layers by name, as
    /// after the save itself, and the layer list is read again whatever `scope` was.
    fn refresh_restored(doc: &mut Document, scope: Scope) -> Result<(), EditError> {
        let renumbered =
            !doc.info.layers.is_empty() && doc.editor.as_ref().is_some_and(|e| layer_ids(&e.cos).iter().ne(doc.info.layers.iter().map(|l| &l.id)));
        if renumbered { Self::refresh_renumbered(doc) } else { Self::refresh_scoped(doc, scope) }
    }

    /// Rebuild the working bytes and the view data that `scope` may have changed. Metadata edits
    /// keep the renderer; other scopes also replace it.
    /// Comment and form edits skip the full re-inspection (seconds on very large files): the
    /// comment list and field values are re-read from the object graph instead.
    fn refresh_scoped(doc: &mut Document, scope: Scope) -> Result<(), EditError> {
        if scope == Scope::Full || doc.info.encrypted != doc.editor.as_ref().is_some_and(|e| e.cos.output_handler().is_some()) {
            return Self::refresh(doc);
        }
        if scope == Scope::Content {
            return Self::refresh_content(doc, None);
        }
        if scope == Scope::Links {
            return Self::refresh_links(doc);
        }
        // 3D annotations' indexes are /Annots positions too. A comment edit (or its undo) that adds
        // or removes a 3D annotation changes which models there are: inspect again.
        if scope == Scope::Comments && doc.editor.as_ref().is_some_and(|e| !reindex_annots_3d(&mut doc.info.annots_3d, &e.cos)) {
            return Self::refresh(doc);
        }
        // Metadata edits keep the renderer, which holds the working file anyway.
        if scope != Scope::Metadata {
            Self::release_working(doc);
        }
        let Some(editor) = doc.editor.as_mut() else { return Ok(()) };
        // Comment edits, and form edits (a script may change annotation properties), may change
        // annotation dictionaries, invalidating cached appearances.
        if matches!(scope, Scope::Comments | Scope::Form) {
            editor.appearances.clear();
        }
        let bytes = if editor.cos.is_modified() {
            Arc::new(write_incremental(&editor.cos, &SaveOptions::default()).map_err(|e| EditError::Write(e.to_string()))?)
        } else {
            editor.cos.bytes().clone()
        };
        if scope == Scope::Metadata {
            for (field, value) in info_fields(&mut doc.info, &editor.cos) {
                *field = value;
            }
            doc.info.custom = pdfcraft_organize::custom_info(&editor.cos);
            doc.info.file_size = bytes.len();
            #[cfg(test)]
            check_refresh_panic();
            if !doc.signatures.is_empty() {
                let mut signatures = editor_signatures(editor, &bytes, &doc.trust, &doc.sig_cache);
                // The display copy is kept for a metadata edit, and so are its marks, unless the
                // edit changed a verdict (a certification can forbid it): the page then draws the
                // new one.
                if !carry_verdict_marks(&doc.signatures, &mut signatures) {
                    doc.display = display_bytes(Some(editor), &bytes, &mut signatures, &doc.captions);
                    doc.renderer = RenderPool::new(doc.display.clone(), render_threads(), display_config(&doc.config));
                }
                doc.signatures = Arc::new(signatures);
            }
            doc.bytes = bytes;
            return Ok(());
        }
        let mut form = pdfcraft_forms::fields(&editor.cos);
        xfa::mark_script_buttons(&editor.cos, &mut form);
        let form = Arc::new(form);
        match scope {
            Scope::Metadata => return Ok(()),
            Scope::Comments => {
                doc.info.annotations = comment_list(&editor.cos);
                // Link indexes are positions in /Annots, so comment insertion/deletion can move them.
                doc.links = OnceLock::new();
                // So are 3D annotations' (reindexed above).
            }
            Scope::Form => {
                // PERF: keystroke path, index once. A linear find per field is O(F^2);
                // forms reach 10k fields.
                let mut by_name = std::collections::HashMap::with_capacity(form.len());
                for x in form.iter() {
                    // First match wins (do not simplify to collect: it keeps the last).
                    by_name.entry(x.name.as_str()).or_insert(x);
                }
                for f in &mut doc.info.fields {
                    if let Some(ff) = by_name.get(f.name.as_str()) {
                        f.value = match ff.kind {
                            pdfcraft_forms::FieldKind::CheckBox | pdfcraft_forms::FieldKind::Radio => {
                                Some(ff.value.first().cloned().unwrap_or_else(|| "Off".into()))
                            }
                            _ if ff.value.is_empty() => None,
                            _ => Some(ff.value.join(", ")),
                        };
                    }
                }
            }
            Scope::Links => return Self::refresh_links(doc),
            // Handled above; kept as a full refresh so the match stays total.
            Scope::Full => return Self::refresh(doc),
            // Handled above (content-only refresh); the arm keeps the match total.
            Scope::Content => return Self::refresh_content(doc, None),
        }
        doc.info.file_size = bytes.len();
        doc.form = form;
        let mut signatures = if doc.signatures.is_empty() { Vec::new() } else { editor_signatures(editor, &bytes, &doc.trust, &doc.sig_cache) };
        doc.display = display_bytes(Some(editor), &bytes, &mut signatures, &doc.captions);
        doc.signatures = Arc::new(signatures);
        doc.renderer = RenderPool::new(doc.display.clone(), render_threads(), display_config(&doc.config));
        doc.bytes = bytes;
        Ok(())
    }

    /// Which derived lists a content-only edit can change: added content (`None`, from
    /// undo/redo, re-reads both: always correct, rarely paid).
    pub(crate) fn content_refresh_lists(edit: Option<&Edit>) -> (bool, bool) {
        if let Some(Edit::Batch { edits, .. }) = edit {
            // A batch of content edits (from a script, say) changes what its parts change.
            return edits.iter().fold((false, false), |(added, marks), part| {
                let (a, m) = Self::content_refresh_lists(Some(part));
                (added || a, marks || m)
            });
        }
        let touches_added = edit.is_none_or(|e| {
            matches!(
                e,
                Edit::AddText { .. }
                    | Edit::AddImage { .. }
                    | Edit::UpdateContent { .. }
                    | Edit::DeleteContent { .. }
                    | Edit::ReplaceImage { .. }
                    | Edit::PasteContent { .. }
                    | Edit::EditPageImage { .. }
            ) || matches!(e, Edit::MoveObjects { objects, .. } | Edit::DeleteObjects { objects, .. } if objects.iter().any(|o| o.kind == ObjectKind::Added))
        });
        let touches_marks = edit.is_none_or(|e| {
            matches!(
                e,
                Edit::AddHeaderFooter { .. }
                    | Edit::UpdateHeaderFooter { .. }
                    | Edit::AddWatermark { .. }
                    | Edit::AddBackground { .. }
                    | Edit::AddPrinterMarks { .. }
                    | Edit::RemoveMarks { .. }
                    | Edit::RemoveBates
            )
        });
        (touches_added, touches_marks)
    }

    /// Rebuild working bytes, display bytes and renderer after a content-only edit: page
    /// content streams, resources and added content/marks. The page tree, annotations, form
    /// fields, links, outline and fonts are unchanged, so the full re-inspection (seconds on
    /// very large files) is skipped. `edit` selects which derived lists are re-read (`None`,
    /// from undo/redo, re-reads both: always correct, rarely paid). The cached display
    /// appearances are kept: content edits leave every annotation dictionary alone.
    fn refresh_content(doc: &mut Document, edit: Option<&Edit>) -> Result<(), EditError> {
        Self::release_working(doc);
        sync_xfa_state(doc);
        let Some(editor) = doc.editor.as_mut() else { return Ok(()) };
        let bytes = if editor.cos.is_modified() {
            Arc::new(write_incremental(&editor.cos, &SaveOptions::default()).map_err(|e| EditError::Write(e.to_string()))?)
        } else {
            editor.cos.bytes().clone()
        };
        // The edit must still leave a file the viewer can open; anything else rolls back above.
        pdfcraft_render::check_pages(bytes.clone(), doc.password.as_deref(), doc.info.pages.len()).map_err(|e| EditError::Reopen(e.to_string()))?;
        let (touches_added, touches_marks) = Self::content_refresh_lists(edit);
        if touches_added || touches_marks {
            doc.marker_scan = OnceLock::new();
        }
        doc.info.file_size = bytes.len();
        let mut signatures = if doc.signatures.is_empty() { Vec::new() } else { editor_signatures(editor, &bytes, &doc.trust, &doc.sig_cache) };
        doc.display = display_bytes(Some(editor), &bytes, &mut signatures, &doc.captions);
        doc.signatures = Arc::new(signatures);
        doc.renderer = RenderPool::new(doc.display.clone(), render_threads(), display_config(&doc.config));
        doc.bytes = bytes;
        doc.fonts_stale = true;
        Ok(())
    }

    /// Let go of the working file before the next one is written (gap 13). The working file is
    /// the original plus one appended revision, so on a 1 GiB file keeping the old one (in the
    /// working bytes, the display bytes and the renderer) while writing the new one held three
    /// copies at once; this keeps two. Until the refresh finishes, the working and display bytes
    /// are the original's (already held by the editor, so free) and the renderer draws nothing.
    /// A failed edit rolls back and refreshes again, which replaces all three; where a refresh
    /// still fails, [`Self::show_released`] draws the original rather than nothing. Save writes
    /// from the editor, never from these.
    pub(crate) fn release_working(doc: &mut Document) {
        let Some(original) = doc.editor.as_ref().map(|e| e.cos.bytes().clone()) else { return };
        // Dropping the pool stops its workers; each lets go of the file when it exits.
        doc.renderer = RenderPool::new_inline(Arc::new(Vec::new()), doc.config.clone());
        doc.display = original.clone();
        doc.bytes = original;
        // The page shows the original's own artwork again, so nothing counts as drawn, even if
        // the refresh that follows fails.
        if doc.signatures.iter().any(|s| s.verdict_shown) {
            for sig in Arc::make_mut(&mut doc.signatures) {
                sig.verdict_shown = false;
            }
        }
        #[cfg(test)]
        check_refresh_panic();
    }

    /// After a refresh failed: draw the display bytes it left (the original, once released),
    /// so the page still shows a document.
    pub(super) fn show_released(doc: &mut Document) {
        doc.renderer = RenderPool::new(doc.display.clone(), render_threads(), display_config(&doc.config));
    }

    /// Rebuild working bytes, inspection and renderer from the current edit state.
    pub(crate) fn refresh(doc: &mut Document) -> Result<(), EditError> {
        Self::refresh_with_indexes(doc, true, true, false, None)
    }

    /// [`Self::refresh`] for bytes already written from the editor's current state (what a page
    /// edit's check wrote and read), which are not written again.
    fn refresh_written(doc: &mut Document, written: Arc<Vec<u8>>) -> Result<(), EditError> {
        Self::refresh_with_indexes(doc, true, true, false, Some(written))
    }

    /// [`Self::refresh`] after a full rewrite renumbered the objects: the user's layer choices
    /// follow their layers to the new numbers instead of being looked up by the old ones.
    pub(super) fn refresh_renumbered(doc: &mut Document) -> Result<(), EditError> {
        Self::refresh_with_indexes(doc, true, true, true, None)
    }

    /// Reinspect a link edit while preserving the page-content marker scan cache.
    fn refresh_links(doc: &mut Document) -> Result<(), EditError> {
        Self::refresh_with_indexes(doc, false, true, false, None)
    }

    /// `written` are the editor's current bytes when the caller has them already.
    fn refresh_with_indexes(
        doc: &mut Document,
        invalidate_markers: bool,
        invalidate_links: bool,
        renumbered: bool,
        written: Option<Arc<Vec<u8>>>,
    ) -> Result<(), EditError> {
        #[cfg(test)]
        crate::record_full_refresh();
        // A full refresh may follow structural or annotation changes: cached appearances
        // may be stale, so they are rebuilt below.
        if let Some(editor) = doc.editor.as_mut() {
            editor.appearances.clear();
        }
        Self::release_working(doc);
        sync_xfa_state(doc);
        let Some(editor) = doc.editor.as_mut() else { return Ok(()) };
        let bytes = if let Some(written) = written {
            written
        } else if editor.cos.is_modified() {
            Arc::new(write_incremental(&editor.cos, &SaveOptions::default()).map_err(|e| EditError::Write(e.to_string()))?)
        } else {
            editor.cos.bytes().clone()
        };
        let info = inspect(bytes.clone(), doc.password.as_deref()).map_err(|e| EditError::Reopen(e.to_string()))?;
        // Keep the user's layer choices where the layers still exist.
        let mut info = info;
        if renumbered {
            carry_renumbered_layer_choices(&doc.info.layers, &mut info.layers);
            // The renderer's overrides name the layers by their numbers too.
            if !doc.config.layers.is_empty() || info.layers.iter().any(|l| l.visible != l.initial) {
                doc.config.layers = Arc::new(info.layers.iter().map(|l| (l.id.0 as i32, l.id.1 as i32, l.visible)).collect());
            }
        } else {
            for l in &mut info.layers {
                if let Some(old) = doc.info.layers.iter().find(|o| o.id == l.id) {
                    l.visible = old.visible;
                }
            }
        }
        note_warnings(&mut info.warnings, &doc.xfa_warnings);
        // As in `build_document`: the inspection reads only `/Info`, so fields stated only in XMP
        // are filled in again after every full refresh.
        for (field, value) in info_fields(&mut info, &editor.cos) {
            if field.is_none() {
                *field = value;
            }
        }
        doc.info = info;
        doc.config.print_layers = print_preview_layers(Some(&editor.cos), &doc.info.layers);
        doc.fonts_stale = true;
        let mut form = pdfcraft_forms::fields(&editor.cos);
        xfa::mark_script_buttons(&editor.cos, &mut form);
        doc.form = Arc::new(form);
        if invalidate_markers {
            doc.marker_scan = OnceLock::new();
        }
        if invalidate_links {
            doc.links = OnceLock::new();
        }
        let mut signatures = editor_signatures(editor, &bytes, &doc.trust, &doc.sig_cache);
        doc.display = display_bytes(Some(editor), &bytes, &mut signatures, &doc.captions);
        doc.signatures = Arc::new(signatures);
        doc.renderer = RenderPool::new(doc.display.clone(), render_threads(), display_config(&doc.config));
        doc.bytes = bytes;
        Ok(())
    }
}

/// Moves each listed 3D annotation to its current `/Annots` position, after comments were added
/// or removed around it. `false`, leaving `list` as it was, when the pages no longer show the
/// same 3D annotations on the same pages (one was added, deleted, moved, or another put in its
/// place, which its `/Rect` tells): the caller then inspects the file again. A model without a
/// usable `/Rect` can't be told apart, so it too is inspected again.
fn reindex_annots_3d(list: &mut [pdfcraft_render::Annot3d], cos: &pdfcraft_cos::Document) -> bool {
    let Ok(now) = pdfcraft_annot::shown_model_3d_positions(cos) else { return false };
    let same = |a: &pdfcraft_render::Annot3d, n: &pdfcraft_annot::Shown3d| a.page == n.page && n.rect.is_some_and(|r| r.map(|v| v as f32) == a.rect);
    if now.len() != list.len() || !list.iter().zip(&now).all(|(a, n)| same(a, n)) {
        return false;
    }
    for (a, n) in list.iter_mut().zip(&now) {
        a.index = n.index;
    }
    true
}

/// [`Scope::Comments`] when `edit` was an import that changed nothing but comments, so that the
/// refresh of a comment edit shows all of it (`before`: the document it ran on, `after`: with the
/// import). `None`, which leaves the scope as it was, whenever that is not certain:
/// - an import inside a batch, whose other edits change what they change, and not always in an
///   object: document properties can go into the trailer;
/// - one into an XFA form, which is synchronised with its data once the edit has run;
/// - one that changed more than comments ([`changed_comments_alone`]): it set a field, or a comment
///   brought a layer, an attached file, a link or a form field along.
fn scope_of_import(edit: &Edit, is_xfa: bool, before: &pdfcraft_cos::Document, after: &pdfcraft_cos::Document) -> Option<Scope> {
    (matches!(edit, Edit::ImportData { .. }) && !is_xfa && changed_comments_alone(before, after)).then_some(Scope::Comments)
}

/// Whether the objects of `after`, a copy of `before` that was edited, differ from it in comments
/// alone. Each object that differs is one of these:
/// - a new object, which counts where a page that changed lists it, and is no annotation other
///   than a comment or a pop-up (a page that did not change may list its number too), and no
///   reference to another object: the comment list does not read a comment or a pop-up behind one
///   as the inspection does;
/// - a comment or a pop-up that is another comment or pop-up now, with the annotations it had if
///   it had any;
/// - a page of which nothing changed but the comments and pop-ups among its annotations
///   ([`differ_in_comments`]).
///
/// A comment that attaches a file (`/Subtype /FileAttachment`, with or without the file) is none of
/// these, before or after, changed or listed: the Attachments list tells such a file by its
/// comment's place on the page, so it is read from the whole document.
///
/// The objects read are those with unsaved edits, this edit's and earlier ones, and the annotations
/// of the pages that changed: the cost follows the edits and not the size of the document. What is
/// no object is not compared (the trailer, the encryption, the notes on repairs): an import writes
/// none of it but the notes, which are not kept from an inspection. `false` when no object differs,
/// or when `after` is not such a copy (another file, or without an edit that `before` has): then
/// the unsaved edits do not tell what changed.
fn changed_comments_alone(before: &pdfcraft_cos::Document, after: &pdfcraft_cos::Document) -> bool {
    use pdfcraft_cos::Object;
    if !Arc::ptr_eq(before.bytes(), after.bytes()) || !before.modified_objects().into_iter().all(|num| after.is_edited(num)) {
        return false;
    }
    let (mut changed, mut comments) = (false, std::collections::HashSet::new());
    for num in after.modified_objects() {
        // A freed object has no generation now: it had one before.
        let Some(generation) = after.accepted_generations(num).into_iter().chain(before.accepted_generations(num)).next() else { continue };
        let object = pdfcraft_cos::ObjRef::new(num, generation);
        let (was, is) = (before.get(object), after.get(object));
        // A copy shares the objects it did not edit.
        if Arc::ptr_eq(&was, &is) || was == is {
            continue;
        }
        changed = true;
        let alone = match (listed(before, &was), listed(after, &is)) {
            (Listed::Attachment, _) | (_, Listed::Attachment) => false,
            (Listed::Comment, Listed::Comment) => was.as_dict().map(|d| d.get(b"Annots")) == is.as_dict().map(|d| d.get(b"Annots")),
            // A page that did not change may list a new object's number, as an entry that led
            // nowhere, and that page is not read here. A link or a form field there is in lists
            // that the comment refresh does not read. (A comment there is on two pages: not told.)
            (_, now) if matches!(*was, Object::Null) => {
                !matches!(*is, Object::Ref(_)) && (!matches!(now, Listed::Other) || is.as_dict().is_none_or(|d| !d.contains(b"Subtype")))
            }
            (Listed::Comment, _) => false,
            (Listed::Unsure | Listed::Other, _) => differ_in_comments(before, &was, after, &is, &mut comments),
        };
        if !alone {
            return false;
        }
    }
    changed
}

/// What an object is as an entry of a page's annotations.
enum Listed {
    /// A comment, or a pop-up, to both readers of the comments: the inspection of the whole file,
    /// and the comment list that the refresh of a comment edit reads.
    Comment,
    /// A comment that attaches a file.
    Attachment,
    /// A comment to one of the two readers, or perhaps: they differ on a `/Subtype` behind a
    /// reference and on a `/Type` that is not `/Annot`, and a stream should be no annotation. A font
    /// and a drawn form are among these, which are no entries.
    Unsure,
    /// Anything else: a link, a form field or the child of one (also with the subtype of a
    /// comment or of a pop-up), a 3D model, an entry that is no annotation at all.
    Other,
}

fn listed(cos: &pdfcraft_cos::Document, object: &pdfcraft_cos::Object) -> Listed {
    // By the object's own entries.
    fn alone(cos: &pdfcraft_cos::Document, object: &pdfcraft_cos::Object) -> Listed {
        let Some(d) = object.as_dict() else { return Listed::Other };
        let subtype = d.get(b"Subtype").map(|s| cos.resolve(s));
        let Some(name) = subtype.as_deref().and_then(|s| s.as_name()) else { return Listed::Other };
        let written_out = matches!(object, pdfcraft_cos::Object::Dict(_))
            && d.name(b"Subtype").is_some()
            && d.get(b"Type").is_none_or(|t| t.as_name() == Some(b"Annot".as_slice()));
        match name {
            b"FileAttachment" => Listed::Attachment,
            name if name != b"Popup" && !pdfcraft_annot::is_comment_subtype(&String::from_utf8_lossy(name)) => Listed::Other,
            _ if !written_out => Listed::Unsure,
            // A field, or the child of one: a comment has no `/Parent`, and a pop-up's is its comment.
            _ if d.contains(b"FT") || (name != b"Popup" && d.contains(b"Parent")) => Listed::Other,
            _ => Listed::Comment,
        }
    }
    let parent = || object.as_dict().and_then(|d| d.get(b"Parent")).map(|parent| cos.resolve(parent));
    match alone(cos, object) {
        // A pop-up whose `/Parent` is there and is neither a comment nor one the readers differ on
        // may be the child of a form field, and have its type from there.
        Listed::Comment if parent().is_some_and(|parent| parent.as_dict().is_some() && matches!(alone(cos, &parent), Listed::Other)) => Listed::Other,
        listed => listed,
    }
}

/// Whether `was` (of `before`) and `is` (of `after`) are one page of which only the annotation
/// list changed, and the two lists differ in comments and pop-ups alone.
///
/// The other entries are the same at the same places: the refresh of a comment edit does not read
/// them again, and an import can change them. A comment of a PDF may name a link or a form field as
/// its pop-up, which is copied or replaced with it; a form field that a page holds as a bare
/// dictionary becomes an object; a new object can take the number of an entry that led nowhere;
/// and a comment that replaces one of the same name takes that one's pop-up off the list, which
/// moves what follows, and a link is told by its place.
///
/// Each comment and pop-up that `is` lists was on this page or is a new object, and is on no other
/// page that changed (`comments` takes them, by the reference that the list has): a comment of a PDF
/// may name a comment of another page as its pop-up, and then the comment list of a comment edit has
/// it on both pages where the inspection has it once. Neither list has a comment that attaches a
/// file, or one the two readers of comments differ on.
fn differ_in_comments(
    before: &pdfcraft_cos::Document,
    was: &pdfcraft_cos::Object,
    after: &pdfcraft_cos::Document,
    is: &pdfcraft_cos::Object,
    comments: &mut std::collections::HashSet<pdfcraft_cos::ObjRef>,
) -> bool {
    use pdfcraft_cos::{Document, ObjRef, Object};
    // Of `list`: the comments and pop-ups that are objects, and the entries that are neither, each
    // with its place, as the list has it (a reference, or the dictionary itself) and whether it
    // leads to an object. `None` with a comment that attaches a file or that the readers differ on.
    type Entries = (Vec<ObjRef>, Vec<(usize, Object, bool)>);
    fn entries(cos: &Document, list: Option<&Object>) -> Option<Entries> {
        let list = list.map(|list| cos.resolve(list));
        let (mut comments, mut beside) = (Vec::new(), Vec::new());
        for (place, entry) in list.as_deref().and_then(Object::as_array).into_iter().flatten().enumerate() {
            let object = cos.resolve(entry);
            match listed(cos, &object) {
                Listed::Attachment | Listed::Unsure => return None,
                Listed::Comment => comments.extend(entry.as_ref()),
                Listed::Other => beside.push((place, entry.clone(), matches!(*object, Object::Null))),
            }
        }
        Some((comments, beside))
    }
    let (Object::Dict(was), Object::Dict(is)) = (was, is) else { return false };
    let (mut rest_was, mut rest_is) = (was.clone(), is.clone());
    let (list_was, list_is) = (rest_was.remove(b"Annots"), rest_is.remove(b"Annots"));
    let (Some(was), Some(is)) = (entries(before, list_was.as_ref()), entries(after, list_is.as_ref())) else { return false };
    let here: std::collections::HashSet<ObjRef> = was.0.into_iter().collect();
    rest_was == rest_is
        && was.1 == is.1
        && is.0.into_iter().all(|comment| (here.contains(&comment) || matches!(*before.get(comment), Object::Null)) && comments.insert(comment))
}

/// After a new layout: the form's `layout:ready` scripts run again, reading its page count, as
/// after a layout its scripts asked for. Not after a script of this edit ran away: the form's
/// scripts turn off once it is done.
fn rerun_layout_ready(next: &mut pdfcraft_cos::Document, cx: &mut EditCtx) {
    if cx.xfa_ran_away {
        return;
    }
    let Some(tpl) = cx.xfa.clone() else { return };
    let highlight = cx.highlight();
    let page_count = pdfcraft_organize::page_count(next).unwrap_or(cx.pages);
    let mut run = xfa::XfaRun {
        page_count,
        out: &mut cx.xfa_out,
        datasets: cx.xfa_datasets,
        ran_away: false,
        highlight,
        time_scale: cx.xfa_time_scale,
        answers: Default::default(),
        relaid: false,
        instances_removed: &mut cx.xfa_instances_removed,
    };
    let ran = guard(|| xfa::on_layout(next, &tpl, &mut run)).unwrap_or_else(|m| Err(format!("the form's scripts failed unexpectedly ({m})")));
    cx.xfa_datasets = run.datasets;
    cx.xfa_ran_away |= run.ran_away;
    cx.xfa_relaid |= run.relaid;
    cx.pages = run.page_count;
    let on = run.highlight;
    cx.set_highlight(on);
    if let Err(e) = ran {
        cx.xfa_out.errors.push(e);
    }
}

/// The optional content groups `cos` lists as layers, in order (what the inspection reads: a group
/// listed twice is one layer, and one that is not a dictionary is none).
fn layer_ids(cos: &pdfcraft_cos::Document) -> Vec<(u32, u16)> {
    let props =
        cos.trailer().get(b"Root").map(|r| cos.resolve(r)).and_then(|r| r.as_dict().and_then(|r| r.get(b"OCProperties").map(|p| cos.resolve(p))));
    let groups = props.as_deref().and_then(|p| p.as_dict()).and_then(|p| p.get(b"OCGs").map(|g| cos.resolve(g)));
    let mut ids: Vec<(u32, u16)> = Vec::new();
    for group in groups.as_deref().and_then(|g| g.as_array()).into_iter().flatten() {
        let Some(id) = group.as_ref().map(|id| (id.num, id.generation)) else { continue };
        if cos.resolve(group).as_dict().is_some() && !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// Give `new`, the layers of a file whose objects were renumbered, the visibility the user chose on
/// `old`. The numbers say nothing across a rewrite (one may now belong to another layer), so each
/// layer is matched by name: the nth layer called so in `new` is the nth one called so in `old`
/// (the writer keeps the `/OCGs` order). A layer with no counterpart keeps the file's own default.
fn carry_renumbered_layer_choices(old: &[pdfcraft_render::Layer], new: &mut [pdfcraft_render::Layer]) {
    let mut seen: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for layer in new {
        let nth = seen.entry(layer.name.as_str()).or_insert(0);
        let counterpart = old.iter().filter(|o| o.name == layer.name).nth(*nth);
        *nth += 1;
        layer.visible = counterpart.map_or(layer.initial, |o| o.visible);
    }
}

/// Hand on what an edit's XFA scripts showed or asked for (`out`), and when one of them ran away,
/// turn the form's scripts off and say so.
fn take_xfa_output(doc: &mut Document, out: js::JsOutput, ran_away: bool) {
    doc.js_output.append(out);
    if ran_away {
        doc.xfa_template = None;
        doc.xfa_scripts_off = true;
        doc.js_output.errors.push(XFA_SCRIPTS_OFF.into());
    }
}

/// What `edit`, taking `prev` to `next`, wants said: never silent (app-agents.md rule 13).
fn edit_notices(edit: &Edit, prev: &pdfcraft_cos::Document, next: &pdfcraft_cos::Document) -> Vec<EditNotice> {
    // What it drew with `?` (a value or comment text its font can't draw, stored as typed).
    let mut notices: Vec<EditNotice> = if matches!(scope_of(edit), Scope::Form | Scope::Comments | Scope::Full) {
        crate::doc_state::guard_logged("listing undrawn text", || undrawn_notices(prev, next))
            .unwrap_or_default()
            .into_iter()
            .map(EditNotice::Undrawn)
            .collect()
    } else {
        Vec::new()
    };
    // Pages whose own white backdrop Remove background couldn't turn back on.
    if matches!(edit, Edit::RemoveMarks { kind: MarkKind::Background }) {
        let pages = crate::doc_state::guard_logged("listing the backdrops left on", || pdfcraft_edit::backdrops_left_off(next)).unwrap_or_default();
        if !pages.is_empty() {
            notices.push(EditNotice::BackdropsLeftOff { pages });
        }
    }
    notices
}

#[cfg(test)]
mod page_count_tests {
    use super::{Edit, page_count_after, pages_after};
    use crate::EditError;

    /// The page edits whose page count is checked after the edit, and what they leave: rotating,
    /// boxes, moving and reversing keep every page; deleting takes the distinct pages that exist.
    #[test]
    fn page_edits_say_how_many_pages_they_leave() {
        let rotate = Edit::RotatePages { pages: vec![0, 1], degrees: 90 };
        assert_eq!(pages_after(&rotate, 13), Some(13));
        assert_eq!(pages_after(&Edit::MovePages { pages: vec![2], to: 0 }, 13), Some(13));
        assert_eq!(pages_after(&Edit::ReversePages { pages: vec![0, 1, 2] }, 13), Some(13));
        assert_eq!(pages_after(&Edit::DeletePages { pages: vec![12, 12, 3, 40] }, 13), Some(11), "twice and past the end count once and not at all");
        assert_eq!(pages_after(&Edit::SetInfo { key: "Title".into(), value: "t".into() }, 13), None);
    }

    /// A batch is checked like the page edits in it, in the order they run: one rotation alone in
    /// a batch keeps every page, a deletion after another counts from what the first one left, and
    /// the members that don't edit pages keep the count. A batch with no page edit, or with one
    /// whose result needs another document to tell, has no count to check.
    #[test]
    fn a_batch_of_page_edits_says_how_many_pages_it_leaves() {
        let batch = |edits: Vec<Edit>| Edit::Batch { label: "b".into(), edits };
        let info = || Edit::SetInfo { key: "Title".into(), value: "t".into() };
        assert_eq!(pages_after(&batch(vec![Edit::RotatePages { pages: vec![0], degrees: 90 }]), 13), Some(13));
        let deletes = batch(vec![info(), Edit::DeletePages { pages: vec![12] }, Edit::DeletePages { pages: vec![11, 12] }]);
        assert_eq!(pages_after(&deletes, 13), Some(11), "the second deletion sees 12 pages, so page 12 is past the end");
        assert_eq!(pages_after(&batch(vec![batch(vec![Edit::DeletePages { pages: vec![0] }])]), 13), Some(12), "nested");
        assert_eq!(pages_after(&batch(vec![info()]), 13), None);
        let insert = Edit::InsertBlankPage { at: 0, width: 100.0, height: 100.0 };
        assert_eq!(pages_after(&batch(vec![insert, Edit::RotatePages { pages: vec![0], degrees: 90 }]), 13), None);
    }

    /// Only a written result that reads with another page count is called a damaged page tree;
    /// one that doesn't read at all (a parser crash, an unreadable tree, unsupported encryption)
    /// is refused as a result that can't be opened, with the reader's own reason.
    #[test]
    fn only_another_page_count_is_called_a_damaged_page_tree() {
        let rotate = Edit::RotatePages { pages: vec![0], degrees: 90 };
        assert!(page_count_after(&rotate, 13, Ok(13)).is_ok());
        match page_count_after(&rotate, 13, Ok(12)) {
            Err(EditError::Invalid(m)) => assert!(m.contains("page tree is damaged") && m.contains("other than 13 page(s)"), "{m}"),
            other => panic!("{other:?}"),
        }
        let unread = [
            pdfcraft_render::OpenError::Invalid("the parser crashed: boom".into()),
            pdfcraft_render::OpenError::Invalid("no readable page tree or cross-reference data was found".into()),
            pdfcraft_render::OpenError::Unsupported("encryption not supported: x".into()),
        ];
        for e in unread {
            let said = e.to_string();
            match page_count_after(&rotate, 13, Err(e)) {
                Err(EditError::Reopen(m)) => assert!(m == said && !m.contains("page(s)"), "{m}"),
                other => panic!("{said}: {other:?}"),
            }
        }
    }
}

#[cfg(test)]
mod reindex_tests {
    use std::sync::Arc;

    use pdfcraft_render::{Annot3d, Format3d};

    use super::reindex_annots_3d;

    /// A one-page document whose page has `annots` as its `/Annots`.
    fn cos(annots: &str) -> pdfcraft_cos::Document {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 400 400] >>".to_string(),
            format!("<< /Type /Page /Parent 2 0 R /Annots {annots} >>"),
        ];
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
        pdfcraft_cos::Document::open(Arc::new(out)).expect("opens")
    }

    fn listed(rect: [f32; 4]) -> Annot3d {
        Annot3d { page: 0, index: 1, rect, format: Format3d::Prc, view: None }
    }

    #[test]
    fn a_model_is_moved_only_when_its_rect_shows_it_is_the_same_one() {
        let doc = cos("[<< /Type /Annot /Subtype /3D /Rect [350 350 50 50] >>]");
        // The same model, now first: moved, its /Rect compared normalized.
        let mut same = [listed([50.0, 50.0, 350.0, 350.0])];
        assert!(reindex_annots_3d(&mut same, &doc));
        assert_eq!(same[0].index, 0);
        // Another model in its place: the list is left as it was, for a fresh inspection.
        let mut other = [listed([10.0, 10.0, 20.0, 20.0])];
        assert!(!reindex_annots_3d(&mut other, &doc));
        assert_eq!(other[0].index, 1);
        // A model without four numbers in its /Rect can't be told apart, so it is inspected again.
        let mut unsure = [listed([0.0; 4])];
        assert!(!reindex_annots_3d(&mut unsure, &cos("[<< /Type /Annot /Subtype /3D /Rect [0 0 1] >>]")));
    }
}
