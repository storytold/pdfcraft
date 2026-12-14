//! Security: passwords, permissions, and what the document is protected with.

use std::path::PathBuf;

use cpui::Ui;
use pdfcraft_engine::{Algorithm, Changes, Edit, EditError, Hidden, Printing, Protection, SecuritySummary, SignatureInfo, pdfa, sign};

use crate::app::Shell;
use crate::panels::Panel;
use crate::text::{fill, tr};
use crate::tools::apply;

/// The compatibility levels, as the engine names them.
fn algorithms() -> [(Algorithm, &'static str); 4] {
    [
        (Algorithm::Aes256, tr("Acrobat X and later (256-bit AES)")),
        (Algorithm::Aes128, tr("Acrobat 7.0 and later (128-bit AES)")),
        (Algorithm::Rc4_128, tr("Acrobat 5.0 and later (128-bit RC4)")),
        (Algorithm::Rc4_40, tr("Acrobat 3.0 and later (40-bit RC4)")),
    ]
}

/// What printing a protected document allows.
fn printing() -> [(Printing, &'static str); 3] {
    [(Printing::None, tr("None")), (Printing::Low, tr("Low Resolution (150 dpi)")), (Printing::High, tr("High Resolution"))]
}

/// What changes a protected document allows.
fn changes() -> [(Changes, &'static str); 5] {
    [
        (Changes::None, tr("None")),
        (Changes::Pages, tr("Inserting, deleting, and rotating pages")),
        (Changes::FillSign, tr("Filling in form fields and signing existing signature fields")),
        (Changes::CommentFillSign, tr("Commenting, filling in form fields, and signing existing signature fields")),
        (Changes::AnyExceptExtract, tr("Any except extracting pages")),
    ]
}

/// The PDF/A conformance levels.
const LEVELS: [(pdfa::Level, &str); 2] = [(pdfa::Level::A2b, "PDF/A-2b"), (pdfa::Level::A3b, "PDF/A-3b")];

/// What this module remembers between frames: its dialogs and their options.
#[derive(Default)]
pub struct State {
    /// The Protect Using Password dialog.
    protect: Option<ProtectDraft>,
    /// The permissions password prompt.
    unlock: Option<UnlockDraft>,
    /// Whether the security properties dialog is open.
    properties: bool,
    /// The Remove Hidden Information dialog.
    hidden: Option<HiddenDraft>,
    /// The PDF/A dialog.
    pdfa: Option<PdfaDraft>,
}

/// Runs the command `id` when it is one of this module's; returns whether it was.
pub fn run(shell: &mut Shell, id: &str, _ui: &mut Ui<'_>) -> bool {
    match id {
        "protect.password" => open_protect(shell),
        "protect.remove" => remove_protection(shell),
        "protect.unlock" => open_unlock(shell),
        "protect.properties" => open_properties(shell),
        "protect.remove_hidden" => open_hidden(shell),
        "standards.pdfa" => open_pdfa(shell),
        "sign.validate" => validate_signatures(shell),
        _ => false,
    }
}

/// Whether one of this module's dialogs is open. The page view leaves the pointer alone
/// while one is, so a click meant for the dialog does not reach the pages behind it.
pub fn dialog_open(shell: &Shell) -> bool {
    let state = &shell.protect;
    state.protect.is_some() || state.unlock.is_some() || state.properties || state.hidden.is_some() || state.pdfa.is_some()
}

/// Draws the module's dialog, when one is open.
pub fn dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    protect_dialog(shell, ui);
    unlock_dialog(shell, ui);
    properties_dialog(shell, ui);
    hidden_dialog(shell, ui);
    pdfa_dialog(shell, ui);
}

/// Draws the side panel `panel` when it is one of this module's; returns whether it drew it.
pub fn panel(shell: &mut Shell, ui: &mut Ui<'_>, panel: Panel) -> bool {
    if panel != Panel::Signatures {
        return false;
    }
    let Some(doc) = shell.active_doc() else { return true };
    let rows: Vec<SignatureRow> = doc.signatures.iter().map(signature_row).collect();
    let mut go = None;
    ui.list(rows.len()).row_height(48.0).fill().show(|ui, row| {
        let row = &rows[row];
        let (_, response) = ui.row().w_fill().h_fill().px(6.0).gap(6.0).items_center().children_with_response(|ui| {
            ui.column().w_fill().gap(1.0).children(|ui| {
                ui.text(row.who.clone()).truncate();
                ui.text(row.what.clone()).muted().truncate();
            });
        });
        if response.clicked() {
            go = Some(row.page);
        }
    });
    if rows.is_empty() {
        ui.row().w_fill().px(6.0).children(|ui| {
            ui.text(tr("This document has no signatures.")).muted();
        });
    }
    if let Some(Some(page)) = go {
        shell.go_to_page(page);
    }
    true
}

/// Acts on the file a dialog of this module returned; returns whether the dialog was its own.
pub fn file_result(_shell: &mut Shell, _key: &str, _paths: &[PathBuf]) -> bool {
    false
}

/// Acts on a click on a page that was not a drag (the point is in the page's view space);
/// returns whether it did something.
pub fn clicked(_shell: &mut Shell, _page: usize, _x: f32, _y: f32) -> bool {
    false
}

// ---- the commands ---------------------------------------------------------------------------

/// Opens the Protect Using Password dialog, when the document's security may be changed.
fn open_protect(shell: &mut Shell) -> bool {
    let Some(doc) = shell.active_doc() else {
        shell.say(tr("Open a document first"));
        return true;
    };
    if !doc.allows_security_change() {
        shell.say(tr("This document's security can't be changed now; enter its permissions password first"));
        return true;
    }
    shell.protect.protect = Some(ProtectDraft::default());
    true
}

/// Takes the security off the document.
fn remove_protection(shell: &mut Shell) -> bool {
    let Some(doc) = shell.active_doc() else {
        shell.say(tr("Open a document first"));
        return true;
    };
    if !doc.allows_security_change() {
        shell.say(tr("This document's security can't be changed now; enter its permissions password first"));
        return true;
    }
    apply(shell, Edit::RemoveProtection)
}

/// Opens the prompt for the permissions password, the one that lifts the restrictions.
fn open_unlock(shell: &mut Shell) -> bool {
    let Some(doc) = shell.active_doc() else {
        shell.say(tr("Open a document first"));
        return true;
    };
    if !doc.can_unlock() {
        shell.say(tr("This document's restrictions are already lifted"));
        return true;
    }
    shell.protect.unlock = Some(UnlockDraft::default());
    true
}

/// Opens the dialog that shows the document's security.
fn open_properties(shell: &mut Shell) -> bool {
    if shell.active_doc().is_none() {
        shell.say(tr("Open a document first"));
        return true;
    }
    shell.protect.properties = true;
    true
}

/// Opens the dialog that chooses what hidden information is removed.
fn open_hidden(shell: &mut Shell) -> bool {
    let Some(doc) = shell.active_doc() else {
        shell.say(tr("Open a document first"));
        return true;
    };
    if !doc.allows_modification() {
        shell.say(tr("This document's security doesn't allow it to be changed"));
        return true;
    }
    // The counts are read once: they walk every page of the document.
    let counts = doc.hidden_info();
    let picked = counts.iter().filter(|(_, count)| *count > 0).map(|(hidden, _)| *hidden).collect();
    shell.protect.hidden = Some(HiddenDraft { picked, counts });
    true
}

/// Opens the PDF/A dialog.
fn open_pdfa(shell: &mut Shell) -> bool {
    if shell.active_doc().is_none() {
        shell.say(tr("Open a document first"));
        return true;
    }
    shell.protect.pdfa = Some(PdfaDraft::default());
    true
}

/// Reports what the document's signatures say.
fn validate_signatures(shell: &mut Shell) -> bool {
    let Some(doc) = shell.active_doc() else {
        shell.say(tr("Open a document first"));
        return true;
    };
    if doc.signatures.is_empty() {
        shell.say(tr("This document has no signatures"));
        return true;
    }
    let mut valid = 0;
    let mut unknown = 0;
    let mut invalid = 0;
    for signature in doc.signatures.iter() {
        match signature.status {
            sign::Status::Valid => valid += 1,
            sign::Status::Unknown => unknown += 1,
            sign::Status::Invalid => invalid += 1,
        }
    }
    shell.say(fill("{} valid, {} of unknown validity, {} invalid", &[&valid, &unknown, &invalid]));
    true
}

// ---- the dialogs ----------------------------------------------------------------------------

/// The Protect Using Password dialog: the passwords, the compatibility level and the permissions.
fn protect_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    const KEY: &str = "protect.password";
    let Some(mut draft) = shell.protect.protect.take() else { return };
    if !ui.is_dialog_open(KEY) {
        ui.open_dialog(KEY);
    }
    let mut submit = false;
    let mut cancel = false;
    ui.dialog(KEY).title(tr("Protect using password")).children(|ui| {
        ui.column().w(440.0).gap(8.0).children(|ui| {
            protect_rows(ui, &mut draft);
            ui.separator();
            ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                if ui.button(tr("Cancel")).clicked() {
                    cancel = true;
                }
                if ui.button(tr("Apply")).primary().disabled(draft.problem().is_some()).clicked() {
                    submit = true;
                }
            });
        });
    });
    if ui.dialog_dismissed(KEY) {
        cancel = true;
    }
    if cancel {
        ui.close_dialog(KEY);
        return;
    }
    if submit {
        if apply_protect(shell, draft) {
            ui.close_dialog(KEY);
        }
        return;
    }
    shell.protect.protect = Some(draft);
}

/// The rows of the Protect Using Password dialog.
fn protect_rows(ui: &mut Ui<'_>, draft: &mut ProtectDraft) {
    ui.text(tr("Password to open the document")).muted();
    ui.text_input(&mut draft.open_password).placeholder(tr("Password")).password().w_fill().response();
    ui.text(tr("Permissions password, to lift the restrictions")).muted();
    ui.text_input(&mut draft.permissions_password).placeholder(tr("Leave empty for no restrictions")).password().w_fill().response();
    ui.separator();
    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
        ui.text(tr("Compatibility")).muted().w(140.0);
        let algorithms = algorithms();
        ui.select(&mut draft.algorithm, &algorithms).w_fill();
    });
    if draft.algorithm.is_legacy() {
        // Unencrypted metadata needs crypt filters, which RC4 has not.
        draft.encrypt_metadata = true;
    } else {
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Encrypt")).muted().w(140.0);
            ui.checkbox(&mut draft.encrypt_metadata, tr("All document contents except metadata")).response();
        });
    }
    // Without a permissions password nothing is restricted, so the choices below mean nothing.
    if !draft.permissions_password.is_empty() {
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Printing allowed")).muted().w(140.0);
            let printing = printing();
            ui.select(&mut draft.printing, &printing).w_fill();
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Changes allowed")).muted().w(140.0);
            let changes = changes();
            ui.select(&mut draft.changes, &changes).w_fill();
        });
        ui.checkbox(&mut draft.copy, tr("Enable copying of text, images, and other content")).response();
        ui.checkbox(&mut draft.accessibility, tr("Enable text access for screen reader devices")).response();
        ui.separator();
    }
    match draft.allowed() {
        None => {
            ui.text(tr("No restrictions are set: a permissions password is what restricts the document.")).muted();
        }
        Some(allowed) => {
            for (name, granted) in permission_rows(allowed) {
                ui.row().w_fill().gap(8.0).children(|ui| {
                    ui.text(name).muted().w(200.0);
                    ui.text(if granted { tr("Allowed") } else { tr("Not allowed") });
                });
            }
        }
    }
}

/// Applies the protection the dialog chose; the dialog stays open when the engine refuses.
fn apply_protect(shell: &mut Shell, draft: ProtectDraft) -> bool {
    if apply(shell, Edit::Protect(draft.protection())) {
        shell.say(tr("Password protection will be applied when you save"));
        true
    } else {
        shell.protect.protect = Some(draft);
        false
    }
}

/// The prompt for the permissions password.
fn unlock_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    const KEY: &str = "protect.unlock";
    let Some(mut draft) = shell.protect.unlock.take() else { return };
    if !ui.is_dialog_open(KEY) {
        ui.open_dialog(KEY);
    }
    let mut submit = false;
    let mut cancel = false;
    ui.dialog(KEY).title(tr("Permissions password")).children(|ui| {
        ui.column().w(380.0).gap(8.0).children(|ui| {
            ui.text(tr("Enter the password that lifts this document's restrictions."));
            if draft.wrong {
                ui.alert(tr("The password was not accepted."));
            }
            let response = ui.text_input(&mut draft.password).password().autofocus().w_fill().response();
            submit = response.submitted();
            ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                if ui.button(tr("Cancel")).clicked() {
                    cancel = true;
                }
                if ui.button(tr("Unlock")).primary().clicked() {
                    submit = true;
                }
            });
        });
    });
    if ui.dialog_dismissed(KEY) {
        cancel = true;
    }
    if cancel {
        ui.close_dialog(KEY);
        return;
    }
    if submit {
        if unlock(shell, draft) {
            ui.close_dialog(KEY);
        }
        return;
    }
    shell.protect.unlock = Some(draft);
}

/// Tries the permissions password; a wrong one is said, never a panic.
fn unlock(shell: &mut Shell, draft: UnlockDraft) -> bool {
    let Some(id) = shell.active_id() else {
        shell.say(tr("Open a document first"));
        return false;
    };
    match shell.session.unlock(id, &draft.password) {
        Ok(()) => {
            shell.say(tr("The document's restrictions are lifted"));
            true
        }
        Err(EditError::WrongPassword) => {
            shell.say(tr("The permissions password was not accepted"));
            shell.protect.unlock = Some(UnlockDraft { password: String::new(), wrong: true });
            false
        }
        Err(why) => {
            shell.say(why.to_string());
            false
        }
    }
}

/// The security of the document, read-only.
fn properties_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    const KEY: &str = "protect.properties";
    if !shell.protect.properties {
        return;
    }
    if !ui.is_dialog_open(KEY) {
        ui.open_dialog(KEY);
    }
    let summary = shell.active_doc().and_then(|doc| doc.security_summary());
    let can_unlock = shell.active_doc().is_some_and(|doc| doc.can_unlock());
    let can_change = shell.active_doc().is_some_and(|doc| doc.allows_security_change());
    let mut close = false;
    ui.dialog(KEY).title(tr("Security properties")).children(|ui| {
        ui.column().w(440.0).gap(6.0).children(|ui| {
            match &summary {
                None => {
                    ui.text(tr("This document has no security settings."));
                }
                Some(summary) => security_rows(ui, summary),
            }
            ui.separator();
            ui.text(if can_unlock {
                tr("The restrictions can be lifted with the permissions password.")
            } else {
                tr("The restrictions cannot be lifted with a password.")
            })
            .muted();
            ui.text(if can_change {
                tr("The security of this document may be changed.")
            } else {
                tr("The security of this document can't be changed now.")
            })
            .muted();
            ui.row().w_fill().justify_end().children(|ui| {
                if ui.button(tr("Close")).clicked() {
                    close = true;
                }
            });
        });
    });
    if ui.dialog_dismissed(KEY) {
        close = true;
    }
    if close {
        ui.close_dialog(KEY);
        shell.protect.properties = false;
    }
}

/// The rows of the security properties: the method, the owner and the permissions.
fn security_rows(ui: &mut Ui<'_>, summary: &SecuritySummary) {
    let rows: Vec<(&str, String)> =
        vec![(tr("Method"), summary.method.clone()), (tr("Owner"), if summary.owner { tr("Yes").to_string() } else { tr("No").to_string() })];
    for (name, value) in rows {
        ui.row().w_fill().gap(6.0).children(|ui| {
            ui.text(name).muted().w(140.0);
            ui.text(value).truncate();
        });
    }
    if summary.owner {
        ui.text(tr("Opened with the owner password: no restrictions apply.")).muted();
    }
    if summary.pending {
        ui.text(tr("This protection is set in this session; the next save writes it.")).muted();
    }
    ui.separator();
    // The engine's own accessors read the flags, the owner access and the revision.
    let flags = Allowed {
        printing: summary.permissions.print(),
        high_quality: summary.permissions.print_high_quality(),
        changes: summary.permissions.modify(),
        copying: summary.permissions.copy(),
        annotating: summary.permissions.annotate(),
        filling_forms: summary.permissions.fill_forms(),
        assembling: summary.permissions.assemble(),
        accessibility: summary.permissions.extract_for_accessibility(),
    };
    for (name, granted) in permission_rows(flags) {
        ui.row().w_fill().gap(6.0).children(|ui| {
            ui.text(name).muted().w(200.0);
            ui.text(if granted { tr("Allowed") } else { tr("Not allowed") });
        });
    }
}

/// The dialog that chooses what hidden information is removed.
fn hidden_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    const KEY: &str = "protect.hidden";
    let Some(mut draft) = shell.protect.hidden.take() else { return };
    if !ui.is_dialog_open(KEY) {
        ui.open_dialog(KEY);
    }
    let counts = draft.counts.clone();
    let mut submit = false;
    let mut cancel = false;
    ui.dialog(KEY).title(tr("Remove hidden information")).children(|ui| {
        ui.column().w(420.0).gap(6.0).children(|ui| {
            ui.text(tr("Tick what to remove. The document is rewritten when you save."));
            for (hidden, count) in &counts {
                let mut on = draft.picked.contains(hidden);
                if ui.checkbox(&mut on, fill("{} ({})", &[&hidden.label(), &count])).response().changed() {
                    draft.set(*hidden, on);
                }
            }
            ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                if ui.button(tr("Cancel")).clicked() {
                    cancel = true;
                }
                if ui.button(tr("Remove")).primary().disabled(draft.picked.is_empty()).clicked() {
                    submit = true;
                }
            });
        });
    });
    if ui.dialog_dismissed(KEY) {
        cancel = true;
    }
    if cancel {
        ui.close_dialog(KEY);
        return;
    }
    if submit {
        if apply_hidden(shell, draft) {
            ui.close_dialog(KEY);
        }
        return;
    }
    shell.protect.hidden = Some(draft);
}

/// Removes the hidden information the dialog chose; the dialog stays open when the engine refuses.
fn apply_hidden(shell: &mut Shell, draft: HiddenDraft) -> bool {
    let edit = Edit::RemoveHidden { which: draft.picked.clone() };
    if apply(shell, edit) {
        shell.say(tr("The hidden information is removed; save to write it"));
        true
    } else {
        shell.protect.hidden = Some(draft);
        false
    }
}

/// The PDF/A dialog: what the document declares, what it needs, and the conversion.
fn pdfa_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    const KEY: &str = "protect.pdfa";
    let Some(mut draft) = shell.protect.pdfa.take() else { return };
    if !ui.is_dialog_open(KEY) {
        ui.open_dialog(KEY);
    }
    let declared = shell.active_doc().map(|doc| doc.standards()).unwrap_or_default();
    let before = draft.level;
    let mut verify = false;
    let mut convert = false;
    let mut cancel = false;
    ui.dialog(KEY).title("PDF/A").children(|ui| {
        ui.column().w(460.0).gap(8.0).children(|ui| {
            ui.text(fill("Declared conformance: {}", &[&declared_text(&declared)]));
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text(tr("Level")).muted().w(140.0);
                ui.select(&mut draft.level, &LEVELS).w_fill();
            });
            match &draft.issues {
                None => {
                    ui.text(tr("Verify to see what the document needs.")).muted();
                }
                Some(issues) if issues.is_empty() => {
                    ui.text(fill("No problems found for {}.", &[&draft.level.label()])).muted();
                }
                Some(issues) => {
                    for issue in issues {
                        ui.text(issue.message.clone()).muted();
                    }
                }
            }
            ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                if ui.button(tr("Cancel")).clicked() {
                    cancel = true;
                }
                if ui.button(tr("Verify")).clicked() {
                    verify = true;
                }
                if ui.button(tr("Save as PDF/A")).primary().clicked() {
                    convert = true;
                }
            });
        });
    });
    if ui.dialog_dismissed(KEY) {
        cancel = true;
    }
    if cancel {
        ui.close_dialog(KEY);
        return;
    }
    if draft.level != before {
        draft.issues = None;
    }
    if verify {
        draft.issues = Some(shell.active_doc().map(|doc| doc.pdfa_verify(draft.level)).unwrap_or_default());
    }
    if convert {
        convert_pdfa(shell, &mut draft);
    }
    shell.protect.pdfa = Some(draft);
}

/// Converts the document to PDF/A and says what is left to fix.
fn convert_pdfa(shell: &mut Shell, draft: &mut PdfaDraft) {
    let level = draft.level;
    if apply(shell, Edit::ConvertPdfA { level }) {
        shell.say(fill("Fixed what could be fixed for {}; save to keep the changes", &[&level.label()]));
    }
    draft.issues = Some(shell.active_doc().map(|doc| doc.pdfa_verify(level)).unwrap_or_default());
}

/// The standards the document declares, as one line.
fn declared_text(declared: &pdfa::Declared) -> String {
    let mut standards: Vec<String> = declared.pdfa.iter().map(|(part, conformance)| format!("PDF/A-{part}{}", conformance.to_lowercase())).collect();
    standards.extend(declared.pdfua.map(|part| format!("PDF/UA-{part}")));
    if standards.is_empty() { tr("none").to_string() } else { standards.join(", ") }
}

// ---- the drafts -----------------------------------------------------------------------------

/// What the Protect Using Password dialog holds.
struct ProtectDraft {
    /// The password the document needs to open.
    open_password: String,
    /// The password that lifts the restrictions; empty for none.
    permissions_password: String,
    algorithm: Algorithm,
    printing: Printing,
    changes: Changes,
    copy: bool,
    accessibility: bool,
    encrypt_metadata: bool,
}

impl Default for ProtectDraft {
    fn default() -> Self {
        let protection = Protection::default();
        ProtectDraft {
            open_password: String::new(),
            permissions_password: String::new(),
            algorithm: protection.algorithm,
            printing: protection.printing,
            changes: protection.changes,
            copy: protection.copy,
            accessibility: protection.accessibility,
            encrypt_metadata: protection.encrypt_metadata,
        }
    }
}

impl ProtectDraft {
    /// The protection the choices make.
    fn protection(&self) -> Protection {
        Protection {
            open_password: Some(self.open_password.clone()).filter(|password| !password.is_empty()),
            permissions_password: Some(self.permissions_password.clone()).filter(|password| !password.is_empty()),
            printing: self.printing,
            changes: self.changes,
            copy: self.copy,
            accessibility: self.accessibility,
            algorithm: self.algorithm,
            encrypt_metadata: self.encrypt_metadata,
        }
    }

    /// Why the choices can't be applied yet, if they can't.
    fn problem(&self) -> Option<&'static str> {
        if self.open_password.is_empty() && self.permissions_password.is_empty() {
            return Some("Type a password to open the document, a permissions password, or both");
        }
        if !self.open_password.is_empty() && self.open_password == self.permissions_password {
            return Some("The open password and the permissions password must be different");
        }
        if self.algorithm != Algorithm::Aes256 && self.passwords().any(|password| !password.chars().all(|c| (' '..='~').contains(&c))) {
            return Some("This compatibility level supports only plain ASCII passwords; use AES-256 (Acrobat X and later)");
        }
        None
    }

    /// The passwords that were typed, the empty ones left out.
    fn passwords(&self) -> impl Iterator<Item = &str> {
        [self.open_password.as_str(), self.permissions_password.as_str()].into_iter().filter(|password| !password.is_empty())
    }

    /// What the choices allow, or `None` when nothing is restricted.
    fn allowed(&self) -> Option<Allowed> {
        let bits = self.protection().permission_bits();
        if bits == -1 {
            return None;
        }
        Some(allowed(bits, false, revision(self.algorithm)))
    }
}

/// What the permissions password prompt holds.
#[derive(Default)]
struct UnlockDraft {
    password: String,
    /// Whether the last password tried was wrong.
    wrong: bool,
}

/// What the Remove Hidden Information dialog holds.
struct HiddenDraft {
    /// The categories ticked.
    picked: Vec<Hidden>,
    /// What each category would remove, counted when the dialog opened.
    counts: Vec<(Hidden, usize)>,
}

impl HiddenDraft {
    /// Ticks or unticks a category.
    fn set(&mut self, hidden: Hidden, on: bool) {
        if on {
            if !self.picked.contains(&hidden) {
                self.picked.push(hidden);
            }
        } else {
            self.picked.retain(|picked| *picked != hidden);
        }
    }
}

/// What the PDF/A dialog holds.
struct PdfaDraft {
    level: pdfa::Level,
    /// The problems the last verification found.
    issues: Option<Vec<pdfa::Issue>>,
}

impl Default for PdfaDraft {
    fn default() -> Self {
        PdfaDraft { level: pdfa::Level::A2b, issues: None }
    }
}

/// One signature of the document, as the panel shows it.
struct SignatureRow {
    /// The signer and the field the signature is in.
    who: String,
    /// The verdict and the date it was signed.
    what: String,
    /// The page the signature is on.
    page: Option<usize>,
}

/// A signature as the panel shows it.
fn signature_row(signature: &SignatureInfo) -> SignatureRow {
    let who =
        if signature.signed { signature.signer.clone().unwrap_or_else(|| tr("Unknown signer").to_string()) } else { tr("Not signed").to_string() };
    let verdict = match signature.status {
        sign::Status::Valid => tr("Valid"),
        sign::Status::Unknown => tr("Validity unknown"),
        sign::Status::Invalid => tr("Invalid"),
    };
    let mut what = verdict.to_string();
    if let Some(date) = &signature.date {
        what.push_str(" \u{2014} ");
        what.push_str(&sign::pdf::display_date(date));
    }
    SignatureRow { who: fill("{} \u{2014} {}", &[&who, &signature.field]), what, page: signature.page }
}

// ---- the permissions ------------------------------------------------------------------------

/// What a document's permission bits allow (ISO 32000-2 Table 22).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Allowed {
    printing: bool,
    high_quality: bool,
    changes: bool,
    copying: bool,
    annotating: bool,
    filling_forms: bool,
    assembling: bool,
    accessibility: bool,
}

/// What the permission bits `bits` allow, to an owner (`owner`) or to a reader.
/// `revision` is the `/R` of the handler that read them: revision 2 has flags of its own.
fn allowed(bits: i32, owner: bool, revision: i64) -> Allowed {
    let bit = |n: u32| owner || bits & (1 << (n - 1)) != 0;
    let modern = revision >= 3;
    let assembling = if modern { bit(11) } else { bit(4) };
    Allowed {
        printing: bit(3),
        high_quality: bit(3) && bit(12),
        changes: bit(4),
        copying: bit(5),
        annotating: bit(6),
        filling_forms: if modern { bit(9) || bit(6) } else { bit(6) },
        assembling,
        accessibility: if modern { bit(10) } else { bit(5) },
    }
}

/// The permissions as rows: what is allowed and what is not.
fn permission_rows(allowed: Allowed) -> Vec<(&'static str, bool)> {
    vec![
        (tr("Printing"), allowed.printing),
        (tr("High-quality printing"), allowed.high_quality),
        (tr("Changes to the document"), allowed.changes),
        (tr("Copying text and images"), allowed.copying),
        (tr("Annotating"), allowed.annotating),
        (tr("Filling in form fields"), allowed.filling_forms),
        (tr("Assembling pages"), allowed.assembling),
        (tr("Text access for screen readers"), allowed.accessibility),
    ]
}

/// The `/R` of the handler the algorithm writes.
fn revision(algorithm: Algorithm) -> i64 {
    match algorithm {
        Algorithm::Rc4_40 => 2,
        _ => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_permission_bits_are_read_as_the_table_says() {
        let none = allowed(0, false, 3);
        assert!(!none.printing && !none.changes && !none.copying && !none.annotating && !none.filling_forms);
        assert!(!none.high_quality && !none.assembling && !none.accessibility);
        // Printing (bit 3), copying (bit 5), filling forms (bit 9) and assembling (bit 11).
        let some = allowed((1 << 2) | (1 << 4) | (1 << 8) | (1 << 10), false, 3);
        assert!(some.printing && some.copying && some.filling_forms && some.assembling);
        assert!(!some.changes && !some.annotating && !some.high_quality, "high-quality printing needs bit 12");
    }

    #[test]
    fn an_owner_may_do_everything() {
        let owner = allowed(0, true, 3);
        assert_eq!(owner, allowed(-1, false, 3));
        assert!(owner.printing && owner.changes && owner.copying && owner.annotating);
        assert!(owner.filling_forms && owner.high_quality && owner.assembling && owner.accessibility);
    }

    #[test]
    fn revision_two_reads_its_own_flags() {
        // Revision 2 grants assembling with the modify flag, and screen readers with copying.
        let old = allowed((1 << 3) | (1 << 4), false, 2);
        assert!(old.assembling && old.accessibility);
        assert!(!old.filling_forms);
    }

    #[test]
    fn the_protect_dialog_wants_a_password() {
        let mut draft = ProtectDraft::default();
        assert!(draft.problem().is_some());
        draft.open_password = "secret".into();
        assert!(draft.problem().is_none());
        draft.permissions_password = "secret".into();
        assert_eq!(draft.problem(), Some("The open password and the permissions password must be different"));
        draft.permissions_password = "other".into();
        assert!(draft.problem().is_none());
    }

    #[test]
    fn only_ascii_passwords_are_asked_of_the_older_levels() {
        let mut draft = ProtectDraft { algorithm: Algorithm::Rc4_128, open_password: "sécret".into(), ..ProtectDraft::default() };
        assert!(draft.problem().is_some());
        draft.algorithm = Algorithm::Aes256;
        assert!(draft.problem().is_none());
    }

    #[test]
    fn the_protection_the_dialog_makes_keeps_the_empty_passwords_out() {
        let mut draft = ProtectDraft { open_password: "secret".into(), ..ProtectDraft::default() };
        let protection = draft.protection();
        assert_eq!(protection.open_password.as_deref(), Some("secret"));
        assert_eq!(protection.permissions_password, None);
        assert!(draft.allowed().is_none());
        draft.permissions_password = "owner".into();
        assert!(draft.allowed().is_some());
    }

    #[test]
    fn a_signature_row_says_what_the_signature_is() {
        let row = signature_row(&SignatureInfo {
            field: "Signature1".into(),
            signed: true,
            read_only: false,
            page: Some(2),
            rect: None,
            visible: true,
            signer: Some("Jane Doe".into()),
            certificate: None,
            chain: Vec::new(),
            date: Some("D:20260101120000+01'00'".into()),
            signing_time: None,
            reason: None,
            location: None,
            contact: None,
            sub_filter: None,
            doc_timestamp: false,
            certify: None,
            revision: 1,
            signed_len: 0,
            digest: None,
            algorithm: None,
            timestamp: false,
            timestamp_time: None,
            status: sign::Status::Valid,
            modification: sign::Modification::None,
            verdict_shown: false,
            details: Vec::new(),
        });
        assert!(row.who.contains("Jane Doe"));
        assert!(row.what.starts_with(crate::text::tr("Valid")));
        assert_eq!(row.page, Some(2));
    }
}
