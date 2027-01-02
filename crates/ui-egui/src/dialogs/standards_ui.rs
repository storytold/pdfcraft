//! Standards ▸ PDF/A: what the document declares, verifying it against PDF/A-2b or 3b, and
//! fixing what can be fixed (Save as PDF/A). Standards ▸ PDF/X: verifying it against PDF/X-1a,
//! PDF/X-3 or PDF/X-4 and exporting a separate PDF/X-4 copy.

use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Entry, Show as _, ShowCollection as _, ShowContainer as _, WordSetCx as _};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::{Shade, Text};
use craft::ui::form::Field;
use craft::ui::list::{Finding, Findings, FindingsList, FindingsSummary, FindingsWords, Severity};
use craft::ui::patterns::form_dialogs::FormDialog;
use craft::ui::pickers::Select;
use craft::ui::sections::{DialogRole, FooterButton};
use egui::Ui;
use pdfcraft_engine::pdfa::{Issue, Level};
use pdfcraft_engine::pdfx;

use crate::PdfCraftApp;

/// The dialog's remembered choice: the level.
#[derive(Clone, Debug, PartialEq)]
pub struct PdfaState {
    pub level: Level,
}

impl Default for PdfaState {
    fn default() -> Self {
        PdfaState { level: Level::A2b }
    }
}

/// The level as the value the form binds, which a form needs a default for.
#[derive(Clone, Debug, PartialEq)]
struct LevelForm {
    level: Level,
}

impl Default for LevelForm {
    fn default() -> Self {
        LevelForm { level: PdfaState::default().level }
    }
}

/// What a footer or body button asked for; `pdfa_pass` runs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Verify,
    Convert,
    Remove,
}

/// What the dialog shows of the document, which only the app can read.
#[derive(Clone, Debug, Default)]
struct Shown {
    declared: String,
    /// The label of the button that removes the PDF/A identification, when one is declared.
    remove: Option<String>,
    intents: Vec<String>,
    pdfx_intent: bool,
    /// The last verification; `None` until Verify runs and after the level changes, `Err` when it
    /// could not check the document.
    issues: Option<Result<Vec<Issue>, String>>,
}

/// Standards ▸ PDF/A, owned by the dialog host. Save as PDF/A and Verify keep it open.
pub(crate) struct PdfaDialog {
    id: DialogId,
    form: LevelForm,
    shown: Shown,
    action: Option<Action>,
}

fn removal() -> pdfcraft_engine::Edit {
    pdfcraft_engine::Edit::RemoveStandardId { standard: pdfcraft_engine::Standard::PdfA }
}

impl PdfCraftApp {
    /// What the active document declares: the text, the removal button's label and the output intents.
    fn standards_declared(&self) -> Shown {
        let doc = self.active_ids().and_then(|(_, id)| self.session.get(id));
        // Without an object graph the declaration was never read; that is not "none".
        if doc.is_some_and(|d| !d.editable()) {
            return Shown { declared: tl!("could not be read").to_string(), ..Shown::default() };
        }
        let declared = doc.map(|d| d.standards()).unwrap_or_default();
        let mut standards: Vec<String> = declared.pdfa.iter().map(|(p, c)| format!("PDF/A-{p}{}", c.to_lowercase())).collect();
        standards.extend(declared.pdfua.map(|p| format!("PDF/UA-{p}")));
        standards.extend(declared.pdfx.clone());
        let text = if standards.is_empty() { tl!("none").to_string() } else { standards.join(", ") };
        // Worded as Edit ▸ Undo will name it.
        let remove = declared.pdfa.is_some().then(|| crate::i18n::edit_label(&removal().label()));
        Shown { declared: text, remove, pdfx_intent: declared.pdfx_intent, intents: declared.output_intents.clone(), issues: None }
    }

    /// Opens the PDF/A dialog on the remembered level, with nothing verified yet.
    pub(crate) fn open_pdfa(&mut self) {
        let dialog = PdfaDialog { id: dialog_id("pdfa"), form: LevelForm { level: self.pdfa.level }, shown: self.standards_declared(), action: None };
        // PLAN: assumed `fn open<D: StackDialog>(app: &mut PdfCraftApp, dialog: D)` (pdf-hub-w2)
        crate::dialogs::host::open(self, dialog);
    }

    /// What PdfCraft's checks find in the active document at the chosen level; `Err` when the
    /// document's objects could not be read, so it was not checked.
    fn pdfa_verify(&self) -> Option<Result<Vec<Issue>, String>> {
        let (_, id) = self.active_ids()?;
        let level = self.pdfa.level;
        self.session.get(id).map(|d| d.pdfa_verify(level).map_err(|e| e.to_string()))
    }

    /// Converts, then what is left to fix; `None` when the conversion did not apply.
    fn pdfa_convert(&mut self, ctx: &egui::Context) -> Option<Result<Vec<Issue>, String>> {
        let level = self.pdfa.level;
        if !self.apply_edit(ctx, pdfcraft_engine::Edit::ConvertPdfA { level }) {
            return None;
        }
        let issues = match self.pdfa_verify().unwrap_or(Ok(Vec::new())) {
            Ok(issues) => issues,
            // Not checked: say nothing about what is left.
            Err(why) => return Some(Err(why)),
        };
        let left = issues.len();
        self.notify(if left == 0 {
            crate::i18n::fmt(
                tl!("PdfCraft's checks now find no problems for {level}. This is not a validator result. Save to keep the changes."),
                &[("level", level.label())],
            )
        } else if left == 1 {
            crate::i18n::fmt(tl!("Fixed what could be fixed; 1 problem remains"), &[])
        } else {
            crate::i18n::fmt(tl!("Fixed what could be fixed; {n} problems remain"), &[("n", &left.to_string())])
        });
        Some(Ok(issues))
    }

    /// Runs what the open PDF/A dialog asked for and refreshes what it shows of the document.
    pub(crate) fn pdfa_pass(&mut self, ctx: &egui::Context) {
        // PLAN: assumed `self.dialogs: DialogHost` with `fn get_mut<D: StackDialog>(&mut self) -> Option<&mut D>` (pdf-hub-w1 field, pdf-hub-w2 host)
        let Some((level, action)) = self.dialogs.get_mut::<PdfaDialog>().map(|d| (d.form.level, d.action.take())) else { return };
        self.pdfa.level = level;
        // `Some(x)` replaces the shown issues with `x`.
        let issues = match action {
            Some(Action::Verify) => Some(self.pdfa_verify()),
            Some(Action::Convert) => self.pdfa_convert(ctx).map(Some),
            Some(Action::Remove) => self.apply_edit(ctx, removal()).then_some(None),
            None => None,
        };
        let current = self.standards_declared();
        if let Some(d) = self.dialogs.get_mut::<PdfaDialog>() {
            let kept = d.shown.issues.take();
            d.shown = Shown { issues: issues.unwrap_or(kept), ..current };
        }
    }
}

impl StackDialog for PdfaDialog {
    type Result = ();

    fn id(&self) -> DialogId {
        self.id
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        let PdfaDialog { form, shown, action, .. } = self;
        let before = form.level;
        let out = FormDialog::new("PDF/A", Bind::bound(&mut *form))
            .ok_label(tl!("Save as PDF/A").to_string())
            .accept_stays_open(true)
            .cancel_label(tl!("Close").to_string())
            .alt_resets(false)
            .extra_buttons([FooterButton::new(tl!("Verify").to_string(), DialogRole::Other)])
            .show(ui, |ui, _, f| {
                Text::new(crate::i18n::fmt(tl!("Declared conformance: {shown}"), &[("shown", &shown.declared)])).show(ui);
                if let Some(label) = &shown.remove
                    && Button::new(label.clone()).show(ui).clicks > 0
                {
                    *action = Some(Action::Remove);
                }
                if !shown.intents.is_empty() {
                    let list = shown.intents.join(", ");
                    Text::new(crate::i18n::fmt(tl!("Output intent: {list}"), &[("list", &list)])).shade(Shade::Muted).show(ui);
                }
                let levels = [Level::A2b, Level::A3b].map(|l| Entry::new(l, l.label().to_string()));
                let caption = tl!("Conformance level:").to_string();
                Field::new(caption.clone()).show(ui, |ui, _| {
                    if let Some(l) = Select::new(caption.clone(), Bind::given(f.level), &levels).show(ui).value().copied() {
                        f.level = l;
                    }
                });
                match &shown.issues {
                    None => {
                        Text::new(tl!("Verify to see what the document needs.").to_string()).shade(Shade::Muted).show(ui);
                    }
                    Some(Err(why)) => {
                        Text::new(crate::i18n::fmt(tl!("Could not verify: {why}"), &[("why", why)])).show(ui);
                    }
                    Some(Ok(v)) if v.is_empty() => {
                        Text::new(crate::i18n::fmt(
                            tl!("PdfCraft's checks found no problems for {level}. This is not a validator result."),
                            &[("level", f.level.label())],
                        ))
                        .show(ui);
                    }
                    Some(Ok(v)) => {
                        let findings: Vec<Finding> = v.iter().enumerate().map(|(n, i)| finding(n as u64, i)).collect();
                        FindingsSummary::new(&findings).show(ui);
                        // The dialog's body scrolls: the list takes its full height and owns no scroll of its own.
                        FindingsList::new(tl!("PDF/A problems").to_string()).natural_height(true).show_items(
                            ui,
                            &Findings::new(&findings),
                            &mut |key, icx| findings[*key as usize].row(&icx.words::<FindingsWords>()),
                        );
                    }
                }
                true
            });
        if form.level != before {
            shown.issues = None;
        }
        match out.picked {
            Some(0) => *action = Some(Action::Convert),
            Some(2) => *action = Some(Action::Verify),
            _ => {}
        }
        if out.accepted.is_some() {
            *action = Some(Action::Convert);
            None
        } else {
            out.closed.map(|_| DialogResult::Cancel)
        }
    }
}

/// An issue as a finding. The verifier hands the wording over whole, with the document's own name apart from it, so
/// the problem reads in this language and the name as it is.
fn finding(id: u64, i: &Issue) -> Finding {
    let page = i.page.map(|p| crate::i18n::fmt(tl!(" (page {p})"), &[("p", &(p + 1).to_string())])).unwrap_or_default();
    let fix = if i.fixable { String::new() } else { tl!("  · not fixable here").to_string() };
    Finding::new(id, Severity::Error, format!("{}{page}", i.said(&crate::i18n::words))).detail(format!("ISO 19005 {}{fix}", i.clause))
}

/// The PDF/X level as the value the form binds.
#[derive(Clone, Debug, PartialEq)]
struct PdfxForm {
    level: pdfx::Level,
}

impl Default for PdfxForm {
    fn default() -> Self {
        PdfxForm { level: pdfx::Level::X4 }
    }
}

/// The document a result is about, and its edit generation when it was verified.
type Verified = (pdfcraft_engine::DocId, u64);

/// Standards ▸ PDF/X. Verification and export both leave the open document unchanged.
#[derive(Clone, Copy)]
enum Export {
    Embedded,
    ChooseProfile,
}

pub(crate) struct PdfxDialog {
    id: DialogId,
    form: PdfxForm,
    declared: String,
    intents: Vec<String>,
    pdfx_intent: bool,
    /// The last verification and what it is about: shown only while that document, unchanged, is
    /// the active one. `None` until Verify runs and after the level changes.
    found: Option<(Verified, Vec<pdfx::Finding>)>,
    verify: bool,
    export: Option<Export>,
}

impl PdfCraftApp {
    /// Standards ▸ PDF/X: opens the dialog on the level the document declares, else PDF/X-4.
    pub(crate) fn open_pdfx(&mut self) {
        let declared = self.active_ids().and_then(|(_, id)| self.session.get(id)).and_then(|d| d.pdfx_declared());
        self.open_pdfx_level(declared.unwrap_or(pdfx::Level::X4));
    }

    pub(crate) fn open_pdfx4_export(&mut self) {
        self.open_pdfx_level(pdfx::Level::X4);
    }

    fn open_pdfx_level(&mut self, level: pdfx::Level) {
        let form = PdfxForm { level };
        let Shown { declared, intents, pdfx_intent, .. } = self.standards_declared();
        crate::dialogs::host::open(
            self,
            PdfxDialog { id: dialog_id("pdfx"), form, declared, intents, pdfx_intent, found: None, verify: false, export: None },
        );
    }

    fn pick_pdfx4_profile(&mut self, id: pdfcraft_engine::DocId) {
        let request =
            craft::host::PickRequest::open("pdfx4.profile").title(tl!("Choose a printer profile").to_string()).filter("ICC", &["icc", "icm"]);
        let target = self.pick_target(Some(id));
        self.pick_file(request, target, move |app, ctx, picked| {
            if let craft::host::Picked::Paths(paths) = &picked
                && let Some(path) = paths.first()
                && !matches!(app.host.files().read_metadata(path), Ok((true, size)) if size <= pdfx::MAX_PROFILE_BYTES as u64)
            {
                app.notify_tr("Choose a readable printer profile up to 16 MiB.");
                return;
            }
            match app.read_picked(picked) {
                Ok(files) => {
                    if let Some((name, data)) = files.first() {
                        let condition = std::path::Path::new(name).file_stem().and_then(|s| s.to_str()).unwrap_or("Custom");
                        // Text may have changed while the file picker was open.
                        if app.commit_typing_in(ctx, id) {
                            app.save_pdfx4_copy(id, Some((data, condition)));
                        }
                    }
                }
                Err((name, e)) => app.notify_fmt("Couldn't read {name}: {e}", &[("name", &name), ("e", &e)]),
            }
        });
    }

    fn save_pdfx4_copy(&mut self, id: pdfcraft_engine::DocId, profile: Option<(&[u8], &str)>) {
        let bytes = match self.session.pdfx4_bytes(id, profile) {
            Ok(bytes) => bytes,
            Err(e) => {
                self.notify_fmt("Could not save: {e}", &[("e", &e.to_string())]);
                return;
            }
        };
        let Some(doc) = self.session.get(id) else { return };
        let stem = std::path::Path::new(&doc.name).file_stem().and_then(|s| s.to_str()).unwrap_or("Document");
        let files = vec![(format!("{stem} (PDF-X-4).pdf"), bytes)];
        #[cfg(not(target_arch = "wasm32"))]
        {
            let title = tl!("Choose a folder for the PDF/X-4 copy").to_string();
            self.write_files_then(files, &title, Some(id), true, |_, _| {});
        }
        #[cfg(target_arch = "wasm32")]
        self.download_files_with_intent(&files, craft::host::WriteIntent::Copy);
    }

    /// Runs what the open PDF/X dialog asked for and refreshes what it shows of the document.
    pub(crate) fn pdfx_pass(&mut self, ctx: &egui::Context) {
        let Some((level, verify, export)) =
            self.dialogs.get_mut::<PdfxDialog>().map(|d| (d.form.level, std::mem::take(&mut d.verify), d.export.take()))
        else {
            return;
        };
        let asked = verify || export.is_some();
        // What's typed in an open text box is part of the document (#10895). When it can't be
        // put there, neither action runs: the reason is on screen.
        let (verify, export) = match self.active_ids() {
            Some((_, id)) if asked && !self.commit_typing_in(ctx, id) => (false, None),
            _ => (verify, export),
        };
        if let Some(export) = export
            && let Some((_, id)) = self.active_ids()
            && level == pdfx::Level::X4
        {
            match export {
                Export::Embedded => self.save_pdfx4_copy(id, None),
                Export::ChooseProfile => self.pick_pdfx4_profile(id),
            }
        }
        let doc = self.active_ids().and_then(|(_, id)| self.session.get(id).map(|d| (id, d)));
        let about = doc.map(|(id, d)| (id, d.edit_generation()));
        let found = doc.filter(|_| verify).map(|(_, d)| d.pdfx_verify(level));
        let Shown { declared, intents, pdfx_intent, .. } = self.standards_declared();
        if let Some(d) = self.dialogs.get_mut::<PdfxDialog>() {
            (d.declared, d.intents, d.pdfx_intent) = (declared, intents, pdfx_intent);
            if let Some(found) = &found {
                d.found = about.zip(found.clone());
            }
            // A result about another document, or about this one before it changed, is not shown:
            // the dialog asks for Verify again.
            d.found.take_if(|(verified, _)| Some(*verified) != about);
        }
        // Nothing to verify in a document PdfCraft can't read for editing (an empty list would
        // say it conforms): the notice says why.
        if matches!(found, Some(None)) {
            self.notify_tr("This document can't be checked: it couldn't be read for editing");
        }
    }
}

impl StackDialog for PdfxDialog {
    type Result = ();

    fn id(&self) -> DialogId {
        self.id
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        let PdfxDialog { form, declared, intents, pdfx_intent, found, verify, export, .. } = self;
        let before = form.level;
        let out = FormDialog::new("PDF/X", Bind::bound(&mut *form))
            .ok_label(tl!("Verify").to_string())
            .accept_stays_open(true)
            .cancel_label(tl!("Close").to_string())
            .alt_resets(false)
            .show(ui, |ui, _, f| {
                Text::new(crate::i18n::fmt(tl!("Declared conformance: {shown}"), &[("shown", declared)])).show(ui);
                if !intents.is_empty() {
                    let list = intents.join(", ");
                    Text::new(crate::i18n::fmt(tl!("Output intent: {list}"), &[("list", &list)])).shade(Shade::Muted).show(ui);
                }
                let levels = pdfx::Level::ALL.map(|l| Entry::new(l, l.label().to_string()));
                let caption = tl!("Conformance level:").to_string();
                Field::new(caption.clone()).show(ui, |ui, _| {
                    if let Some(l) = Select::new(caption.clone(), Bind::given(f.level), &levels).show(ui).value().copied() {
                        f.level = l;
                    }
                });
                if f.level == pdfx::Level::X4 {
                    Text::new(tl!("Save a separate copy with a printer profile. Colours and transparency stay as drawn. Check the copy with a prepress validator.").to_string()).shade(Shade::Muted).show(ui);
                    if Button::new(tl!("Save PDF/X-4 with a printer profile…").to_string()).show(ui).clicks > 0 {
                        *export = Some(Export::ChooseProfile);
                    }
                    if *pdfx_intent && Button::new(tl!("Save PDF/X-4 with the existing output intent…").to_string()).show(ui).clicks > 0 {
                        *export = Some(Export::Embedded);
                    }
                }
                match found {
                    None => {
                        Text::new(tl!("Verify to see what the document needs.").to_string()).shade(Shade::Muted).show(ui);
                    }
                    Some((_, v)) if v.is_empty() => {
                        Text::new(crate::i18n::fmt(
                            tl!("PdfCraft's checks found no problems for {level}. This is not a validator result."),
                            &[("level", f.level.label())],
                        ))
                        .show(ui);
                    }
                    Some((_, v)) => {
                        let findings: Vec<Finding> = v.iter().enumerate().map(|(n, i)| pdfx_finding(n as u64, before, i)).collect();
                        FindingsSummary::new(&findings).show(ui);
                        FindingsList::new(tl!("PDF/X problems").to_string()).natural_height(true).show_items(
                            ui,
                            &Findings::new(&findings),
                            &mut |key, icx| findings[*key as usize].row(&icx.words::<FindingsWords>()),
                        );
                    }
                }
                true
            });
        if form.level != before {
            *found = None;
        }
        if out.accepted.is_some() || out.picked == Some(0) {
            *verify = true;
            None
        } else {
            out.closed.map(|_| DialogResult::Cancel)
        }
    }
}

/// A PDF/X problem as a finding, with where the rule comes from and the object it was found in as
/// PDF names them: the same in every language.
fn pdfx_finding(id: u64, level: pdfx::Level, f: &pdfx::Finding) -> Finding {
    let page = f.page.map(|p| crate::i18n::fmt(tl!(" (page {p})"), &[("p", &(p + 1).to_string())])).unwrap_or_default();
    let object = f.object.map(|n| format!(" · {n} 0 obj")).unwrap_or_default();
    Finding::new(id, Severity::Error, format!("{}{page}", f.said(&crate::i18n::words))).detail(format!(
        "{} · {} · {}{object}",
        level.standard(),
        f.clause,
        f.rule
    ))
}

#[cfg(test)]
mod wording_tests {
    /// The Standards panel reports what PdfCraft's own checks found; only a run of an external
    /// validator can state the stronger thing, and none is recorded here.
    #[test]
    fn no_standards_panel_wording_claims_conformance() {
        let source = include_str!("standards_ui.rs");
        // Built in pieces so that this file does not match itself.
        for phrase in [concat!("conform", "s to"), concat!("now ", "conforms")] {
            assert!(!source.contains(phrase), "a standards message makes a claim only a validator run can make: {phrase}");
        }
    }
}
