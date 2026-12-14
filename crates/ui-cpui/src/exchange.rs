//! What goes in and out of a document besides its pages: comments as data files, the
//! clipboard, and replacing text.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use cpui::{FileDialog, Ui};
use pdfcraft_engine::find_replace::{Replace, Replacement, Which};
use pdfcraft_engine::{AttachIcon, Document, Edit, NewAnnotation, Shape, Style, comment_count, is_xfdf_comments};
use pdfcraft_render::Annotation;

use crate::app::Shell;
use crate::files;
use crate::panels::Panel;
use crate::text::{fill, tr};
use crate::tools::{apply, author};

/// The key the Find and Replace dialog is opened under.
const REPLACE_KEY: &str = "exchange::replace";
/// The key the comments summary is opened under.
const SUMMARY_KEY: &str = "exchange::summary";
/// The key the dialog asking where the imported comments go is opened under.
const IMPORT_KEY: &str = "exchange::import";
/// The key the file dialog of the comment export is opened under.
const EXPORT_KEY: &str = "exchange::export-comments";
/// The key the file dialog of the attachment is opened under.
const ATTACH_KEY: &str = "exchange::attach-file";

/// What this module remembers between frames: its dialogs and their options.
#[derive(Default)]
pub struct State {
    /// Whether the Find and Replace dialog is open.
    pub replace_open: bool,
    /// The Find and Replace dialog's fields.
    pub replace: ReplaceState,
    /// Whether the comments summary is open.
    pub summary: bool,
    /// The comments waiting to be imported, and the page they go on.
    pub import: Option<Import>,
}

/// The Find and Replace dialog's fields.
#[derive(Clone, Debug, Default)]
pub struct ReplaceState {
    /// The text to look for.
    pub find: String,
    /// The text to put in its place; empty deletes the match.
    pub with: String,
    pub case_sensitive: bool,
    pub whole_words: bool,
    /// Which pages the replacement covers.
    pub scope: Scope,
}

/// Which pages a replacement covers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    /// Every page of the document.
    #[default]
    All,
    /// The page the view is on.
    Current,
}

/// The scope names, for the dialog's choice.
const SCOPES: [(Scope, &str); 2] = [(Scope::All, "All pages"), (Scope::Current, "Current page")];

/// The comments chosen to be imported, waiting for the page they go on.
#[derive(Clone, Debug)]
pub struct Import {
    /// The XFDF the file holds.
    pub xfdf: String,
    /// The page as it is typed: 1-based, as the page numbers are shown.
    pub page: String,
}

/// What the buttons of one of the module's dialogs were asked to do.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    /// Nothing yet: the dialog stays open.
    Keep,
    /// The dialog closes without doing anything.
    Cancel,
    /// The dialog closes and its work is done.
    Apply,
}

/// Runs the command `id` when it is one of this module's; returns whether it was.
pub fn run(shell: &mut Shell, id: &str, ui: &mut Ui<'_>) -> bool {
    match id {
        "comment.import" => ask_import(shell, ui),
        "comment.export" => ask_export(shell, ui),
        "comment.copy" => copy_comments(shell, ui),
        "comment.paste" => paste_comments(shell, ui),
        "comment.summarize" => shell.exchange.summary = true,
        "comment.attach" => ask_attach(shell, ui),
        "comment.replace" => shell.exchange.replace_open = true,
        _ => return false,
    }
    true
}

/// Whether one of this module's dialogs is open. The page view leaves the pointer alone
/// while one is, so a click meant for the dialog does not reach the pages behind it.
pub fn dialog_open(shell: &Shell) -> bool {
    let state = &shell.exchange;
    state.replace_open || state.summary || state.import.is_some()
}

/// Draws the module's dialogs.
pub fn dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    export_result(shell, ui);
    attach_result(shell, ui);
    replace_dialog(shell, ui);
    summary_dialog(shell, ui);
    import_place(shell, ui);
}

/// Draws the side panel `panel` when it is one of this module's; returns whether it drew it.
pub fn panel(_shell: &mut Shell, _ui: &mut Ui<'_>, _panel: Panel) -> bool {
    false
}

/// Acts on the file a dialog of this module returned; returns whether the dialog was its own.
pub fn file_result(shell: &mut Shell, key: &str, paths: &[PathBuf]) -> bool {
    if key != files::IMPORT_COMMENTS {
        return false;
    }
    read_import(shell, paths);
    true
}

/// Acts on a click on a page that was not a drag; returns whether it did something.
pub fn clicked(_shell: &mut Shell, _page: usize, _x: f32, _y: f32) -> bool {
    false
}

// ---- importing and exporting comments ---------------------------------------------------

/// Asks for the file whose comments are to be imported.
fn ask_import(shell: &mut Shell, ui: &mut Ui<'_>) {
    if shell.active_id().is_none() {
        shell.say(tr("Open a document first"));
        return;
    }
    ui.show_file_dialog(
        files::IMPORT_COMMENTS,
        FileDialog::open_file().title(tr("Import comments")).filter("XFDF", &["xfdf"]).filter(tr("All files"), &["*"]),
    );
}

/// Reads the file of comments the user chose to import.
fn read_import(shell: &mut Shell, paths: &[PathBuf]) {
    let Some(path) = paths.first() else { return };
    let bytes = match files::read(path) {
        Ok(bytes) => bytes,
        Err(why) => {
            shell.say(why);
            return;
        }
    };
    let xfdf = xfdf_text(&bytes);
    if !is_xfdf_comments(&xfdf) {
        shell.say(fill("{} holds no comments to import", &[&path.display()]));
        return;
    }
    let page = current_page(shell) + 1;
    shell.exchange.import = Some(Import { xfdf, page: page.to_string() });
}

/// The text of an XFDF file, without the byte-order mark some writers put in front of it.
fn xfdf_text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes).into_owned();
    match text.strip_prefix('\u{feff}') {
        Some(rest) => rest.to_string(),
        None => text,
    }
}

/// The dialog asking where the imported comments go.
fn import_place(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(mut import) = shell.exchange.import.clone() else { return };
    if !ui.is_dialog_open(IMPORT_KEY) {
        ui.open_dialog(IMPORT_KEY);
    }
    let mut answer = Answer::Keep;
    ui.dialog(IMPORT_KEY).title(tr("Import comments")).children(|ui| {
        draw_import(ui, &mut import.page, &mut answer);
    });
    if ui.dialog_dismissed(IMPORT_KEY) {
        answer = Answer::Cancel;
    }
    match answer {
        Answer::Keep => {
            if let Some(state) = shell.exchange.import.as_mut() {
                state.page = import.page.clone();
            }
        }
        Answer::Cancel => {
            shell.exchange.import = None;
            ui.close_dialog(IMPORT_KEY);
        }
        Answer::Apply => {
            shell.exchange.import = None;
            ui.close_dialog(IMPORT_KEY);
            import_comments(shell, &import);
        }
    }
}

/// The page the imported comments go on.
fn draw_import(ui: &mut Ui<'_>, page: &mut String, answer: &mut Answer) {
    ui.column().w(360.0).gap(8.0).children(|ui| {
        ui.text(tr("The comments go on page:")).muted();
        ui.text_input(page).w_fill();
        ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
            if ui.button(tr("Cancel")).clicked() {
                *answer = Answer::Cancel;
            }
            if ui.button(tr("Import")).primary().clicked() {
                *answer = Answer::Apply;
            }
        });
    });
}

/// Puts the imported comments on the page the user chose.
fn import_comments(shell: &mut Shell, import: &Import) {
    let Some(id) = shell.active_id() else {
        shell.say(tr("Open a document first"));
        return;
    };
    let count = shell.session.get(id).map_or(0, |doc| doc.info.pages.len());
    let Some(page) = page_number(&import.page, count) else {
        shell.say(tr("That page is not in this document"));
        return;
    };
    let copied = comment_count(&import.xfdf);
    if apply(shell, Edit::PasteComments { xfdf: import.xfdf.clone(), page, offset: None }) {
        shell.say(fill("Imported {} comments on page {}", &[&copied, &(page + 1)]));
    }
}

/// The page a 1-based page number names, when the document has it.
fn page_number(text: &str, count: usize) -> Option<usize> {
    let page = text.trim().parse::<usize>().ok()?;
    // `then_some` would work out page - 1 before the range is checked.
    (1..=count).contains(&page).then(|| page - 1)
}

/// Asks where the comments of the document are to be written.
fn ask_export(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(doc) = shell.active_doc() else {
        shell.say(tr("Open a document first"));
        return;
    };
    let name = Path::new(&doc.name).with_extension("xfdf").to_string_lossy().into_owned();
    ui.show_file_dialog(EXPORT_KEY, FileDialog::save_file().title(tr("Export comments")).file_name(name).filter("XFDF", &["xfdf"]));
}

/// Writes the comments the user chose to export to the file the dialog returned.
fn export_result(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(paths) = files::chosen(ui, EXPORT_KEY) else { return };
    let Some(path) = paths.first() else { return };
    let Some(id) = shell.active_id() else {
        shell.say(tr("Open a document first"));
        return;
    };
    let Some(doc) = shell.session.get(id) else { return };
    let which = comment_keys(doc);
    let exported = shell.session.export_comments(id, &which);
    match exported {
        Ok(xfdf) => {
            let path = xfdf_path(path);
            match files::write(&path, xfdf.as_bytes()) {
                Ok(()) => shell.say(fill("Exported {} comments to {}", &[&which.len(), &path.display()])),
                Err(why) => shell.say(why),
            }
        }
        Err(why) => shell.say(why.to_string()),
    }
}

/// The path a comment export is written to: the file the user chose, with the extension XFDF asks for.
fn xfdf_path(path: &Path) -> PathBuf {
    if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("xfdf")) {
        return path.to_path_buf();
    }
    path.with_extension("xfdf")
}

/// Every comment of the document, as the (page, position) pairs the engine addresses them by.
fn comment_keys(doc: &Document) -> Vec<(usize, usize)> {
    doc.info.annotations.iter().map(|note| (note.page, note.index)).collect()
}

// ---- the clipboard ------------------------------------------------------------------------

/// Puts the document's comments on the clipboard, as XFDF.
fn copy_comments(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(id) = shell.active_id() else {
        shell.say(tr("Open a document first"));
        return;
    };
    let Some(doc) = shell.session.get(id) else { return };
    let which = comment_keys(doc);
    let exported = shell.session.export_comments(id, &which);
    match exported {
        Ok(xfdf) => {
            ui.copy_text(xfdf);
            shell.say(fill("Copied {} comments to the clipboard", &[&which.len()]));
        }
        Err(why) => shell.say(why.to_string()),
    }
}

/// Pastes the comments the clipboard holds, as copies on the current page.
fn paste_comments(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(text) = ui.clipboard_text() else {
        shell.say(tr("The clipboard holds no text to paste"));
        return;
    };
    if !is_xfdf_comments(&text) {
        shell.say(tr("The clipboard holds no comments to paste"));
        return;
    }
    if shell.active_id().is_none() {
        shell.say(tr("Open a document first"));
        return;
    }
    let page = current_page(shell);
    let copied = comment_count(&text);
    if apply(shell, Edit::PasteComments { xfdf: text, page, offset: None }) {
        shell.say(fill("Pasted {} comments on page {}", &[&copied, &(page + 1)]));
    }
}

// ---- attaching a file to a comment --------------------------------------------------------

/// Asks for the file to attach to a comment.
fn ask_attach(shell: &mut Shell, ui: &mut Ui<'_>) {
    if shell.active_id().is_none() {
        shell.say(tr("Open a document first"));
        return;
    }
    ui.show_file_dialog(ATTACH_KEY, FileDialog::open_file().title(tr("Attach a file")).filter(tr("All files"), &["*"]));
}

/// Adds the comment that holds the file the dialog returned.
fn attach_result(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(paths) = files::chosen(ui, ATTACH_KEY) else { return };
    let Some(path) = paths.first() else { return };
    if shell.active_id().is_none() {
        shell.say(tr("Open a document first"));
        return;
    }
    let bytes = match files::read(path) {
        Ok(bytes) => bytes,
        Err(why) => {
            shell.say(why);
            return;
        }
    };
    let page = current_page(shell);
    let Some(at) = page_corner(shell, page) else {
        shell.say(tr("This document has no page to put the file on"));
        return;
    };
    let name = path.file_name().map_or_else(|| "attachment".to_string(), |n| n.to_string_lossy().into_owned());
    let Some(shape) = attachment_shape(at, &name, bytes.to_vec()) else {
        shell.say(tr("This build cannot attach a file to a comment"));
        return;
    };
    let style = Style::default_for(&shape);
    let edit = Edit::AddAnnotation(NewAnnotation { page, shape, style, contents: String::new(), author: author(shell) });
    if apply(shell, edit) {
        shell.say(fill("Attached {} to page {}", &[&name, &(page + 1)]));
    }
}

/// The shape of a comment that holds a file: the engine's `Shape::Attachment`, when it has one.
fn attachment_shape(at: [f64; 2], file: &str, data: Vec<u8>) -> Option<Shape> {
    Some(Shape::Attachment { at, icon: AttachIcon::PushPin, file: file.to_string(), data })
}

/// The top-left corner of a page in user space, where a comment's icon goes.
fn page_corner(shell: &Shell, page: usize) -> Option<[f64; 2]> {
    let info = shell.active_doc()?.info.pages.get(page)?;
    Some([f64::from(info.crop[0].min(info.crop[2])), f64::from(info.crop[1].max(info.crop[3]))])
}

// ---- the comments summary ------------------------------------------------------------------

/// One line of the comments summary: a page heading, or a comment.
struct Row {
    page: usize,
    author: String,
    text: String,
    status: String,
    /// Whether the row heads a page's comments.
    header: bool,
}

/// The dialog listing the document's comments, grouped by page.
fn summary_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !shell.exchange.summary {
        return;
    }
    if !ui.is_dialog_open(SUMMARY_KEY) {
        ui.open_dialog(SUMMARY_KEY);
    }
    let rows = shell.active_doc().map(summary_rows).unwrap_or_default();
    let mut answer = Answer::Keep;
    ui.dialog(SUMMARY_KEY).title(tr("Comments")).children(|ui| {
        draw_summary(ui, &rows, &mut answer);
    });
    if ui.dialog_dismissed(SUMMARY_KEY) {
        answer = Answer::Cancel;
    }
    if answer == Answer::Cancel {
        shell.exchange.summary = false;
        ui.close_dialog(SUMMARY_KEY);
    }
}

/// The comments of the document, grouped by page.
fn draw_summary(ui: &mut Ui<'_>, rows: &[Row], answer: &mut Answer) {
    ui.column().w(460.0).gap(8.0).children(|ui| {
        if rows.is_empty() {
            ui.text(tr("This document has no comments.")).muted();
        } else {
            ui.scroll().h(360.0).w(440.0).children(|ui| {
                ui.list(rows.len()).row_height(44.0).fill().show(|ui, row| {
                    let row = &rows[row];
                    if row.header {
                        ui.text(fill("Page {}", &[&(row.page + 1)])).muted().font_semibold();
                        return;
                    }
                    ui.column().w_fill().gap(2.0).children(|ui| {
                        ui.text(row.author.as_str()).font_semibold();
                        ui.text(row.text.as_str()).truncate();
                        if !row.status.is_empty() {
                            ui.text(fill("Status: {}", &[&row.status])).muted();
                        }
                    });
                });
            });
        }
        ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
            if ui.button(tr("Close")).clicked() {
                *answer = Answer::Cancel;
            }
        });
    });
}

/// The document's comments, grouped by page, in page order.
fn summary_rows(doc: &Document) -> Vec<Row> {
    let mut notes: Vec<&Annotation> = doc.info.annotations.iter().collect();
    notes.sort_by_key(|note| note.page);
    let mut rows: Vec<Row> = Vec::new();
    let mut page: Option<usize> = None;
    for note in notes {
        if page != Some(note.page) {
            page = Some(note.page);
            rows.push(Row { page: note.page, author: String::new(), text: String::new(), status: String::new(), header: true });
        }
        rows.push(Row {
            page: note.page,
            author: note.author.clone().unwrap_or_else(|| tr("Unknown").to_string()),
            text: note.contents.clone().filter(|text| !text.is_empty()).unwrap_or_else(|| note.subtype.clone()),
            status: note.state.clone().unwrap_or_default(),
            header: false,
        });
    }
    rows
}

// ---- finding and replacing ------------------------------------------------------------------

/// The dialog asking what to find, what to put in its place, and where.
fn replace_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !shell.exchange.replace_open {
        return;
    }
    if !ui.is_dialog_open(REPLACE_KEY) {
        ui.open_dialog(REPLACE_KEY);
    }
    let mut answer = Answer::Keep;
    {
        let mut fields = shell.exchange.replace.clone();
        ui.dialog(REPLACE_KEY).title(tr("Find and replace")).children(|ui| {
            draw_replace(ui, &mut fields, &mut answer);
        });
        shell.exchange.replace = fields;
    }
    if ui.dialog_dismissed(REPLACE_KEY) {
        answer = Answer::Cancel;
    }
    match answer {
        Answer::Keep => {}
        Answer::Cancel => {
            shell.exchange.replace_open = false;
            ui.close_dialog(REPLACE_KEY);
        }
        Answer::Apply => {
            shell.exchange.replace_open = false;
            ui.close_dialog(REPLACE_KEY);
            run_replace(shell);
        }
    }
}

/// The fields of the Find and Replace dialog.
fn draw_replace(ui: &mut Ui<'_>, fields: &mut ReplaceState, answer: &mut Answer) {
    ui.column().w(420.0).gap(8.0).children(|ui| {
        ui.text(tr("Find")).muted();
        ui.text_input(&mut fields.find).placeholder(tr("The text to find")).w_fill();
        ui.text(tr("Replace with")).muted();
        ui.text_input(&mut fields.with).placeholder(tr("The text to put in its place")).w_fill();
        ui.row().w_fill().gap(8.0).children(|ui| {
            ui.checkbox(&mut fields.case_sensitive, tr("Match case"));
            ui.checkbox(&mut fields.whole_words, tr("Whole words"));
        });
        ui.select(&mut fields.scope, &SCOPES.map(|(scope, name)| (scope, tr(name)))).w_fill();
        ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
            if ui.button(tr("Cancel")).clicked() {
                *answer = Answer::Cancel;
            }
            if ui.button(tr("Replace all")).primary().clicked() {
                *answer = Answer::Apply;
            }
        });
    });
}

/// Replaces what the dialog asks for, and says what was replaced and what was left.
fn run_replace(shell: &mut Shell) {
    let Some(id) = shell.active_id() else {
        shell.say(tr("Open a document first"));
        return;
    };
    let fields = shell.exchange.replace.clone();
    let query =
        Replace { find: fields.find.clone(), with: fields.with.clone(), case_sensitive: fields.case_sensitive, whole_words: fields.whole_words };
    let count = shell.session.get(id).map_or(0, |doc| doc.info.pages.len());
    let pages = replace_pages(shell, fields.scope, count);
    let found = found_counts(shell, &query);
    let planned = match shell.session.get(id) {
        Some(doc) => doc.plan_replace(&pages, &query, Which::All, found.as_ref()),
        None => return,
    };
    let plan = match planned {
        Ok(plan) => plan,
        Err(why) => {
            shell.say(why.to_string());
            return;
        }
    };
    if let Some(edit) = plan.edit.clone()
        && !apply(shell, edit)
    {
        return;
    }
    shell.say(outcome(&plan));
}

/// The pages a replacement covers: every page, or the one the view is on.
fn replace_pages(shell: &Shell, scope: Scope, count: usize) -> Vec<usize> {
    match scope {
        Scope::All => (0..count).collect(),
        Scope::Current => vec![current_page(shell)],
    }
}

/// How many matches the find bar holds on each page, when it looks for the same text the
/// replacement does: the matches no paragraph holds are then counted, not lost.
fn found_counts(shell: &Shell, query: &Replace) -> Option<BTreeMap<usize, usize>> {
    let tab = shell.active.and_then(|index| shell.tabs.get(index))?;
    if tab.find.query != query.find || tab.find.case_sensitive != query.case_sensitive || tab.find.whole_words != query.whole_words {
        return None;
    }
    let mut found: BTreeMap<usize, usize> = BTreeMap::new();
    for hit in &tab.find.hits {
        *found.entry(hit.page).or_insert(0) += 1;
    }
    Some(found)
}

/// What to tell the user: how many matches were replaced, on how many pages, what was left
/// alone and why, and what the engine refused.
fn outcome(plan: &Replacement) -> String {
    let skipped = plan.skipped_total();
    if plan.replaced == 0 && skipped == 0 {
        return tr("No matches to replace").to_string();
    }
    let mut message =
        if plan.replaced == 0 { tr("Nothing replaced").to_string() } else { fill("Replaced {} on {} page(s)", &[&plan.replaced, &plan.pages.len()]) };
    if skipped > 0 {
        message.push_str(&fill(". {} skipped: {}", &[&skipped, &why_text(plan)]));
    }
    for refusal in &plan.refusals {
        message.push_str(&fill(". {}", &[refusal]));
    }
    message
}

/// Why the matches were left alone, by reason and count.
fn why_text(plan: &Replacement) -> String {
    plan.skipped.iter().map(|(reason, count)| fill("{} ({})", &[&reason.wording(), count])).collect::<Vec<String>>().join(", ")
}

/// The page the view is on.
fn current_page(shell: &Shell) -> usize {
    shell.active.and_then(|index| shell.tabs.get(index)).map_or(0, |tab| tab.view.page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdfcraft_engine::find_replace::Skip;

    #[test]
    fn a_page_number_is_read_as_the_page_it_names() {
        assert_eq!(page_number("3", 5), Some(2));
        assert_eq!(page_number(" 1 ", 5), Some(0));
        assert_eq!(page_number("0", 5), None);
        assert_eq!(page_number("6", 5), None);
        assert_eq!(page_number("two", 5), None);
        assert_eq!(page_number("", 5), None);
    }

    #[test]
    fn a_replacement_says_what_it_replaced() {
        let plan = Replacement { replaced: 3, pages: vec![0, 1], ..Replacement::default() };
        assert_eq!(outcome(&plan), fill("Replaced {} on {} page(s)", &[&3, &2]));
    }

    #[test]
    fn a_replacement_says_what_it_left_alone() {
        let mut plan = Replacement { replaced: 3, pages: vec![0, 1], ..Replacement::default() };
        plan.skipped.insert(Skip::ScannedText, 2);
        let replaced = fill("Replaced {} on {} page(s)", &[&3, &2]);
        let skipped = fill(". {} skipped: {}", &[&2, &fill("{} ({})", &[&Skip::ScannedText.wording(), &2])]);
        assert_eq!(outcome(&plan), replaced + &skipped);
    }

    #[test]
    fn a_replacement_with_nothing_to_replace_says_so() {
        assert_eq!(outcome(&Replacement::default()), tr("No matches to replace"));
        let plan = Replacement { skipped: BTreeMap::from([(Skip::NotEditable, 1)]), ..Replacement::default() };
        let nothing = tr("Nothing replaced").to_string();
        let skipped = fill(". {} skipped: {}", &[&1, &fill("{} ({})", &[&Skip::NotEditable.wording(), &1])]);
        assert_eq!(outcome(&plan), nothing + &skipped);
    }

    #[test]
    fn a_comment_file_is_read_without_its_byte_order_mark() {
        assert_eq!(xfdf_text(b"\xef\xbb\xbf<xfdf/>"), "<xfdf/>");
        assert_eq!(xfdf_text(b"<xfdf/>"), "<xfdf/>");
    }

    #[test]
    fn an_export_keeps_the_xfdf_extension() {
        assert_eq!(xfdf_path(Path::new("comments.pdf")), PathBuf::from("comments.xfdf"));
        assert_eq!(xfdf_path(Path::new("comments.xfdf")), PathBuf::from("comments.xfdf"));
        assert_eq!(xfdf_path(Path::new("a.b/comments")), PathBuf::from("a.b/comments.xfdf"));
    }
}
