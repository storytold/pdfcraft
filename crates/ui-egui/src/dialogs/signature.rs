//! The signature pad and the lock question, both shown on the dialog host.

use craft::review::ui::signature::{SignaturePadDialog, SignaturePadResult};
use craft::review::{SavedSignature, SignatureDraft, SignatureTab};
use craft::ui::dialog::{DialogResult, PromptAnswer, PromptChoice, StandardPrompt};

use crate::PdfCraftApp;
use crate::editing::PendingLock;
use crate::fill_sign::{FillTool, LabelledSignature};
// PLAN: `fill_sign::scan` must be `pub(crate) mod scan` (pdf-forms-w5 owns `fill_sign.rs`).
use crate::fill_sign::scan;

/// Opens the signature pad (initials, else a signature). With `editing` it changes the active entry, filled from
/// it; else, or with nothing saved, it adds a new one, refused with a note while the list is full. The draft holds a
/// copy, so Cancel leaves the list alone.
pub(crate) fn open(app: &mut PdfCraftApp, initials: bool, editing: bool) {
    let library = if initials { &app.initials } else { &app.signatures };
    let changes = if editing { library.active_entry().cloned() } else { None };
    open_pad(app, initials, changes);
}

/// Opens the pad on saved signature (initials) `i`, as its card's Change does. The active entry stays the one to
/// place until Apply.
pub(crate) fn change(app: &mut PdfCraftApp, initials: bool, i: usize) {
    let library = if initials { &app.initials } else { &app.signatures };
    if let Some(entry) = library.entries().get(i).cloned() {
        open_pad(app, initials, Some(entry));
    }
}

/// Opens the pad to change `changes`, or with `None` to add an entry.
fn open_pad(app: &mut PdfCraftApp, initials: bool, changes: Option<LabelledSignature>) {
    let library = if initials { &app.initials } else { &app.signatures };
    if changes.is_none() && library.is_full() {
        notify_full(app, initials);
        return;
    }
    let mut draft = SignatureDraft::new(initials, &app.comment_prefs.author);
    match changes.as_ref().map(|e| e.signature.clone()) {
        Some(SavedSignature::Typed(text)) => {
            draft.tab = SignatureTab::Type;
            draft.text = text;
        }
        Some(SavedSignature::Drawn(strokes)) => {
            draft.tab = SignatureTab::Draw;
            draft.strokes = strokes;
        }
        Some(SavedSignature::Image(image)) => {
            draft.tab = SignatureTab::Image;
            draft.image = Some(image);
        }
        None => {}
    }
    draft.editing = changes.is_some();
    app.signature_pad_changes = changes;
    let tab = scan::tab(app.host.clone(), app.wake.clone());
    // PLAN: assumed `dialogs::host::open<D: StackDialog>(app: &mut PdfCraftApp, dialog: D) -> DialogId` (pdf-hub-w2).
    crate::dialogs::host::open(app, SignaturePadDialog::new(draft).scan(tab));
}

/// The pad's answer: Apply changes the entry the pad opened on, or adds a new one (also when that entry was removed or
/// changed meanwhile, through automation), makes it active and selects its Fill & Sign tool; Cancel changes nothing.
/// A signature that the settings have no room for is refused with a note.
pub(crate) fn finish(app: &mut PdfCraftApp, result: DialogResult<SignaturePadResult>) {
    // A pad that another replaces answers Cancel once the new one is open, whose entry must then stay.
    let DialogResult::Ok(done) = result else { return };
    let changes = app.signature_pad_changes.take();
    let (library, other) = if done.initials { (&mut app.initials, &app.signatures) } else { (&mut app.signatures, &app.initials) };
    let place = changes.and_then(|opened| library.entries().iter().position(|e| *e == opened));
    if place.is_none() && library.is_full() {
        notify_full(app, done.initials);
        return;
    }
    if !library.has_room(other, place, &done.signature) {
        app.notify(tl!("There isn't enough room to save this. Use a smaller image, or remove a saved signature or initials."));
        return;
    }
    match place {
        Some(i) => library.replace(i, done.signature),
        None => library.add("", done.signature),
    };
    let tool = if done.initials { FillTool::Initials } else { FillTool::Signature };
    app.fill_tool = tool;
    app.quick_tool = crate::QuickTool::Fill(tool);
}

/// Says the signature (initials) list is full and how to make room.
pub(crate) fn notify_full(app: &mut PdfCraftApp, initials: bool) {
    app.notify(full_note(initials));
}

/// Why a full signature (initials) list takes no new entry, and how to make room.
pub(crate) fn full_note(initials: bool) -> String {
    let n = crate::fill_sign::MAX_SAVED_SIGNATURES.to_string();
    let template = if initials {
        tl!("You can keep up to {n} sets of initials. Remove one to add another.")
    } else {
        tl!("You can keep up to {n} signatures. Remove one to add another.")
    };
    crate::i18n::fmt(template, &[("n", &n)])
}

/// Asks whether to lock the placed signatures into the page before the save `pending` holds. The save waits in
/// `pending_lock` until [`finish_lock`] answers.
pub(crate) fn ask_lock(app: &mut PdfCraftApp, pending: PendingLock) {
    let id = pending.id;
    let suggest_copy = pending.target == crate::SaveTarget::InPlace && app.session.get(id).is_some_and(|doc| doc.path.is_some());
    app.pending_lock = Some(pending);
    let mut prompt = StandardPrompt::custom(
        tl!("A placed signature is a comment until it is locked: anyone with a PDF editor can move or remove it. Locking makes your Fill & Sign text, marks and signatures part of the page.")
            .to_string(),
    )
    .title(tl!("Lock your signature into the page?").to_string())
    .icon(craft::behavior::IconId::new("lock"))
    .button(PromptChoice::Proceed, tl!("Lock and save").to_string())
    .button(PromptChoice::Alternate, tl!("Keep editable").to_string())
    .button(PromptChoice::Cancel, tl!("Cancel").to_string())
    // Production's order: Keep editable between Cancel and Lock and save.
    .alternate_role(craft::ui::sections::DialogRole::Alternative)
    .dont_show_again()
    .tag(id)
    .instance("lock-signatures");
    if suggest_copy {
        prompt = prompt.note(tl!("To keep the unsigned original, choose Cancel, then File > Save as… and use a different file name."));
    }
    app.prompts.lock_signatures = Some(crate::dialogs::host::open(app, prompt));
}

/// The lock question's answer. Lock and Keep editable save as asked, and the box remembers the choice; Cancel drops
/// the save.
pub(crate) fn finish_lock(ctx: &egui::Context, app: &mut PdfCraftApp, answer: PromptAnswer) {
    match answer.choice {
        PromptChoice::Proceed => app.answer_lock_signatures(ctx, true, answer.skip),
        PromptChoice::Alternate => app.answer_lock_signatures(ctx, false, answer.skip),
        _ => app.pending_lock = None,
    }
}
