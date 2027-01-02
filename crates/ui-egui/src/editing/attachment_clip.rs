//! Copy, Cut and Paste of an attached file between open documents, from the Attachments panel.
//! The clip is the app's, not a document's, so it outlives a switch of tab; the engine reads and
//! writes the file.

use pdfcraft_engine::{AttachmentClip, DocId, Edit};
use pdfcraft_render::AttachmentSource;

use crate::PdfCraftApp;

/// What the Attachments panel asks of the attachment clipboard. Copy and Cut name the file, not its
/// row: the list can change between its paint and the command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AttachmentClipAction {
    Copy(AttachmentSource),
    Cut(AttachmentSource),
    Paste,
}

/// Which attachments list owns the keyboard, the file selected in it, the document it lists and the
/// pass that last painted it.
#[derive(Clone, Debug)]
pub(crate) struct AttachmentsKeys {
    pub(crate) list: egui::Id,
    pub(crate) selected: Option<AttachmentSource>,
    pub(crate) doc: DocId,
    pub(crate) pass: u64,
}

/// The copied file and, for a cut, the document and name-tree key it leaves once it is pasted.
pub(crate) struct AttachmentClipboard {
    clip: AttachmentClip,
    cut_from: Option<(DocId, String)>,
}

impl std::fmt::Debug for AttachmentClipboard {
    /// Without the file's bytes.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttachmentClipboard")
            .field("name", &self.clip.name)
            .field("size", &self.clip.bytes.len())
            .field("cut_from", &self.cut_from)
            .finish()
    }
}

/// Whether `source` is a file attached to the document itself, not to one of its comments, and
/// `doc` still lists it.
fn document_file(doc: &pdfcraft_engine::Document, source: &AttachmentSource) -> bool {
    matches!(source, AttachmentSource::Document { .. }) && doc.info.attachments.iter().any(|a| a.source == *source)
}

/// Whether files can be attached to, pasted into or removed from `doc`.
pub(crate) fn attachable(doc: &pdfcraft_engine::Document) -> bool {
    doc.allows_modification() && doc.read_only_reason.is_none()
}

impl PdfCraftApp {
    /// Answers a Copy or Cut key press the Attachments list declined because the selected file is
    /// attached to a comment, or has left the document: says so. `false` when it was declined for
    /// another reason.
    pub(crate) fn declined_attachment_key(&mut self, ctx: &egui::Context, id: &str) -> bool {
        let Some(AttachmentClipAction::Copy(source) | AttachmentClipAction::Cut(source)) = self.attachment_command(ctx, id) else { return false };
        if self.active_ids().and_then(|(_, doc)| self.session.get(doc)).is_some_and(|d| document_file(d, &source)) {
            return false;
        }
        self.notify_unavailable_attachment(&source);
        true
    }

    /// Said when Copy or Cut is asked of a comment's file, or of a file that has left the document.
    fn notify_unavailable_attachment(&mut self, source: &AttachmentSource) {
        match source {
            AttachmentSource::Annotation { .. } => self.notify_comment_file(),
            AttachmentSource::Document { .. } => self.notify_tr("That attachment is no longer in the document."),
        }
    }

    /// Said when Copy or Cut is asked of a file attached to a comment.
    pub(crate) fn notify_comment_file(&mut self) {
        self.notify_tr("Only a file attached to the document can be copied or cut, not one attached to a comment.");
    }

    /// Whether an attachment is on the attachment clipboard.
    pub fn has_attachment_clip(&self) -> bool {
        self.attachment_clipboard.is_some()
    }

    /// What Copy, Cut or Paste (`id`: `edit.copy`, `edit.cut` or `edit.paste`) does while the
    /// Attachments list has the keyboard; `None` when it doesn't, or nothing is selected to copy.
    pub(crate) fn attachment_command(&self, ctx: &egui::Context, id: &str) -> Option<AttachmentClipAction> {
        let active = self.active_ids().map(|(_, doc)| doc);
        // Painted in this pass or the last, whichever way the panel shows (docked, floating, a flyout), for the active document.
        let keys = self
            .attachments_keys
            .as_ref()
            .filter(|k| Some(k.doc) == active && ctx.cumulative_pass_nr().saturating_sub(k.pass) <= 1 && ctx.memory(|m| m.has_focus(k.list)))?;
        match id {
            "edit.copy" => keys.selected.clone().map(AttachmentClipAction::Copy),
            crate::menus::CUT => keys.selected.clone().map(AttachmentClipAction::Cut),
            crate::menus::PASTE => Some(AttachmentClipAction::Paste),
            _ => None,
        }
    }

    /// Whether `action` can run on the active document now: what the Edit menu's rows show.
    pub(crate) fn attachment_action_enabled(&self, action: &AttachmentClipAction) -> bool {
        let Some(doc) = self.active_ids().and_then(|(_, id)| self.session.get(id)) else { return false };
        match action {
            AttachmentClipAction::Copy(source) => document_file(doc, source),
            AttachmentClipAction::Cut(source) => document_file(doc, source) && attachable(doc),
            AttachmentClipAction::Paste => attachable(doc) && self.attachment_clipboard.is_some(),
        }
    }

    /// Run `action` for the Attachments panel of document `doc`, saying why when it can't be done.
    pub(crate) fn attachment_clip_action(&mut self, ctx: &egui::Context, doc: DocId, action: AttachmentClipAction) {
        match action {
            AttachmentClipAction::Copy(source) => self.copy_attachment(doc, &source, false),
            AttachmentClipAction::Cut(source) => self.copy_attachment(doc, &source, true),
            AttachmentClipAction::Paste => self.paste_attachment(ctx, doc),
        }
    }

    /// Put the attachment `source` of `doc` on the clipboard, saying why when the file has gone or
    /// is a comment's. A cut is a copy that remembers where to remove the file from once it has
    /// been pasted.
    fn copy_attachment(&mut self, doc: DocId, source: &AttachmentSource, cut: bool) {
        let Some(d) = self.session.get(doc) else { return };
        let AttachmentSource::Document { key } = source else {
            self.notify_unavailable_attachment(source);
            return;
        };
        if !document_file(d, source) {
            self.notify_unavailable_attachment(source);
            return;
        }
        let key = key.clone();
        if cut && !attachable(d) {
            self.notify_tr("The document's security settings don't allow this change");
            return;
        }
        match self.session.attachment_clip(doc, &key) {
            Some(Ok(clip)) => {
                if let Some(why) = cut.then(|| self.attachment_cut_refusal(doc, &key, &clip)).flatten() {
                    self.notify(why);
                    return;
                }
                self.attachment_clipboard = Some(AttachmentClipboard { clip, cut_from: cut.then_some((doc, key)) });
            }
            Some(Err(e)) => self.notify_error(e),
            None => self.notify_tr("This document can't be read to copy an attachment."),
        }
    }

    /// Paste the clipboard's file into the active document `target` as one undoable edit. A cut's
    /// original is removed afterwards, and only if the paste worked.
    fn paste_attachment(&mut self, ctx: &egui::Context, target: DocId) {
        if !self.session.get(target).is_some_and(attachable) {
            self.notify_tr("The document's security settings don't allow this change");
            return;
        }
        let Some(held) = self.attachment_clipboard.as_ref() else {
            self.notify_tr("There is no copied attachment to paste.");
            return;
        };
        if held.cut_from.as_ref().is_some_and(|(from, _)| *from == target) {
            self.notify_tr("A cut attachment moves to another document: switch to that document to paste it.");
            return;
        }
        let (clip, cut_from) = (held.clip.clone(), held.cut_from.clone());
        let (name, associated, related) = (clip.name.clone(), clip.associated, clip.related_files);
        // The edit's refusal (a locked file, no permission to change the document) is shown by the edit.
        if !self.apply_edit(ctx, Edit::PasteAttachment { clip: clip.clone() }) {
            return;
        }
        if associated {
            self.notify_fmt("{name} was pasted as a plain attachment: its association with its document is not carried.", &[("name", &name)]);
        }
        if related {
            self.notify_fmt("Only {name} itself was pasted: its related files are not carried.", &[("name", &name)]);
        }
        if let Some((from, key)) = cut_from {
            self.remove_cut_original(ctx, from, &key, &clip);
            self.attachment_clipboard = None;
        }
    }

    /// Delete the file `clip` was cut from, when it is still there unchanged: a name since given to
    /// another file is left alone, and so is one that is gone, cannot be read or is in use. A source tab that has
    /// been closed leaves its file where it was.
    fn remove_cut_original(&mut self, ctx: &egui::Context, from: DocId, key: &str, clip: &AttachmentClip) {
        let Some(i) = self.views.iter().position(|v| v.id == from) else {
            self.notify_tr("The original stays in its document: that document's tab was closed.");
            return;
        };
        match self.session.attachment_clip(from, key) {
            Some(Ok(now)) if now == *clip => {}
            Some(Ok(_)) => {
                self.notify_tr("The original attachment changed since it was cut, so it was left in its document.");
                return;
            }
            // Gone since the cut: there is nothing to remove, and nothing to say. A key still listed
            // whose file can no longer be copied (not embedded, too large, locked) stays, and says so.
            Some(Err(_)) if self.session.attachment_keys(from).is_some_and(|keys| keys.iter().any(|k| k == key)) => {
                self.notify_tr("The original attachment could not be read, so it was left in its document.");
                return;
            }
            Some(Err(_)) | None => return,
        }
        if let Some(why) = self.cut_original_stays(from, key) {
            self.notify(why);
            return;
        }
        if self.try_apply_edit_at(ctx, i, Edit::DeleteAttachment { key: key.to_owned() }).is_err() {
            self.notify_tr("The attachment was pasted, but its original could not be removed from the document it was cut from.");
        }
    }
}
