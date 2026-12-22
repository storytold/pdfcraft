//! The app's edit path through a joined room: one session and the replica it edits.
//!
//! Increment 1.14 left `RoomBase` as the Save's copy of the room, but the window still edited its
//! own build and the room never saw those edits. This is the seam that closes it: an engine
//! `Edit` the window applies is first mapped onto a [`PdfChange`], submitted through the joined
//! [`PdfSession`], applied to the session's [`PdfAdapter`], and only then applied to the window as
//! the edit the room accepted (a comment carries the `/NM` the room names, a text edit the value
//! `Texts` resolved). An edit the projection cannot represent is refused before anything changes
//! (`adapters.md` §4), and a remote entry is applied to the same replica and handed back as the
//! window edit that shows it.
//!
//! The two whole-string properties travel through [`crate::text`], as `Texts` operations: the
//! local editor's typed value is what the engine merges, not a compare-and-set. Everything else
//! is a merge-class change or, for pages, an ordered command under the page-tree scope.
//!
//! A document without a replica keeps the single-user edit path unchanged: [`Replica`] is only
//! attached when the app's edits joined the session.

use std::sync::Arc;

use craft_live::{Entry, Presence, Session as LiveSession, TextOp, Texts};
use pdfcraft_engine::{BoxSpec, Edit, FieldValue, FormFieldKind, NewAnnotation, Shape, Style};

use crate::apply::{AdapterError, Applied, PdfAdapter, field_value};
use crate::change::{Mark, PdfChange, StyleOverride};
use crate::hub::{DocSchema, HubAdapter, PdfSession};
use crate::schema::PdfSchema;
use crate::text::{TextBody, TextTarget};
use crate::view::PdfView;

/// What one submitted edit produced: the window edit the app applies, and the entries the relay
/// sequenced (a text edit is several operations; a change is one).
#[derive(Clone, Debug)]
pub struct Submitted {
    pub window: Edit,
    pub entries: Vec<Entry>,
}

/// One locally submitted edit with both directions: the change that redoes it and the change that
/// undoes it, or the `Texts` target and value with the operations that put it back. Neither is a
/// snapshot: the room's document is the authority, so both are new edits that only touch what
/// this participant changed.
#[derive(Clone, Debug)]
pub(crate) enum Step {
    Change { redo: Box<PdfChange>, undo: Box<PdfChange> },
    Batch { redo: Vec<PdfChange>, undo: Vec<PdfChange> },
    Text { target: TextTarget, redo: String, undo_ops: Vec<TextOp> },
}

/// What a whole-string submission produced: the window edit, the entries, the target with the
/// operations that put it back, and the value the relay resolved.
struct TextSubmission {
    window: Edit,
    entries: Vec<Entry>,
    target: TextTarget,
    inverse: Vec<TextOp>,
    value: String,
}

/// The window's edit path when its document joined a room. `DocView` holds one as a trait object;
/// `PdfReplica` is the implementation over a joined [`PdfSession`].
pub trait Replica {
    /// The room's merge-class projection, as this replica sees it.
    fn view(&self) -> PdfView;

    /// The room's base, as Commit publishes it: every participant's accepted changes.
    fn base(&self) -> Result<Vec<u8>, AdapterError>;

    /// Publish one window edit through the room and apply it to this replica. The returned
    /// [`Submitted::window`] is what the window applies; an edit outside the projection is
    /// refused before the document changes.
    fn submit(&mut self, edit: &Edit) -> Result<Submitted, AdapterError>;

    /// Apply the entries the transport handed over since the last call and return the window
    /// edits that show them, in order.
    fn receive(&mut self, entry: &Entry) -> Result<Option<Edit>, AdapterError>;

    /// Read what the relay accepted after this replica's sequence (the in-process relay has no
    /// push channel) and return the window edits that show it.
    fn catch_up(&mut self) -> Result<Vec<Edit>, AdapterError>;

    /// Whether this participant has an edit of its own to undo (a remote edit is never undone by
    /// someone else's Undo).
    fn can_undo(&self) -> bool;

    /// Whether this participant has an edit of its own to redo (the inverse of an Undo, and
    /// never a peer's).
    fn can_redo(&self) -> bool;

    /// Undo this participant's last edit as a new operation: an added comment is deleted, a
    /// deleted one restored from its body, a whole-string property put back by its inverse
    /// `Texts` operations, a page change reversed. Returns the window edits that show it; empty
    /// when there is nothing of this participant's to undo.
    fn undo(&mut self) -> Result<Vec<Edit>, AdapterError>;

    /// Redo this participant's last undone edit as a new operation: the original change submitted
    /// again (never a replayed snapshot), with a text edit re-derived from the value the room
    /// holds now. Returns the window edits that show it; empty when there is nothing to redo.
    fn redo(&mut self) -> Result<Vec<Edit>, AdapterError>;
}

/// One participant's replica: the joined session and the document it edits.
pub struct PdfReplica<H> {
    session: PdfSession<H>,
    replica: PdfAdapter,
    next_name: u64,
    /// The window edits the join's tail produced: the app applies them on its first poll, so a
    /// late joiner starts from the room and shows what it replayed.
    pending: Vec<Edit>,
    /// This participant's own submitted edits, newest last: the room's per-user undo. A remote
    /// entry never enters it, so Undo never takes back someone else's change.
    history: Vec<Step>,
    /// What Undo took back, newest last: Redo submits the same change again as a new operation.
    /// A new submission or a remote entry leaves it, but never enters it.
    redo: Vec<Step>,
}

impl<H: LiveSession + Presence + Texts> PdfReplica<H> {
    /// Bind a joined session to the replica its edits apply to. The join's tail is applied first,
    /// so a late joiner starts from the room and not from the file alone; the edits that show it
    /// wait for the window's first poll.
    pub fn new(session: PdfSession<H>, replica: PdfAdapter) -> Result<Self, AdapterError> {
        let mut this = Self { session, replica, next_name: 0, pending: Vec::new(), history: Vec::new(), redo: Vec::new() };
        let tail = this.session.tail().to_vec();
        for entry in &tail {
            if let Some(edit) = this.receive(entry)? {
                this.pending.push(edit);
            }
        }
        // `Texts` values are not journaled: read them back and hand the window the writes that
        // changed, so a late joiner shows the current comment bodies and field values too.
        let before = this.replica.view();
        this.session.sync_texts(&mut this.replica)?;
        let after = this.replica.view();
        for annotation in &after.annotations {
            let Some(name) = annotation.name.as_ref() else { continue };
            let previous = before.annotation(name).and_then(|annotation| annotation.contents.as_deref());
            if previous != annotation.contents.as_deref() {
                this.pending.push(Edit::SetAnnotationContents {
                    page: annotation.page,
                    index: annotation.index,
                    text: annotation.contents.clone().unwrap_or_default(),
                });
            }
        }
        for field in &after.fields {
            let previous = before.field(&field.name).and_then(|field| field.value.as_deref());
            if previous != field.value.as_deref() {
                this.pending.push(Edit::SetFieldValue {
                    name: field.name.clone(),
                    value: field_value(field_kind(&field.kind)?, field.value.as_deref().unwrap_or("")),
                });
            }
        }
        Ok(this)
    }

    /// A name for a comment the window adds: the room addresses it by `/NM`, so every replica
    /// writes the one this author chose.
    fn name(&mut self) -> String {
        let number = self.next_name;
        self.next_name = self.next_name.saturating_add(1);
        format!("{}-c{number}", self.session.peer().id.as_str())
    }

    /// One window edit as the model change the room carries.
    fn change(&mut self, edit: &Edit, view: &PdfView) -> Result<PdfChange, AdapterError> {
        change_of(edit, view, &mut || self.name())
    }

    /// Publish a whole-string edit through `Texts`, apply the resolved value to this replica and
    /// hand the window the write the relay now holds. The target and its inverse operations are
    /// the per-user undo: a new submission of the inverse, never a reverted snapshot.
    fn submit_text(&mut self, change: &PdfChange, view: &PdfView) -> Result<TextSubmission, AdapterError> {
        let (target, from) = match change {
            PdfChange::SetAnnotationContents { name, .. } => {
                (TextTarget::Annotation(name.clone()), view.annotation(name).and_then(|annotation| annotation.contents.clone()).unwrap_or_default())
            }
            PdfChange::SetFieldValue { name, .. } => {
                (TextTarget::Field(name.clone()), view.field(name).and_then(|field| field.value.clone()).unwrap_or_default())
            }
            _ => return Err(AdapterError::Unsupported("a whole-string edit".to_owned())),
        };
        let text = match change {
            PdfChange::SetAnnotationContents { text, .. } => text.clone(),
            PdfChange::SetFieldValue { value, .. } => value.clone(),
            _ => return Err(AdapterError::Unsupported("a whole-string edit".to_owned())),
        };
        let edit = self.session.edit_text(&target, &from, &text)?;
        for entry in &edit.entries {
            self.session.apply_entry(&mut self.replica, entry)?;
        }
        let after = self.replica.view();
        let window = match &target {
            TextTarget::Annotation(name) => {
                let annotation = after.annotation(name).ok_or_else(|| AdapterError::Conflict(format!("the comment {name} is not in the replica")))?;
                Edit::SetAnnotationContents { page: annotation.page, index: annotation.index, text: annotation.contents.clone().unwrap_or_default() }
            }
            TextTarget::Field(name) => {
                let field = after.field(name).ok_or_else(|| AdapterError::Conflict(format!("the field {name} is not in the replica")))?;
                Edit::SetFieldValue { name: name.clone(), value: field_value(field_kind(&field.kind)?, field.value.as_deref().unwrap_or("")) }
            }
        };
        Ok(TextSubmission { window, entries: edit.entries, target, inverse: edit.inverse, value: text })
    }
}

/// The annotation at an engine address, as the room names it.
pub(crate) fn annotation_named(view: &PdfView, page: usize, index: usize) -> Result<String, AdapterError> {
    view.annotation_at(page, index)
        .and_then(|annotation| annotation.name.clone())
        .ok_or_else(|| AdapterError::Conflict(format!("there is no named comment at page {page}, annot {index}")))
}

/// One window edit as the model change a room carries, with `next_name` supplying the `/NM` a new
/// comment writes. Shared by the relay replica and the window's own hosted room.
pub(crate) fn change_of(edit: &Edit, view: &PdfView, next_name: &mut dyn FnMut() -> String) -> Result<PdfChange, AdapterError> {
    match edit {
        Edit::AddAnnotation(new) => add_change(new, &next_name()),
        Edit::AddAnnotationNamed(new, name) => add_change(new, name),
        Edit::SetAnnotationContents { page, index, text } => {
            let name = annotation_named(view, *page, *index)?;
            Ok(PdfChange::SetAnnotationContents { name, text: text.clone() })
        }
        Edit::SetFieldValue { name, value } => Ok(PdfChange::SetFieldValue { name: name.clone(), value: text_value(value)? }),
        Edit::ReplyToAnnotation { page, index, text, author } => {
            let name = next_name();
            let parent = annotation_named(view, *page, *index)?;
            Ok(PdfChange::Reply { name, parent, text: Some(text.clone()), author: author.clone(), state: None })
        }
        Edit::ReplyToAnnotationNamed { page, index, text, author, name } => {
            let parent = annotation_named(view, *page, *index)?;
            Ok(PdfChange::Reply { name: name.clone(), parent, text: Some(text.clone()), author: author.clone(), state: None })
        }
        Edit::SetAnnotationStatus { page, index, state, author } => {
            let name = next_name();
            let parent = annotation_named(view, *page, *index)?;
            Ok(PdfChange::Reply { name, parent, text: None, author: author.clone(), state: Some(*state) })
        }
        Edit::SetAnnotationStatusNamed { page, index, state, author, name } => {
            let parent = annotation_named(view, *page, *index)?;
            Ok(PdfChange::Reply { name: name.clone(), parent, text: None, author: author.clone(), state: Some(*state) })
        }
        Edit::DeleteAnnotation { page, index } => Ok(PdfChange::DeleteAnnotation { name: annotation_named(view, *page, *index)? }),
        Edit::RotatePages { pages, degrees } if !pages.is_empty() => Ok(PdfChange::RotatePages { pages: pages.clone(), degrees: *degrees }),
        Edit::DeletePages { pages } if !pages.is_empty() => Ok(PdfChange::DeletePages { pages: pages.clone() }),
        Edit::DuplicatePages { pages, at } if !pages.is_empty() => Ok(PdfChange::DuplicatePages { pages: pages.clone(), at: *at }),
        Edit::SpawnTemplate { name, at, rename } => Ok(PdfChange::SpawnTemplate { name: name.clone(), at: *at, rename: *rename }),
        Edit::SetTemplateHidden { name, hidden } => Ok(PdfChange::SetTemplateHidden { name: name.clone(), hidden: *hidden }),
        Edit::ReviseTemplate { name, bytes } => Ok(PdfChange::ReviseTemplate { name: name.clone(), copy: bytes.as_ref().clone() }),
        Edit::ReplacePages { pages, name, bytes, src_pages } if !pages.is_empty() => {
            Ok(PdfChange::ReplacePages { pages: pages.clone(), name: name.clone(), bytes: bytes.as_ref().clone(), src_pages: src_pages.clone() })
        }
        Edit::MovePages { pages, to } if !pages.is_empty() => Ok(PdfChange::MovePages { pages: pages.clone(), to: *to }),
        Edit::ReversePages { pages } if !pages.is_empty() => Ok(PdfChange::ReversePages { pages: pages.clone() }),
        Edit::InsertBlankPage { at, width, height } => Ok(PdfChange::InsertBlankPage { at: *at, width: *width, height: *height }),
        Edit::SetPageBox { pages, which, spec } if !pages.is_empty() => {
            Ok(PdfChange::SetPageBox { pages: pages.clone(), which: *which, spec: *spec })
        }
        other => Err(AdapterError::Unsupported(format!("the `{}` edit in a room", other.label()))),
    }
}

/// The window edit that puts one model change into the document. Shared by the relay replica
/// and the window's own hosted room.
pub(crate) fn window_edit_of(change: &PdfChange, view: &PdfView) -> Result<Edit, AdapterError> {
    match change {
        PdfChange::AddAnnotation { name, page, mark, style, contents, author } => {
            Ok(Edit::AddAnnotationNamed(new_annotation(*page, mark, style, contents, author), name.clone()))
        }
        PdfChange::SetAnnotationContents { name, text } => {
            let annotation = view.annotation(name).ok_or_else(|| AdapterError::Conflict(format!("the comment {name} is not in the replica")))?;
            Ok(Edit::SetAnnotationContents { page: annotation.page, index: annotation.index, text: text.clone() })
        }
        PdfChange::Reply { name, parent, text, author, state } => {
            let parent = view.annotation(parent).ok_or_else(|| AdapterError::Conflict(format!("the comment {parent} is not in the replica")))?;
            Ok(match state {
                Some(state) => Edit::SetAnnotationStatusNamed {
                    page: parent.page,
                    index: parent.index,
                    state: *state,
                    author: author.clone(),
                    name: name.clone(),
                },
                None => Edit::ReplyToAnnotationNamed {
                    page: parent.page,
                    index: parent.index,
                    text: text.clone().unwrap_or_default(),
                    author: author.clone(),
                    name: name.clone(),
                },
            })
        }
        PdfChange::DeleteAnnotation { name } => {
            let annotation = view.annotation(name).ok_or_else(|| AdapterError::Conflict(format!("the comment {name} is not in the replica")))?;
            Ok(Edit::DeleteAnnotation { page: annotation.page, index: annotation.index })
        }
        PdfChange::RestoreAnnotation { body: Some(body), .. } => {
            let restored = PdfChange::from_value(body)?;
            window_edit_of(&restored, view)
        }
        PdfChange::SetFieldValue { name, value } => {
            let field = view.field(name).ok_or_else(|| AdapterError::Conflict(format!("the field {name} is not in the replica")))?;
            Ok(Edit::SetFieldValue { name: name.clone(), value: field_value(field_kind(&field.kind)?, value) })
        }
        PdfChange::RotatePages { pages, degrees } => Ok(Edit::RotatePages { pages: pages.clone(), degrees: *degrees }),
        PdfChange::DeletePages { pages } => Ok(Edit::DeletePages { pages: pages.clone() }),
        PdfChange::InsertPage { at, copy } => Ok(insert_edit(copy.clone(), *at)),
        PdfChange::DuplicatePages { pages, at } => Ok(Edit::DuplicatePages { pages: pages.clone(), at: *at }),
        PdfChange::SpawnTemplate { name, at, rename } => Ok(Edit::SpawnTemplate { name: name.clone(), at: *at, rename: *rename }),
        PdfChange::SetTemplateHidden { name, hidden } => Ok(Edit::SetTemplateHidden { name: name.clone(), hidden: *hidden }),
        PdfChange::ReviseTemplate { name, copy } => Ok(Edit::ReviseTemplate { name: name.clone(), bytes: Arc::new(copy.clone()) }),
        PdfChange::ReplacePages { pages, name, bytes, src_pages } => {
            Ok(Edit::ReplacePages { pages: pages.clone(), name: name.clone(), bytes: Arc::new(bytes.clone()), src_pages: src_pages.clone() })
        }
        PdfChange::MovePages { pages, to } => Ok(Edit::MovePages { pages: pages.clone(), to: *to }),
        PdfChange::ReversePages { pages } => Ok(Edit::ReversePages { pages: pages.clone() }),
        PdfChange::InsertBlankPage { at, width, height } => Ok(Edit::InsertBlankPage { at: *at, width: *width, height: *height }),
        PdfChange::SetPageBox { pages, which, spec } => Ok(Edit::SetPageBox { pages: pages.clone(), which: *which, spec: *spec }),
        PdfChange::RestorePage { at, page_copy: Some(copy), .. } => Ok(insert_edit(copy.clone(), *at)),
        PdfChange::RestorePage { page_copy: None, .. } => Err(AdapterError::Unsupported("a restored page outside a session replica".to_owned())),
        PdfChange::RestoreAnnotation { body: None, .. } => Err(AdapterError::Unsupported("a restored comment without its body".to_owned())),
    }
}

impl<H: LiveSession + Presence + Texts> Replica for PdfReplica<H> {
    fn view(&self) -> PdfView {
        self.replica.view()
    }

    fn base(&self) -> Result<Vec<u8>, AdapterError> {
        self.replica.save()
    }

    fn submit(&mut self, edit: &Edit) -> Result<Submitted, AdapterError> {
        let view = self.replica.view();
        let change = self.change(edit, &view)?;
        // A locally built change must fail the same bounds a body read from the wire fails,
        // before the relay sequences it.
        change.check()?;
        if matches!(&change, PdfChange::SetAnnotationContents { .. } | PdfChange::SetFieldValue { .. }) {
            let submitted = self.submit_text(&change, &view)?;
            self.history.push(Step::Text { target: submitted.target, redo: submitted.value, undo_ops: submitted.inverse });
            self.redo.clear();
            return Ok(Submitted { window: submitted.window, entries: submitted.entries });
        }
        let body = PdfSchema.body(&change)?;
        let sequence = self.session.submit(change.clone())?;
        let applied = self.replica.apply(change.clone())?;
        let window = match &change {
            PdfChange::AddAnnotation { .. } => window_edit_of(&change, &view)?,
            _ => edit.clone(),
        };
        if let Some(step) = step_of(&change, &applied) {
            self.history.push(step);
        }
        // A new edit is a new branch: what Undo took back is no longer the next Redo.
        self.redo.clear();
        Ok(Submitted { window, entries: vec![Entry { sequence, body }] })
    }

    fn receive(&mut self, entry: &Entry) -> Result<Option<Edit>, AdapterError> {
        if let Some(text) = TextBody::from_body(&entry.body)? {
            self.session.apply_entry(&mut self.replica, entry)?;
            // A remote write is a new branch like any other: what Undo took back is no longer the
            // next Redo. A refused entry returns before this and keeps the stack.
            self.redo.clear();
            let view = self.replica.view();
            let edit = match &text.target {
                TextTarget::Annotation(name) => {
                    let annotation =
                        view.annotation(name).ok_or_else(|| AdapterError::Conflict(format!("the comment {name} is not in the replica")))?;
                    Edit::SetAnnotationContents {
                        page: annotation.page,
                        index: annotation.index,
                        text: annotation.contents.clone().unwrap_or_default(),
                    }
                }
                TextTarget::Field(name) => {
                    let field = view.field(name).ok_or_else(|| AdapterError::Conflict(format!("the field {name} is not in the replica")))?;
                    Edit::SetFieldValue { name: name.clone(), value: field_value(field_kind(&field.kind)?, field.value.as_deref().unwrap_or("")) }
                }
            };
            return Ok(Some(edit));
        }
        let change = PdfSchema.change(&entry.body)?;
        let before = self.replica.view();
        let window = window_edit_of(&change, &before)?;
        self.replica.apply(change)?;
        // A remote write clears what Undo took back, on this branch as for text: a peer's entry
        // the replica refused returns above and keeps Redo.
        self.redo.clear();
        Ok(Some(window))
    }

    fn catch_up(&mut self) -> Result<Vec<Edit>, AdapterError> {
        let mut edits = std::mem::take(&mut self.pending);
        let entries = self.session.catch_up()?;
        for entry in &entries {
            if let Some(edit) = self.receive(entry)? {
                edits.push(edit);
            }
        }
        Ok(edits)
    }

    fn can_undo(&self) -> bool {
        !self.history.is_empty()
    }

    fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    fn undo(&mut self) -> Result<Vec<Edit>, AdapterError> {
        let Some(step) = self.history.pop() else { return Ok(Vec::new()) };
        let edits = match &step {
            Step::Change { undo, .. } => vec![self.publish_inverse((**undo).clone())?],
            Step::Batch { undo, .. } => undo.iter().cloned().map(|change| self.publish_inverse(change)).collect::<Result<Vec<_>, _>>()?,
            Step::Text { target, undo_ops, .. } => {
                // The inverse operations are a new submission: a concurrent write between the
                // edit and its undo stays, and the property comes back only to the extent the
                // inverse still applies (the branch's per-user undo).
                let entries = self.session.undo_text(target, undo_ops)?;
                let mut edits = Vec::new();
                for entry in &entries {
                    if let Some(edit) = self.receive(entry)? {
                        edits.push(edit);
                    }
                }
                edits
            }
        };
        // What Undo took back is what Redo submits again. A remote entry never lands here.
        self.redo.push(step);
        Ok(edits)
    }

    fn redo(&mut self) -> Result<Vec<Edit>, AdapterError> {
        let Some(step) = self.redo.pop() else { return Ok(Vec::new()) };
        let (edits, again) = match step.clone() {
            Step::Change { redo, undo } => (vec![self.publish_inverse((*redo).clone())?], Step::Change { redo, undo }),
            Step::Batch { redo, undo } => {
                let edits = redo.iter().cloned().map(|change| self.publish_inverse(change)).collect::<Result<Vec<_>, _>>()?;
                (edits, Step::Batch { redo, undo })
            }
            Step::Text { target, redo, .. } => {
                // The forward operations cannot be replayed: the undo deleted their elements.
                // Redo is a fresh edit from the value the room holds now to the value the undone
                // edit wrote, with a fresh inverse for the next Undo.
                let change = text_change(&target, &redo);
                let view = self.replica.view();
                let submitted = self.submit_text(&change, &view)?;
                (vec![submitted.window], Step::Text { target: submitted.target, redo: submitted.value, undo_ops: submitted.inverse })
            }
        };
        self.history.push(again);
        Ok(edits)
    }
}

impl<H: LiveSession + Presence + Texts> PdfReplica<H> {
    /// Submit a change as an ordinary operation: the room sequences it, this replica applies it
    /// and the window gets the edit that shows it. An undo or a redo is such a submission.
    fn publish_inverse(&mut self, change: PdfChange) -> Result<Edit, AdapterError> {
        let view = self.replica.view();
        let window = window_edit_of(&change, &view)?;
        self.session.submit(change.clone())?;
        self.replica.apply(change)?;
        Ok(window)
    }
}

/// The step that undoes one change this participant submitted, when there is one: an add or a
/// reply is deleted, a delete is restored from the body the room can broadcast, a rotation is
/// rotated back, pages a delete removed come back at their positions, what a page change inserted
/// is deleted, and a template change is its own inverse. A comment the file had before the session
/// has no body here, so it has no undo. The step also carries the change that redoes it.
pub(crate) fn step_of(change: &PdfChange, applied: &Applied) -> Option<Step> {
    Some(match change {
        PdfChange::AddAnnotation { name, .. } | PdfChange::Reply { name, .. } => {
            change_step(change, PdfChange::DeleteAnnotation { name: name.clone() })
        }
        PdfChange::RestoreAnnotation { .. } => change_step(change, PdfChange::DeleteAnnotation { name: applied.name.clone()? }),
        PdfChange::DeleteAnnotation { .. } => {
            let body = applied.body.clone()?;
            change_step(change, PdfChange::RestoreAnnotation { copy: None, body: Some(body) })
        }
        PdfChange::RotatePages { pages, degrees } => {
            change_step(change, PdfChange::RotatePages { pages: pages.clone(), degrees: degrees.checked_neg()? })
        }
        PdfChange::DeletePages { pages: deleted } => {
            if applied.page_copies.is_empty() {
                return None;
            }
            Step::Batch {
                redo: vec![change.clone()],
                undo: restore_steps(deleted, &applied.page_copies)
                    .into_iter()
                    .map(|(at, bytes)| PdfChange::RestorePage { at, copy: None, page_copy: Some(bytes) })
                    .collect(),
            }
        }
        PdfChange::InsertPage { at, .. } => change_step(change, PdfChange::DeletePages { pages: vec![*at] }),
        PdfChange::DuplicatePages { pages, at } => {
            let mut order = pages.clone();
            order.sort_unstable();
            order.dedup();
            let last = *order.last()?;
            let start = at.unwrap_or(last.saturating_add(1));
            change_step(change, PdfChange::DeletePages { pages: (start..start.saturating_add(order.len())).collect() })
        }
        PdfChange::RestorePage { at, .. } => change_step(change, PdfChange::DeletePages { pages: vec![*at] }),
        PdfChange::SpawnTemplate { .. } => change_step(change, PdfChange::DeletePages { pages: vec![applied.page_at?] }),
        PdfChange::SetTemplateHidden { name, .. } => {
            // The engine changes nothing when the request already matches the template's state,
            // so the inverse is the state it had, not the negation of the request.
            let was_hidden = applied.template_was_hidden?;
            let requested = match change {
                PdfChange::SetTemplateHidden { hidden, .. } => *hidden,
                _ => return None,
            };
            if was_hidden == requested {
                return None;
            }
            change_step(change, PdfChange::SetTemplateHidden { name: name.clone(), hidden: was_hidden })
        }
        PdfChange::ReviseTemplate { .. } => {
            let (name, copy) = applied.template_copy.clone()?;
            change_step(change, PdfChange::ReviseTemplate { name, copy })
        }
        PdfChange::ReplacePages { .. } => {
            if applied.page_copies.is_empty() {
                return None;
            }
            let mut pages = applied.page_copies.clone();
            pages.sort_by_key(|(at, _)| *at);
            Step::Batch {
                redo: vec![change.clone()],
                undo: pages
                    .into_iter()
                    .map(|(page, bytes)| PdfChange::ReplacePages {
                        pages: vec![page],
                        name: "restored-page.pdf".to_owned(),
                        bytes,
                        src_pages: vec![0],
                    })
                    .collect(),
            }
        }
        PdfChange::MovePages { .. } => {
            // A move of pages that were not adjacent cannot be put back by one block move: the
            // undo is the single-page moves that turn the order the change left into the order
            // before it, each a new ordered operation.
            let mut current = applied.page_order.clone();
            if current.is_empty() {
                return None;
            }
            let mut undo = Vec::new();
            for target in 0..current.len() {
                if current[target] == target {
                    continue;
                }
                let from = (target..current.len()).find(|position| current[*position] == target)?;
                undo.push(PdfChange::MovePages { pages: vec![from], to: target });
                let page = current.remove(from);
                current.insert(target, page);
            }
            Step::Batch { redo: vec![change.clone()], undo }
        }
        PdfChange::ReversePages { pages } => change_step(change, PdfChange::ReversePages { pages: pages.clone() }),
        PdfChange::InsertBlankPage { .. } => change_step(change, PdfChange::DeletePages { pages: vec![applied.page_at?] }),
        PdfChange::SetPageBox { which, .. } => {
            if applied.box_copies.is_empty() {
                return None;
            }
            let mut copies = applied.box_copies.clone();
            copies.sort_by_key(|(page, _)| *page);
            Step::Batch {
                redo: vec![change.clone()],
                undo: copies
                    .into_iter()
                    .map(|(page, rect)| PdfChange::SetPageBox { pages: vec![page], which: *which, spec: BoxSpec::Rect(rect) })
                    .collect(),
            }
        }
        PdfChange::SetAnnotationContents { .. } | PdfChange::SetFieldValue { .. } => return None,
    })
}

/// Where each restorable page goes when a delete carried only some of its pages: an unrestorable
/// page is gone for good, so a restored page's original index shifts left by the deleted positions
/// before it that no copy can bring back.
pub(crate) fn restore_steps(deleted: &[usize], copies: &[(usize, Vec<u8>)]) -> Vec<(usize, Vec<u8>)> {
    let lost: Vec<usize> = deleted.iter().copied().filter(|page| !copies.iter().any(|(at, _)| at == page)).collect();
    let mut steps: Vec<(usize, Vec<u8>)> =
        copies.iter().map(|(at, bytes)| (at.saturating_sub(lost.iter().filter(|page| **page < *at).count()), bytes.clone())).collect();
    steps.sort_by_key(|(at, _)| *at);
    steps
}

/// A one-change step: the change that redoes it and the change that undoes it.
fn change_step(redo: &PdfChange, undo: PdfChange) -> Step {
    Step::Change { redo: Box::new(redo.clone()), undo: Box::new(undo) }
}

/// The whole-string change that writes `value` into `target`, as a redo re-derives it.
fn text_change(target: &TextTarget, value: &str) -> PdfChange {
    match target {
        TextTarget::Annotation(name) => PdfChange::SetAnnotationContents { name: name.clone(), text: value.to_owned() },
        TextTarget::Field(name) => PdfChange::SetFieldValue { name: name.clone(), value: value.to_owned() },
    }
}

/// A comment as the room adds it, with the `/NM` the author chose.
fn add_change(new: &NewAnnotation, name: &str) -> Result<PdfChange, AdapterError> {
    let mark = mark_of(&new.shape)?;
    // A local mark must fail the same bounds a body read from the wire fails.
    mark.check()?;
    let style = style_of(&new.shape, &new.style)?;
    Ok(PdfChange::AddAnnotation { name: name.to_owned(), page: new.page, mark, style, contents: new.contents.clone(), author: new.author.clone() })
}

/// The engine edit that adds the comment a change carries.
fn new_annotation(page: usize, mark: &Mark, style: &StyleOverride, contents: &str, author: &str) -> NewAnnotation {
    let shape = mark.to_shape();
    let style = style.apply(&shape);
    NewAnnotation { page, shape, style, contents: contents.to_owned(), author: author.to_owned() }
}

/// The wire shape of a comment the projection can carry.
fn mark_of(shape: &Shape) -> Result<Mark, AdapterError> {
    match shape {
        Shape::Note { at, icon } => Ok(Mark::Note { at: *at, icon: *icon }),
        Shape::TextMarkup { kind, quads } => Ok(Mark::TextMarkup { markup: *kind, quads: quads.clone() }),
        Shape::Rectangle { rect } => Ok(Mark::Rectangle { rect: *rect }),
        Shape::Oval { rect } => Ok(Mark::Oval { rect: *rect }),
        Shape::Line { from, to, start, end } => Ok(Mark::Line { from: *from, to: *to, start: *start, end: *end }),
        Shape::Ink { strokes } => Ok(Mark::Ink { strokes: strokes.clone() }),
        Shape::Stamp { rect, stamp, by } => Ok(Mark::Stamp { rect: *rect, stamp: *stamp, by: by.clone() }),
        Shape::TextBox { rect, font_size } => Ok(Mark::TextBox { rect: *rect, font_size: *font_size }),
        _ => Err(AdapterError::Unsupported("a comment of this shape".to_owned())),
    }
}

/// The wire style, refusing anything the increment does not carry rather than dropping it.
fn style_of(shape: &Shape, style: &Style) -> Result<StyleOverride, AdapterError> {
    let kept = Style {
        color: style.color,
        opacity: style.opacity,
        width: style.width,
        fill: style.fill,
        border_color: style.border_color,
        border_shape: style.border_shape,
        ..Style::default_for(shape)
    };
    if *style != kept {
        return Err(AdapterError::Unsupported(
            "comment style properties outside colour, opacity, width, fill, border colour and border shape".to_owned(),
        ));
    }
    Ok(StyleOverride {
        color: Some(style.color),
        opacity: Some(style.opacity),
        width: Some(style.width),
        fill: style.fill,
        border_color: style.border_color,
        border_shape: Some(style.border_shape),
    })
}

/// A form value as the one string the room carries.
fn text_value(value: &FieldValue) -> Result<String, AdapterError> {
    match value {
        FieldValue::Text(text) => Ok(text.clone()),
        FieldValue::Radio(state) => Ok(state.clone().unwrap_or_default()),
        FieldValue::Choice(values) if values.len() <= 1 => Ok(values.first().cloned().unwrap_or_default()),
        _ => Err(AdapterError::Unsupported("a form value of this kind".to_owned())),
    }
}

/// The field kind a view node names (`format!("{:?}")` of `FormFieldKind`).
fn field_kind(kind: &str) -> Result<FormFieldKind, AdapterError> {
    match kind {
        "Text" => Ok(FormFieldKind::Text),
        "CheckBox" => Ok(FormFieldKind::CheckBox),
        "Radio" => Ok(FormFieldKind::Radio),
        "PushButton" => Ok(FormFieldKind::PushButton),
        "Combo" => Ok(FormFieldKind::Combo),
        "List" => Ok(FormFieldKind::List),
        "Signature" => Ok(FormFieldKind::Signature),
        other => Err(AdapterError::Invalid(format!("the field kind `{other}`"))),
    }
}

/// One page's PDF inserted at `at`, as `apply.rs` inserts a page copy.
fn insert_edit(bytes: Vec<u8>, at: usize) -> Edit {
    Edit::InsertPagesFrom {
        name: "page-copy.pdf".to_owned(),
        bytes: Arc::new(bytes),
        pages: Some(vec![0]),
        at,
        field_conflicts: pdfcraft_engine::FieldConflicts::Rename,
    }
}
