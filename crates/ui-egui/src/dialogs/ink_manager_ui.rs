// Adapted from pdfcer-gui `pdfcer-gui-printdialog/src/prepress/inks.rs`, `apply.rs` and
// `text/inks.rs` at d0b64896c904 (MIT, Copyright (c) 2026 Ken Mantle (KenM76)), re-laid out in
// this app's components.

//! Print production ▸ Ink Manager: the document's inks, and for each spot ink whether to keep it,
//! print it as another ink or convert it to process colour. Applying is one undoable edit; Cancel
//! changes nothing. The dialog follows the active document: another document, or an edit made
//! meanwhile, closes it or lists the inks again, so a choice never lands on the wrong file.

use std::collections::BTreeMap;

use craft::theme::variant::Tone;
use craft::ui::contract::{Bind, Entry, Show as _};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::{Shade, Text};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::patterns::form_dialogs::FormDialog;
use craft::ui::pickers::Select;
use craft::ui::style::TypeRole;
use egui::Ui;
use pdfcraft_engine::ink_manager::{InkChoiceError, InkChoices, InkOutcome, PROCESS_INKS, check_choices};
use pdfcraft_engine::pdfa::InkList;
use pdfcraft_engine::{DocId, Document};

use crate::PdfCraftApp;

/// What to do with one spot ink.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
enum Choice {
    #[default]
    Keep,
    Convert,
    /// Print as this ink.
    As(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Draft {
    choices: BTreeMap<String, Choice>,
}

impl Draft {
    /// The choices as the engine takes them, in the list's order.
    fn to_choices(&self, list: &InkList) -> InkChoices {
        let mut out = InkChoices::default();
        for ink in list.inks.iter().filter(|i| !i.process) {
            match self.choices.get(&ink.name) {
                Some(Choice::As(to)) => out.aliases.push((ink.name.clone(), to.clone())),
                Some(Choice::Convert) => out.convert.push(ink.name.clone()),
                _ => {}
            }
        }
        out
    }
}

/// The answered dialog: the choices, and the document and edit generation they were made against.
pub(crate) struct InkAnswer {
    doc: DocId,
    generation: u64,
    choices: InkChoices,
}

/// The ink manager, owned by the dialog host.
pub(crate) struct InkManagerDialog {
    id: DialogId,
    doc: DocId,
    name: String,
    generation: u64,
    list: Option<InkList>,
    /// Why the document can't be changed, when it can't.
    blocked: Option<String>,
    signed: bool,
    draft: Draft,
    /// The choices the engine last tried on a copy of the document, and why it refused them.
    planned: Option<InkChoices>,
    plan_problem: Option<String>,
}

impl InkManagerDialog {
    fn new(doc_id: DocId, doc: &Document) -> Self {
        let mut d = InkManagerDialog {
            id: dialog_id("ink-manager"),
            doc: doc_id,
            name: String::new(),
            generation: 0,
            list: None,
            blocked: None,
            signed: false,
            draft: Draft::default(),
            planned: None,
            plan_problem: None,
        };
        d.load(doc);
        d
    }

    /// Reads the document again and drops every choice made against the old listing.
    fn load(&mut self, doc: &Document) {
        self.name = doc.display_name();
        self.generation = doc.edit_generation();
        self.list = doc.inks();
        self.signed = doc.is_signed();
        self.draft = Draft::default();
        self.planned = None;
        self.plan_problem = None;
        self.blocked = if !doc.editable() {
            Some(doc.read_only_reason.clone().unwrap_or_else(|| tl!("The document can't be edited.").to_string()))
        } else if !doc.allows_modification() {
            Some(tl!("The document's permissions don't allow changes.").to_string())
        } else {
            None
        };
    }

    /// Why Apply is unavailable, or `None` when the choices can be applied.
    fn problem(&self) -> Option<String> {
        if let Some(why) = &self.blocked {
            return Some(why.clone());
        }
        if self.signed {
            return Some(tl!("The document is signed, so its inks can't be changed.").to_string());
        }
        let list = self.list.as_ref()?;
        if has_no_spots(list) {
            return Some(tl!("This document has no spot inks.").to_string());
        }
        match check_choices(list, &self.draft.to_choices(list)) {
            Ok(()) => self.plan_problem.clone(),
            Err(InkChoiceError::Nothing) => Some(tl!("Choose what to do with at least one spot ink.").to_string()),
            Err(e) => Some(explain(&e)),
        }
    }

    /// The choices to try on a copy of the document: only choices that pass the shared checks.
    fn to_plan(&self) -> Option<InkChoices> {
        let list = self.list.as_ref()?;
        let choices = self.draft.to_choices(list);
        (self.blocked.is_none() && !self.signed && check_choices(list, &choices).is_ok()).then_some(choices)
    }
}

/// A complete list that names no spot ink, so there is nothing to choose.
fn has_no_spots(list: &InkList) -> bool {
    list.complete && list.dropped == 0 && list.inks.iter().all(|i| i.process)
}

/// The engine's reason as a sentence.
fn sentence(why: &str) -> String {
    let mut chars = why.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// The refusal in the user's language.
fn explain(e: &InkChoiceError) -> String {
    use crate::i18n::fmt;
    match e {
        InkChoiceError::Incomplete => tl!("The inks could not all be listed, so nothing can be changed safely.").to_string(),
        InkChoiceError::Nothing => tl!("Choose what to do with at least one spot ink.").to_string(),
        InkChoiceError::ListedTwice(n) => fmt(tl!("The document lists the ink {ink} twice, so a choice for it would be ambiguous."), &[("ink", n)]),
        InkChoiceError::Unknown(n) => fmt(tl!("The document names no ink {ink}."), &[("ink", n)]),
        InkChoiceError::Process(n) => fmt(tl!("{ink} is a process ink and can't be changed."), &[("ink", n)]),
        InkChoiceError::ChosenTwice(n) => fmt(tl!("The ink {ink} has two choices."), &[("ink", n)]),
        InkChoiceError::OntoItself(n) => fmt(tl!("The ink {ink} can't print as itself."), &[("ink", n)]),
        InkChoiceError::NoSuchTarget { from, to } => {
            fmt(tl!("{from} can't print as {to}: the document names no such ink."), &[("from", from), ("to", to)])
        }
        InkChoiceError::Loop { a, b } => fmt(tl!("{a} and {b} would print as each other."), &[("a", a), ("b", b)]),
        InkChoiceError::Chain { from, to } => fmt(
            tl!("{from} prints as {to}, which is itself printed as another ink: choose that ink for {from} instead."),
            &[("from", from), ("to", to)],
        ),
    }
}

/// The inks `name` may print as: every other listed ink, then the process inks not yet listed.
fn targets(list: &InkList, name: &str) -> Vec<String> {
    let mut out: Vec<String> = list.inks.iter().filter(|i| i.name != name).map(|i| i.name.clone()).collect();
    for p in PROCESS_INKS {
        if !out.iter().any(|n| n == p) && p != name {
            out.push(p.to_owned());
        }
    }
    out
}

const NAME_WIDTH: f32 = 260.0;
const KIND_WIDTH: f32 = 80.0;
const ALT_WIDTH: f32 = 130.0;
const PAGES_WIDTH: f32 = 60.0;
/// Up to this many inks the dialog sizes to its rows; beyond it the dialog is roomy and the rows scroll.
const FEW_INKS: usize = 8;
const ROW_HEIGHT: f32 = 30.0;

fn cell(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(egui::vec2(width, ROW_HEIGHT), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_width(width);
        add(ui);
    });
}

fn heading(ui: &mut Ui, width: f32, text: &str) {
    cell(ui, width, |ui| {
        Text::new(text.to_owned()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
    });
}

/// One row of the table; a spot ink also gets its choice.
fn row(ui: &mut Ui, list: &InkList, index: usize, draft: &mut Draft, editable: bool) {
    let Some(ink) = list.inks.get(index) else { return };
    ui.horizontal(|ui| {
        cell(ui, NAME_WIDTH, |ui| {
            ui.add(egui::Label::new(ink.name.as_str()).truncate()).on_hover_text(ink.name.as_str());
        });
        let kind = if ink.process { tl!("Process") } else { tl!("Spot") };
        cell(ui, KIND_WIDTH, |ui| {
            ui.label(kind.to_string());
        });
        cell(ui, ALT_WIDTH, |ui| {
            let alt = ink.alternates.join(", ");
            ui.add(egui::Label::new(alt.as_str()).truncate()).on_hover_text(alt.as_str());
        });
        cell(ui, PAGES_WIDTH, |ui| {
            ui.label(ink.pages.len().to_string());
        });
        if !ink.process {
            choice(ui, list, ink.name.as_str(), draft, editable);
        }
    });
}

/// The "Prints as" picker of spot ink `name`.
fn choice(ui: &mut Ui, list: &InkList, name: &str, draft: &mut Draft, editable: bool) {
    let to = targets(list, name);
    let current = draft.choices.get(name).cloned().unwrap_or_default();
    let at = match &current {
        Choice::Keep => 0,
        Choice::Convert => 1,
        Choice::As(t) => to.iter().position(|n| n == t).map_or(0, |p| p + 2),
    };
    let mut entries = vec![Entry::new(0usize, tl!("Keep as a spot ink").to_string()), Entry::new(1, tl!("Convert to process colour").to_string())];
    for (i, t) in to.iter().enumerate() {
        entries.push(Entry::new(i + 2, crate::i18n::fmt(tl!("Print as {ink}"), &[("ink", t)])));
    }
    let label = crate::i18n::fmt(tl!("Prints as, {ink}"), &[("ink", name)]);
    ui.add_enabled_ui(editable, |ui| {
        if let Some(picked) = Select::new(label, Bind::given(at), &entries).show(ui).value().copied() {
            let next = match picked {
                0 => Choice::Keep,
                1 => Choice::Convert,
                p => to.get(p - 2).cloned().map_or(Choice::Keep, Choice::As),
            };
            if next == Choice::Keep {
                draft.choices.remove(name);
            } else {
                draft.choices.insert(name.to_owned(), next);
            }
        }
    });
}

impl InkManagerDialog {
    /// The notices above the table, then the table.
    fn body(&mut self, ui: &mut Ui) {
        let refusal =
            self.problem().filter(|_| self.blocked.is_none() && !self.draft.choices.is_empty() && self.list.as_ref().is_some_and(|l| l.complete));
        let Self { name, list, blocked, signed, draft, .. } = self;
        let editable = blocked.is_none() && !*signed;
        Notice::new(
            Tone::Info,
            tl!("This edits the document itself: the saved file carries the new inks. It is not a print setting. One undo takes the whole change back.")
                .to_string(),
        )
        .layout(NoticeLayout::Inline)
        .show(ui);
        if *signed {
            Notice::new(Tone::Warn, tl!("The document is signed, so its inks can't be changed.").to_string()).layout(NoticeLayout::Inline).show(ui);
        }
        if let Some(why) = blocked {
            Notice::new(Tone::Bad, why.clone()).layout(NoticeLayout::Inline).show(ui);
        }
        if let Some(why) = refusal {
            Notice::new(Tone::Bad, why).layout(NoticeLayout::Inline).show(ui);
        }
        Text::new(name.clone()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
        let Some(list) = list else {
            Text::new(tl!("The inks of this document can't be read.").to_string()).show(ui);
            return;
        };
        if list.inks.is_empty() && list.complete && list.dropped == 0 {
            Text::new(tl!("No colour space in this document names an ink.").to_string()).show(ui);
            return;
        }
        if has_no_spots(list) {
            Notice::new(Tone::Info, tl!("This document has no spot inks.").to_string()).layout(NoticeLayout::Inline).show(ui);
        }
        if !list.complete || list.dropped > 0 {
            Notice::new(Tone::Warn, tl!("This list may be missing inks: the document has more than could be read.").to_string())
                .layout(NoticeLayout::Inline)
                .show(ui);
        }
        table(ui, list, draft, editable);
    }
}

fn table(ui: &mut Ui, list: &InkList, draft: &mut Draft, editable: bool) {
    ui.horizontal(|ui| {
        heading(ui, NAME_WIDTH, tl!("Ink"));
        heading(ui, KIND_WIDTH, tl!("Type"));
        heading(ui, ALT_WIDTH, tl!("Alternate"));
        heading(ui, PAGES_WIDTH, tl!("Pages"));
        heading(ui, 200.0, tl!("Prints as"));
    });
    if list.inks.len() <= FEW_INKS {
        for i in 0..list.inks.len() {
            row(ui, list, i, draft, editable);
        }
        return;
    }
    // The dialog sizes its body in a sizing pass inside the same egui pass as the real run, with the list in a
    // different rect; the same id in both is an id clash, so the sizing run has an id of its own.
    let salt = ("ink-manager-rows", ui.is_sizing_pass());
    egui::ScrollArea::both().id_salt(salt).auto_shrink([false, false]).show_rows(ui, ROW_HEIGHT, list.inks.len(), |ui, range| {
        for i in range {
            row(ui, list, i, draft, editable);
        }
    });
}

impl StackDialog for InkManagerDialog {
    type Result = InkAnswer;

    fn id(&self) -> DialogId {
        self.id
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<InkAnswer>> {
        let problem = self.problem();
        let ok = problem.is_none();
        let mut draft = self.draft.clone();
        let roomy = self.list.as_ref().is_some_and(|l| l.inks.len() > FEW_INKS);
        let mut form = FormDialog::new(tl!("Ink Manager").to_string(), Bind::bound(&mut draft))
            .ok_label(tl!("Apply").to_string())
            .ok_enabled(ok)
            .shaped(|d| d.resizable(true).roomy(roomy));
        if let Some(problem) = problem {
            form = form.ok_reason(problem);
        }
        let this = &mut *self;
        let shown = form.show(ui, |ui, _, d| {
            this.draft = d.clone();
            this.body(ui);
            *d = this.draft.clone();
            true
        });
        // The footer's Reset restores the bound copy after the body ran, so it is read back here.
        self.draft = draft;
        match (shown.accepted, shown.closed) {
            (Some(_), _) => self
                .list
                .as_ref()
                .map(|l| DialogResult::Ok(InkAnswer { doc: self.doc, generation: self.generation, choices: self.draft.to_choices(l) })),
            (None, Some(_)) => Some(DialogResult::Cancel),
            (None, None) => None,
        }
    }
}

impl PdfCraftApp {
    /// Opens the Ink Manager over the active document.
    pub(crate) fn open_ink_manager(&mut self) {
        let Some((_, id)) = self.active_ids() else { return };
        let Some(doc) = self.session.get(id) else { return };
        let dialog = InkManagerDialog::new(id, doc);
        crate::dialogs::host::open(self, dialog);
    }

    /// Keeps the open Ink Manager on the active document, tries its choices on a copy of the document, and applies
    /// them when it was answered with Apply.
    pub(crate) fn ink_manager_pass(&mut self, ctx: &egui::Context) {
        if let Some(DialogResult::Ok(answer)) = self.dialogs.take::<InkManagerDialog>() {
            self.apply_ink_choices(ctx, &answer);
            return;
        }
        let Some((doc_id, generation)) = self.dialogs.get::<InkManagerDialog>().map(|d| (d.doc, d.generation)) else { return };
        let active = self.active_ids().map(|(_, id)| id);
        if active != Some(doc_id) || self.session.get(doc_id).is_none() {
            self.dialogs.cancel::<InkManagerDialog>(ctx);
            self.notify_tr("The Ink Manager closed because the active document changed. Nothing was changed.");
            return;
        }
        let Some(doc) = self.session.get(doc_id) else { return };
        if doc.edit_generation() != generation {
            if let Some(dialog) = self.dialogs.get_mut::<InkManagerDialog>() {
                dialog.load(doc);
            }
            return;
        }
        self.plan_ink_draft(ctx, doc_id);
    }

    /// Tries the dialog's choices on a copy of the document when they changed, so a refusal only the engine can
    /// find is shown while the choices are still there.
    fn plan_ink_draft(&mut self, ctx: &egui::Context, doc_id: DocId) {
        let Some(wanted) = self.dialogs.get::<InkManagerDialog>().map(InkManagerDialog::to_plan) else { return };
        if self.dialogs.get::<InkManagerDialog>().is_some_and(|d| d.planned == wanted) {
            return;
        }
        let why = wanted.as_ref().and_then(|c| match self.session.plan_ink_choices(doc_id, c) {
            Ok(_) => None,
            Err(pdfcraft_engine::EditError::Invalid(why)) => Some(sentence(&why)),
            Err(e) => Some(sentence(&e.to_string())),
        });
        if let Some(dialog) = self.dialogs.get_mut::<InkManagerDialog>() {
            dialog.planned = wanted;
            dialog.plan_problem = why;
        }
        ctx.request_repaint();
    }

    /// Plans on a copy first, then makes the one edit and says what it did. Choices made against another
    /// document, or an earlier state of this one, change nothing.
    fn apply_ink_choices(&mut self, ctx: &egui::Context, answer: &InkAnswer) {
        let id = answer.doc;
        let current = self.active_ids().is_some_and(|(_, active)| active == id);
        if !current || self.session.get(id).is_none() {
            self.notify_tr("The Ink Manager closed because the active document changed. Nothing was changed.");
            return;
        }
        if self.session.get(id).is_some_and(|d| d.edit_generation() != answer.generation) {
            self.notify_tr("The document changed while the Ink Manager was open. Nothing was changed.");
            return;
        }
        let plan = match self.session.plan_ink_choices(id, &answer.choices) {
            Ok(plan) => plan,
            Err(e) => {
                self.notify_error(e);
                return;
            }
        };
        let unused = plan.outcomes.iter().filter(|r| r.outcome == InkOutcome::Unused).map(|r| r.ink.as_str()).collect::<Vec<_>>().join(", ");
        let Some(edit) = plan.edit.clone() else {
            self.notify_fmt("Nothing needed changing, because nothing uses these inks: {inks}", &[("inks", &unused)]);
            return;
        };
        if self.apply_edit(ctx, edit) {
            if !unused.is_empty() {
                self.notify_fmt("Left as they were, because nothing uses them: {inks}", &[("inks", &unused)]);
            }
            let aliased = plan.aliases.len().to_string();
            let inks = plan.converted.as_ref().map_or(0, |done| done.inks.len());
            if inks == 0 {
                self.notify_fmt("Ink Manager: inks printed as another ink: {a}", &[("a", &aliased)]);
            } else {
                let inks = inks.to_string();
                self.notify_fmt(
                    "Ink Manager: inks printed as another ink: {a}; inks converted to process colour: {c}",
                    &[("a", &aliased), ("c", &inks)],
                );
            }
            if let Some(done) = &plan.converted {
                if !done.overprint_changed.is_empty() {
                    let n = done.overprint_changed.len().to_string();
                    self.notify_fmt("Objects painted with overprint now print differently: {n}", &[("n", &n)]);
                }
                if !done.notes.is_empty() {
                    self.notify(done.notes.join(" "));
                }
            }
        }
    }
}
