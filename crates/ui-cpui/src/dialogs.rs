//! The dialogs: the password of an encrypted file, unsaved changes, the properties, and the
//! about and shortcut lists.

use cpui::Ui;
use pdfcraft_engine::{DocId, Edit, commands};

use crate::app::Shell;
use crate::files;
use crate::keys;
use crate::text::{fill, found, tr};
use crate::{annotate, exchange, export, forms, marks, organize, protect, structure};

/// What the user chose in the unsaved-changes dialog.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Unsaved {
    Stay,
    Discard,
    Save,
}

/// What the answer to a prompt is used for.
#[derive(Clone, Debug)]
pub enum PromptThen {
    /// A sticky note at a point of a page.
    Note { page: usize, at: [f64; 2] },
    /// A text box over a rectangle of a page.
    TextBox { page: usize, rect: [f64; 4] },
    /// The new text of a comment.
    CommentText { page: usize, index: usize },
    /// A reply to a comment.
    CommentReply { page: usize, index: usize },
}

/// The dialog the shell has open.
pub enum Dialog {
    None,
    About,
    Shortcuts,
    Unsaved {
        ids: Vec<DocId>,
        quitting: bool,
    },
    Properties,
    /// A question with a line of text for an answer, and what the answer is for.
    Prompt {
        title: String,
        label: String,
        text: String,
        then: PromptThen,
    },
}

/// The key a dialog is opened under.
fn key(dialog: &Dialog) -> Option<&'static str> {
    match dialog {
        Dialog::None => None,
        Dialog::About => Some("about"),
        Dialog::Shortcuts => Some("shortcuts"),
        Dialog::Unsaved { .. } => Some("unsaved"),
        Dialog::Properties => Some("properties"),
        Dialog::Prompt { .. } => Some("prompt"),
    }
}

fn title(dialog: &Dialog) -> &str {
    match dialog {
        Dialog::None => "",
        Dialog::About => tr("About PdfCraft"),
        Dialog::Shortcuts => tr("Keyboard shortcuts"),
        Dialog::Unsaved { .. } => tr("Unsaved changes"),
        Dialog::Properties => tr("Document properties"),
        Dialog::Prompt { title, .. } => title,
    }
}

/// Whether a modal of the shell or of a tool module is open. The page view leaves the pointer
/// alone while one is, so a click meant for a dialog does not reach the pages behind it.
pub fn modal_open(shell: &Shell) -> bool {
    !matches!(shell.dialog, Dialog::None)
        || shell.password.is_some()
        || organize::dialog_open(shell)
        || structure::dialog_open(shell)
        || forms::dialog_open(shell)
        || exchange::dialog_open(shell)
        || marks::dialog_open(shell)
        || protect::dialog_open(shell)
        || export::dialog_open(shell)
}

/// Shows whichever dialog is open, the password prompt, and the dialogs of the tool modules.
pub fn show(shell: &mut Shell, ui: &mut Ui<'_>) {
    password(shell, ui);
    // The dialog is taken out of the shell while it is drawn, so that what it shows can read
    // and change the rest of the shell; it goes back when the dialog stays open.
    let mut dialog = std::mem::replace(&mut shell.dialog, Dialog::None);
    if let Some(key) = key(&dialog) {
        if !ui.is_dialog_open(key) {
            ui.open_dialog(key);
        }
        let mut unsaved = Unsaved::Stay;
        let mut outcome = Properties::Keep;
        let mut answer = Outcome::Keep;
        let heading = title(&dialog).to_string();
        ui.dialog(key).title(heading).children(|ui| match &mut dialog {
            Dialog::About => about(ui),
            Dialog::Shortcuts => shortcuts(ui),
            Dialog::Unsaved { ids, .. } => unsaved_changes(ui, ids.len(), &mut unsaved),
            Dialog::Properties => outcome = properties(shell, ui),
            Dialog::Prompt { label, text, .. } => prompt(ui, label, text, &mut answer),
            Dialog::None => {}
        });
        if ui.dialog_dismissed(key) {
            ui.close_dialog(key);
        } else {
            match dialog {
                Dialog::Unsaved { ids, quitting } => {
                    if !resolve_unsaved(shell, ui, ids, quitting, unsaved) {
                        ui.close_dialog(key);
                    }
                }
                Dialog::Properties => match outcome {
                    Properties::Keep => shell.dialog = Dialog::Properties,
                    Properties::Cancel => ui.close_dialog(key),
                    Properties::Apply(edits) => {
                        apply_properties(shell, edits);
                        ui.close_dialog(key);
                    }
                },
                Dialog::Prompt { title, label, text, then } => match answer {
                    Outcome::Keep => shell.dialog = Dialog::Prompt { title, label, text, then },
                    Outcome::Cancel => ui.close_dialog(key),
                    Outcome::Apply => {
                        ui.close_dialog(key);
                        annotate::answered(shell, then, text);
                    }
                },
                other => shell.dialog = other,
            }
        }
    }
    organize::dialog(shell, ui);
    structure::dialog(shell, ui);
    forms::dialog(shell, ui);
    exchange::dialog(shell, ui);
    marks::dialog(shell, ui);
    protect::dialog(shell, ui);
    export::dialog(shell, ui);
}

/// What the buttons of a prompt were asked to do.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// Nothing yet: the prompt stays open.
    Keep,
    Cancel,
    Apply,
}

/// A question with one line of text for an answer. cpui has no text area, so a long answer is
/// typed on a single line.
fn prompt(ui: &mut Ui<'_>, label: &str, text: &mut String, outcome: &mut Outcome) {
    ui.column().w(380.0).gap(8.0).children(|ui| {
        ui.text(label).muted();
        let response = ui.text_input(text).autofocus().w_fill().response();
        if response.submitted() {
            *outcome = Outcome::Apply;
        }
        ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
            if ui.button(tr("Cancel")).clicked() {
                *outcome = Outcome::Cancel;
            }
            if ui.button(tr("OK")).primary().clicked() {
                *outcome = Outcome::Apply;
            }
        });
    });
}

fn about(ui: &mut Ui<'_>) {
    ui.column().w(360.0).gap(6.0).children(|ui| {
        ui.text(fill("PdfCraft {}", &[&env!("CARGO_PKG_VERSION")]));
        ui.text(tr("A PDF reader and editor whose interface is drawn on the CPU.")).muted();
        ui.text(tr("The interface uses cpui; pages are rasterized on the CPU by the PdfCraft engine.")).muted();
    });
}

fn shortcuts(ui: &mut Ui<'_>) {
    let rows: Vec<(String, String)> =
        commands::COMMANDS.iter().filter_map(|spec| keys::label(spec).map(|shortcut| (tr(spec.label).to_string(), shortcut))).collect();
    ui.scroll().h(360.0).w(420.0).children(|ui| {
        ui.list(rows.len()).row_height(24.0).fill().show(|ui, row| {
            let (label, shortcut) = &rows[row];
            ui.row().w_fill().px(4.0).gap(8.0).children(|ui| {
                ui.text(label).truncate();
                ui.spacer();
                ui.text(shortcut).muted();
            });
        });
    });
}

fn unsaved_changes(ui: &mut Ui<'_>, count: usize, choice: &mut Unsaved) {
    let what = if count == 1 { tr("one document has unsaved changes.").to_string() } else { fill("{} documents have unsaved changes.", &[&count]) };
    ui.column().w(380.0).gap(10.0).children(|ui| {
        ui.text(what);
        ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
            if ui.button(tr("Cancel")).clicked() {
                *choice = Unsaved::Stay;
            }
            if ui.button(tr("Discard")).danger().clicked() {
                *choice = Unsaved::Discard;
            }
            if ui.button(tr("Save")).primary().clicked() {
                *choice = Unsaved::Save;
            }
        });
    });
}

/// Acts on the choice made in the unsaved-changes dialog. Returns whether the dialog stays open.
fn resolve_unsaved(shell: &mut Shell, ui: &mut Ui<'_>, ids: Vec<DocId>, quitting: bool, choice: Unsaved) -> bool {
    match choice {
        Unsaved::Stay => {
            shell.dialog = Dialog::Unsaved { ids, quitting };
            true
        }
        Unsaved::Discard => {
            for id in ids {
                shell.close_doc(id);
            }
            if quitting {
                ui.quit();
            }
            false
        }
        Unsaved::Save => {
            let mut left = Vec::new();
            for id in ids {
                let path = shell.session.get(id).and_then(|doc| doc.path.clone());
                match path {
                    Some(path) => shell.save_to(id, &path),
                    None => left.push(id),
                }
            }
            if left.is_empty() {
                if quitting {
                    ui.quit();
                }
                return false;
            }
            // A document that has no file yet needs a name; ask for the first one's.
            if let Some(id) = left.first().copied() {
                let name = shell.session.get(id).map_or_else(|| "document.pdf".to_string(), |doc| files::suggested_name(&doc.name));
                files::ask_save_as(ui, &name);
            }
            shell.dialog = Dialog::Unsaved { ids: left, quitting };
            true
        }
    }
}

/// The password prompt for an encrypted file.
fn password(shell: &mut Shell, ui: &mut Ui<'_>) {
    if shell.password.is_none() {
        return;
    }
    const KEY: &str = "password";
    if !ui.is_dialog_open(KEY) {
        ui.open_dialog(KEY);
    }
    let mut submit = false;
    let mut cancel = ui.dialog_dismissed(KEY);
    ui.dialog(KEY).title(tr("This document is protected")).children(|ui| {
        let Some(ask) = &shell.password else { return };
        ui.column().w(360.0).gap(8.0).children(|ui| {
            ui.text(fill("Enter the password for {}.", &[&ask.name]));
            if ask.wrong {
                ui.alert(tr("The password was not accepted."));
            }
            let response = ui.text_input(&mut shell.password_text).password().autofocus().w_fill().response();
            submit = response.submitted();
            ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                if ui.button(tr("Cancel")).clicked() {
                    cancel = true;
                }
                if ui.button(tr("Open")).primary().clicked() {
                    submit = true;
                }
            });
        });
    });
    if submit {
        if let Some(ask) = shell.password.take() {
            let password = std::mem::take(&mut shell.password_text);
            shell.open_with_password(ask, password);
        }
        ui.close_dialog(KEY);
    } else if cancel {
        shell.password = None;
        shell.password_text.clear();
        ui.close_dialog(KEY);
    }
}

/// What the properties editor was asked to do when its buttons were pressed.
enum Properties {
    /// Nothing yet: the dialog stays open.
    Keep,
    Cancel,
    /// The changed fields, as the engine's `SetInfo` keys and their new values.
    Apply(Vec<(String, String)>),
}

/// The properties editor: the fields the document lets the reader change.
fn properties(shell: &mut Shell, ui: &mut Ui<'_>) -> Properties {
    const NAMES: [&str; 4] = ["Title", "Author", "Subject", "Keywords"];
    let originals: Vec<Option<String>> = {
        let Some(doc) = shell.active_doc() else { return Properties::Cancel };
        let info = &doc.info;
        vec![info.title.clone(), info.author.clone(), info.subject.clone(), info.keywords.clone()]
    };
    let mut values: Vec<String> = originals.iter().map(|value| value.clone().unwrap_or_default()).collect();
    let mut answer = Properties::Keep;
    ui.column().w(420.0).gap(8.0).children(|ui| {
        for (name, value) in NAMES.into_iter().zip(&mut values) {
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text(tr(name)).muted().w(80.0);
                ui.text_input(value).w_fill();
            });
        }
        ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
            if ui.button(tr("Cancel")).clicked() {
                answer = Properties::Cancel;
            }
            if ui.button(tr("Apply")).primary().clicked() {
                answer = Properties::Apply(Vec::new());
            }
        });
    });
    if !matches!(answer, Properties::Apply(_)) {
        return answer;
    }
    let changes: Vec<(String, String)> = NAMES
        .into_iter()
        .zip(values)
        .zip(&originals)
        .filter(|((_, value), original)| original.as_deref() != Some(value.as_str()))
        .map(|((name, value), _)| (name.to_string(), value))
        .collect();
    Properties::Apply(changes)
}

fn apply_properties(shell: &mut Shell, edits: Vec<(String, String)>) {
    let Some(id) = shell.active_id() else { return };
    for (key, value) in edits {
        let edit = Edit::SetInfo { key: key.clone(), value };
        if let Err(why) = shell.session.apply(id, edit) {
            shell.say(fill("{} was not changed: {}", &[&found(key.as_str()), &why]));
            return;
        }
    }
    shell.say(tr("Properties updated"));
}
