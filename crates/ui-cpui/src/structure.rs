//! The structure of a document: its bookmarks, its links, its attachments, and the text and
//! images added to its pages.

use std::path::{Path, PathBuf};

use cpui::{Color, FileDialog, Ui};
use pdfcraft_engine::text_style_bookmarks::{TextStyle, TextStyleUse};
use pdfcraft_engine::{AddedText, Edit, LinkAction, LinkItem, LinkStyle, LinkZoom, mime_for_name};
use pdfcraft_render::{Attachment, AttachmentSource, OutlineItem, PageInfo};

use crate::app::Shell;
use crate::files;
use crate::panels::Panel;
use crate::text::{fill, tr};
use crate::tools::{apply, user_rect};

/// The key the file to attach is chosen under.
const ATTACH_FILE: &str = "structure:attach-file";
/// The key the image to add is chosen under.
const IMAGE_FILE: &str = "structure:image-file";
/// The key the new bookmark's dialog is opened under.
const BOOKMARK: &str = "structure:bookmark";
/// The key the bookmark's rename dialog is opened under.
const RENAME: &str = "structure:rename";
/// The key the text styles' dialog is opened under.
const STYLES: &str = "structure:styles";
/// The key the links' dialog is opened under.
const LINKS: &str = "structure:links";
/// The key the new text's dialog is opened under.
const TEXT: &str = "structure:text";
/// The key the file to attach's description dialog is opened under.
const ATTACH: &str = "structure:attach";
/// The key the attachment description's dialog is opened under.
const DESCRIBE: &str = "structure:describe";
/// How many levels of bookmarks the styles' dialog offers.
const LEVELS: usize = 4;
/// The images the file dialog offers.
const IMAGES: &[&str] = &["png", "jpg", "jpeg", "tif", "tiff", "bmp", "webp", "gif"];

/// What this module remembers between frames: its dialogs and their options.
#[derive(Default)]
pub struct State {
    /// The bookmark being added.
    bookmark: Option<Bookmark>,
    /// The bookmark being renamed.
    rename: Option<Rename>,
    /// The styles the bookmarks are made from.
    styles: Option<Styles>,
    /// The link being added or edited.
    link: Option<Link>,
    /// The text being added.
    text: Option<Text>,
    /// The file waiting to be attached.
    attach: Option<Attach>,
    /// The attachment whose description is being changed.
    describe: Option<Describe>,
    /// The attachment the Save dialog is for: its place in the document's list of them.
    saving: Option<usize>,
    /// The bookmark picked in the panel.
    picked: Option<Vec<usize>>,
}

/// The bookmark being added: its title, its page and where in the outline it goes.
#[derive(Default)]
struct Bookmark {
    /// Its title.
    title: String,
    /// The page it goes to, as the reader counts them.
    page: usize,
    /// The place it goes, among the places the dialog offers.
    place: usize,
}

/// The bookmark being renamed.
#[derive(Default)]
struct Rename {
    /// Where the bookmark is in the outline.
    path: Vec<usize>,
    /// Its new title.
    title: String,
}

/// The styles the bookmarks are made from.
#[derive(Default)]
struct Styles {
    /// The document's text styles, the largest first.
    styles: Vec<TextStyleUse>,
    /// The style of each level, level 1 first; a level without one ends the list.
    levels: [Option<usize>; LEVELS],
}

/// The link being added or edited.
struct Link {
    /// The link being edited, its place among the page's annotations; a new link when `None`.
    edit: Option<usize>,
    /// The page the link is on.
    page: usize,
    /// The box of the link, in points from the top-left of the page as shown.
    left: f64,
    top: f64,
    width: f64,
    height: f64,
    /// Where the link goes.
    kind: Kind,
    /// The page the link goes to, as the reader counts them.
    page_to: usize,
    /// The web address the link goes to.
    url: String,
    /// How the page is shown when the link is followed.
    zoom: LinkZoom,
    /// How the link is drawn.
    style: LinkStyle,
    /// Whether the link's rectangle is drawn.
    border: bool,
}

/// Whether a link goes to a page of this document or to a web address.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Page,
    Uri,
}

/// The text being added to a page.
#[derive(Default)]
struct Text {
    /// The page it goes on.
    page: usize,
    /// The text itself.
    text: String,
    /// Its size, in points.
    size: f64,
    /// The box it is written in, in points from the top-left of the page as shown.
    left: f64,
    top: f64,
    width: f64,
}

/// The file waiting to be attached.
#[derive(Default)]
struct Attach {
    /// Its name.
    name: String,
    /// Its bytes.
    bytes: Vec<u8>,
    /// The description the user typed.
    description: String,
}

/// The attachment whose description is being changed.
#[derive(Default)]
struct Describe {
    /// Its key in the document's name tree.
    key: String,
    /// The description.
    text: String,
}

/// A bookmark of the outline, as the panel lists it.
struct Row {
    /// How deep it is in the outline.
    depth: usize,
    /// Its title.
    title: String,
    /// The page it goes to.
    page: Option<usize>,
    /// Where it is in the outline.
    path: Vec<usize>,
    /// How many bookmarks are under it.
    children: usize,
}

/// A place a new bookmark can go.
struct Place {
    /// The bookmark it goes under; empty for the top level.
    parent: Vec<usize>,
    /// Its title.
    title: String,
    /// How deep it is in the outline.
    depth: usize,
    /// Where it goes among the parent's children.
    index: usize,
}

impl Place {
    /// The label the dialog shows for it.
    fn label(&self) -> String {
        if self.parent.is_empty() && self.depth == 0 {
            return tr("At the top level").to_string();
        }
        format!("{}{}", "    ".repeat(self.depth), self.title)
    }
}

/// The commands this module runs; false for the ones it leaves to others.
pub fn run(shell: &mut Shell, id: &str, ui: &mut Ui<'_>) -> bool {
    match id {
        "bookmark.add" => open_bookmark(shell),
        "bookmark.from_structure" => from_structure(shell),
        "bookmark.from_text_styles" => open_styles(shell),
        "edit.link" => open_links(shell),
        "edit.links_from_urls" => links_from_urls(shell),
        "edit.remove_links" => remove_links(shell),
        "edit.attach" => {
            ui.show_file_dialog(ATTACH_FILE, FileDialog::open_file().title(tr("Attach a file")));
        }
        "edit.text" => open_text(shell),
        "edit.image" => {
            ui.show_file_dialog(IMAGE_FILE, FileDialog::open_file().title(tr("Add an image")).filter(tr("Images"), IMAGES));
        }
        "edit.edit_text" => shell.say(tr("Editing the text and images of a page is not in this build yet")),
        _ => return false,
    }
    true
}

/// Whether one of this module's dialogs is open. The page view leaves the pointer alone
/// while one is, so a click meant for the dialog does not reach the pages behind it.
pub fn dialog_open(shell: &Shell) -> bool {
    let state = &shell.structure;
    state.bookmark.is_some()
        || state.rename.is_some()
        || state.styles.is_some()
        || state.link.is_some()
        || state.text.is_some()
        || state.attach.is_some()
        || state.describe.is_some()
}

/// Draws the module's dialog, when one is open.
pub fn dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    image_file(shell, ui);
    attach_file(shell, ui);
    bookmark_dialog(shell, ui);
    rename_dialog(shell, ui);
    styles_dialog(shell, ui);
    link_dialog(shell, ui);
    text_dialog(shell, ui);
    attach_dialog(shell, ui);
    describe_dialog(shell, ui);
}

/// Draws the side panel `panel` when it is one of this module's; returns whether it drew it.
pub fn panel(shell: &mut Shell, ui: &mut Ui<'_>, panel: Panel) -> bool {
    match panel {
        Panel::Bookmarks => {
            bookmarks_panel(shell, ui);
            true
        }
        Panel::Attachments => {
            attachments_panel(shell, ui);
            true
        }
        _ => false,
    }
}

/// Acts on the file a dialog of this module returned; returns whether the dialog was its own.
pub fn file_result(shell: &mut Shell, key: &str, paths: &[PathBuf]) -> bool {
    if key != files::ATTACHMENT {
        return false;
    }
    save_attachment(shell, paths);
    true
}

/// Acts on a click on a page that was not a drag (the point is in the page's view space);
/// returns whether it did something.
pub fn clicked(_shell: &mut Shell, _page: usize, _x: f32, _y: f32) -> bool {
    false
}

// ---- the commands -----------------------------------------------------------------------

/// Opens the dialog that adds a bookmark to the active document.
fn open_bookmark(shell: &mut Shell) {
    let Some(page) = current_page(shell) else {
        shell.say(tr("Open a document first"));
        return;
    };
    if page_count(shell) == 0 {
        shell.say(tr("This document has no pages"));
        return;
    }
    shell.structure.bookmark = Some(Bookmark { title: String::new(), page: page + 1, place: 0 });
}

/// Makes bookmarks for the document's tagged headings.
fn from_structure(shell: &mut Shell) {
    if apply(shell, Edit::BookmarksFromStructure) {
        shell.show_panel(Panel::Bookmarks);
    }
}

/// Opens the dialog that chooses the text styles the bookmarks are made from.
fn open_styles(shell: &mut Shell) {
    let Some(doc) = shell.active_doc() else {
        shell.say(tr("Open a document first"));
        return;
    };
    if !doc.allows_copying() {
        shell.say(tr("The document's security settings don't allow copying text and images"));
        return;
    }
    let styles = doc.text_styles();
    if styles.is_empty() {
        shell.say(tr("This document has no text to make bookmarks from"));
        return;
    }
    let first = (styles.len() > 1).then_some(0);
    shell.structure.styles = Some(Styles { styles, levels: [first, None, None, None] });
}

/// Opens the dialog that adds and edits the links of the current page.
fn open_links(shell: &mut Shell) {
    let Some(page) = current_page(shell) else {
        shell.say(tr("Open a document first"));
        return;
    };
    let Some(info) = page_info(shell, page) else {
        shell.say(tr("This document has no pages"));
        return;
    };
    let width = f64::from(info.width);
    shell.structure.link = Some(Link {
        edit: None,
        page,
        left: 40.0,
        top: 40.0,
        width: (width - 80.0).clamp(40.0, 240.0),
        height: 24.0,
        kind: Kind::Page,
        page_to: page + 1,
        url: String::new(),
        zoom: LinkZoom::Inherit,
        style: LinkStyle::default(),
        border: false,
    });
}

/// Makes links for the web addresses in the document's text.
fn links_from_urls(shell: &mut Shell) {
    let Some(id) = shell.active_id() else {
        shell.say(tr("Open a document first"));
        return;
    };
    let links = shell.session.find_urls(id);
    if links.is_empty() {
        shell.say(tr("No web addresses were found in the text"));
        return;
    }
    let count = links.len();
    if apply(shell, Edit::AddLinks { links, style: LinkStyle::default() }) {
        shell.say(fill("Added {} links", &[&count]));
    }
}

/// Removes every link of the document.
fn remove_links(shell: &mut Shell) {
    let Some(doc) = shell.active_doc() else {
        shell.say(tr("Open a document first"));
        return;
    };
    let count = doc.links().len();
    if count == 0 {
        shell.say(tr("No links to remove"));
        return;
    }
    if apply(shell, Edit::RemoveLinks { pages: None }) {
        shell.say(fill("Removed {} links", &[&count]));
    }
}

/// Opens the dialog that adds text to the current page.
fn open_text(shell: &mut Shell) {
    let Some(page) = current_page(shell) else {
        shell.say(tr("Open a document first"));
        return;
    };
    let Some(info) = page_info(shell, page) else {
        shell.say(tr("This document has no pages"));
        return;
    };
    let width = f64::from(info.width);
    shell.structure.text = Some(Text { page, text: String::new(), size: 12.0, left: 40.0, top: 40.0, width: (width - 80.0).clamp(80.0, 320.0) });
}

/// Reads the image the file dialog chose and puts it on the current page.
fn image_file(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(paths) = ui.file_dialog_result(IMAGE_FILE) else { return };
    let Some(path) = paths.first() else { return };
    let Some(page) = current_page(shell) else {
        shell.say(tr("Open a document first"));
        return;
    };
    let name = file_name(path);
    match files::read(path) {
        // The engine centres the picture on the page at its natural size, shrunk to fit.
        Ok(bytes) => {
            apply(shell, Edit::AddImage { page, rect: None, name, bytes });
        }
        Err(why) => shell.say(why),
    }
}

/// Reads the file the attach dialog chose and asks for its description.
fn attach_file(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(paths) = ui.file_dialog_result(ATTACH_FILE) else { return };
    let Some(path) = paths.first() else { return };
    let name = file_name(path);
    match files::read(path) {
        Ok(bytes) => {
            shell.structure.attach = Some(Attach { name, bytes: bytes.as_ref().clone(), description: String::new() });
        }
        Err(why) => shell.say(why),
    }
}

// ---- the dialogs --------------------------------------------------------------------------

/// Draws the dialog that adds a bookmark.
fn bookmark_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(mut draft) = shell.structure.bookmark.take() else { return };
    let places = bookmark_places(shell);
    let pages = page_count(shell);
    let options: Vec<(usize, String)> = places.iter().enumerate().map(|(index, place)| (index, place.label())).collect();
    let mut done = false;
    let mut cancel = false;
    if !ui.is_dialog_open(BOOKMARK) {
        ui.open_dialog(BOOKMARK);
    }
    ui.dialog(BOOKMARK).title(tr("New bookmark")).children(|ui| {
        ui.column().w(400.0).gap(8.0).children(|ui| {
            ui.text(tr("Title")).muted();
            ui.text_input(&mut draft.title).placeholder(tr("Untitled")).w_fill();
            ui.text(tr("Page")).muted();
            ui.number_input(&mut draft.page, 1..=pages.max(1));
            ui.text(tr("Where")).muted();
            ui.select(&mut draft.place, &options).w_fill();
            ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                if ui.button(tr("Cancel")).clicked() {
                    cancel = true;
                }
                if ui.button(tr("Add")).primary().clicked() {
                    done = true;
                }
            });
        });
    });
    if ui.dialog_dismissed(BOOKMARK) {
        ui.close_dialog(BOOKMARK);
        return;
    }
    if cancel {
        ui.close_dialog(BOOKMARK);
        return;
    }
    if !done {
        shell.structure.bookmark = Some(draft);
        return;
    }
    ui.close_dialog(BOOKMARK);
    add_bookmark(shell, &draft, &places);
}

/// Adds the bookmark the dialog collected.
fn add_bookmark(shell: &mut Shell, draft: &Bookmark, places: &[Place]) {
    let title = draft.title.trim();
    if title.is_empty() {
        shell.say(tr("A bookmark needs a title"));
        return;
    }
    let Some(place) = places.get(draft.place) else { return };
    let pages = page_count(shell);
    if draft.page == 0 || draft.page > pages {
        shell.say(fill("This document has {} pages", &[&pages]));
        return;
    }
    let edit =
        Edit::AddBookmark { parent: place.parent.clone(), index: place.index, title: title.to_string(), page: draft.page - 1, left: None, top: None };
    if apply(shell, edit) {
        shell.show_panel(Panel::Bookmarks);
    }
}

/// Draws the dialog that renames a bookmark.
fn rename_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(mut draft) = shell.structure.rename.take() else { return };
    let mut done = false;
    let mut cancel = false;
    if !ui.is_dialog_open(RENAME) {
        ui.open_dialog(RENAME);
    }
    ui.dialog(RENAME).title(tr("Rename bookmark")).children(|ui| {
        ui.column().w(360.0).gap(8.0).children(|ui| {
            ui.text_input(&mut draft.title).autofocus().w_fill();
            ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                if ui.button(tr("Cancel")).clicked() {
                    cancel = true;
                }
                if ui.button(tr("Rename")).primary().clicked() {
                    done = true;
                }
            });
        });
    });
    if ui.dialog_dismissed(RENAME) {
        ui.close_dialog(RENAME);
        return;
    }
    if cancel {
        ui.close_dialog(RENAME);
        return;
    }
    if !done {
        shell.structure.rename = Some(draft);
        return;
    }
    ui.close_dialog(RENAME);
    let title = draft.title.trim().to_string();
    if title.is_empty() {
        shell.say(tr("A bookmark needs a title"));
        return;
    }
    apply(shell, Edit::RenameBookmark { path: draft.path, title });
}

/// Draws the dialog that chooses the text styles the bookmarks are made from.
fn styles_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(mut draft) = shell.structure.styles.take() else { return };
    let options: Vec<(Option<usize>, String)> = std::iter::once((None, tr("None").to_string()))
        .chain(draft.styles.iter().enumerate().map(|(index, style)| (Some(index), style_label(style))))
        .collect();
    let mut done = false;
    let mut cancel = false;
    if !ui.is_dialog_open(STYLES) {
        ui.open_dialog(STYLES);
    }
    ui.dialog(STYLES).title(tr("New bookmarks from text styles")).children(|ui| {
        ui.column().w(460.0).gap(6.0).children(|ui| {
            ui.text(tr("Choose a text style for each level of bookmark.")).muted();
            for level in 0..LEVELS {
                ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                    ui.text(fill("Level {}", &[&(level + 1)])).w(80.0);
                    ui.select(&mut draft.levels[level], &options).w_fill();
                });
            }
            ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                if ui.button(tr("Cancel")).clicked() {
                    cancel = true;
                }
                if ui.button(tr("Create")).primary().clicked() {
                    done = true;
                }
            });
        });
    });
    if ui.dialog_dismissed(STYLES) {
        ui.close_dialog(STYLES);
        return;
    }
    if cancel {
        ui.close_dialog(STYLES);
        return;
    }
    if !done {
        shell.structure.styles = Some(draft);
        return;
    }
    ui.close_dialog(STYLES);
    let levels = chosen_levels(&draft);
    if levels.is_empty() {
        shell.say(tr("Choose a text style for at least one bookmark level"));
        return;
    }
    if apply(shell, Edit::BookmarksFromTextStyles { levels }) {
        shell.show_panel(Panel::Bookmarks);
    }
}

/// Draws the dialog that adds and edits the links of a page.
fn link_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(mut draft) = shell.structure.link.take() else { return };
    let links = page_links(shell, draft.page);
    let pages = page_count(shell);
    let mut done = false;
    let mut cancel = false;
    let mut remove: Option<usize> = None;
    let mut edit: Option<usize> = None;
    if !ui.is_dialog_open(LINKS) {
        ui.open_dialog(LINKS);
    }
    ui.dialog(LINKS).title(tr("Links")).children(|ui| {
        ui.column().w(440.0).gap(8.0).children(|ui| {
            link_list(ui, &links, &mut remove, &mut edit);
            ui.separator();
            link_form(ui, &mut draft, pages);
            ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                if ui.button(tr("Cancel")).clicked() {
                    cancel = true;
                }
                let label = if draft.edit.is_some() { tr("Save") } else { tr("Add") };
                if ui.button(label).primary().clicked() {
                    done = true;
                }
            });
        });
    });
    if ui.dialog_dismissed(LINKS) {
        ui.close_dialog(LINKS);
        return;
    }
    if cancel {
        ui.close_dialog(LINKS);
        return;
    }
    if done {
        ui.close_dialog(LINKS);
        apply_link(shell, &draft);
        return;
    }
    if let Some(index) = remove {
        apply(shell, Edit::DeleteLink { page: draft.page, index });
    }
    if let Some(index) = edit
        && let Some(link) = links.iter().find(|link| link.index == index)
        && let Some(info) = page_info(shell, draft.page)
    {
        draft = link_draft(link, &info);
    }
    shell.structure.link = Some(draft);
}

/// The links of the page, each with what can be done to it.
fn link_list(ui: &mut Ui<'_>, links: &[LinkItem], remove: &mut Option<usize>, edit: &mut Option<usize>) {
    if links.is_empty() {
        ui.text(tr("This page has no links.")).muted();
        return;
    }
    for link in links {
        let index = link.index;
        let editable = matches!(link.action, LinkAction::Page { .. } | LinkAction::Uri(_));
        ui.row().w_fill().gap(6.0).items_center().children(|ui| {
            ui.text(link_label(link)).truncate();
            ui.spacer();
            if editable && ui.button(tr("Edit")).small().ghost().clicked() {
                *edit = Some(index);
            }
            if ui.button(tr("Delete")).small().ghost().clicked() {
                *remove = Some(index);
            }
        });
    }
}

/// The box and the target of the link being added or edited.
fn link_form(ui: &mut Ui<'_>, draft: &mut Link, pages: usize) {
    ui.text(tr("Box on the page (points from the top-left corner)")).muted();
    ui.row().w_fill().gap(6.0).children(|ui| {
        ui.text(tr("Left")).w(48.0);
        ui.number_input(&mut draft.left, 0.0..=2000.0).decimals(0).step(10.0);
        ui.text(tr("Top")).w(48.0);
        ui.number_input(&mut draft.top, 0.0..=2000.0).decimals(0).step(10.0);
    });
    ui.row().w_fill().gap(6.0).children(|ui| {
        ui.text(tr("Width")).w(48.0);
        ui.number_input(&mut draft.width, 1.0..=2000.0).decimals(0).step(10.0);
        ui.text(tr("Height")).w(48.0);
        ui.number_input(&mut draft.height, 1.0..=2000.0).decimals(0).step(10.0);
    });
    ui.text(tr("Goes to")).muted();
    let mut kind = draft.kind;
    ui.select(&mut kind, &[(Kind::Page, tr("A page of this document")), (Kind::Uri, tr("A web address"))]).w_fill();
    draft.kind = kind;
    match draft.kind {
        Kind::Page => {
            ui.row().w_fill().gap(6.0).items_center().children(|ui| {
                ui.text(tr("Page")).w(48.0);
                ui.number_input(&mut draft.page_to, 1..=pages.max(1));
            });
        }
        Kind::Uri => {
            ui.text_input(&mut draft.url).placeholder(tr("https://example.com")).w_fill();
        }
    }
    ui.checkbox(&mut draft.border, tr("Draw a border around the link"));
}

/// Adds or changes the link the dialog collected.
fn apply_link(shell: &mut Shell, draft: &Link) {
    let Some(info) = page_info(shell, draft.page) else {
        shell.say(tr("This page is gone"));
        return;
    };
    if draft.kind == Kind::Uri && draft.url.trim().is_empty() {
        shell.say(tr("Type the web address the link goes to"));
        return;
    }
    let rect = user_rect(&info, [draft.left as f32, draft.top as f32, (draft.left + draft.width) as f32, (draft.top + draft.height) as f32]);
    let action = match draft.kind {
        Kind::Page => LinkAction::Page { page: draft.page_to.saturating_sub(1), zoom: draft.zoom },
        Kind::Uri => LinkAction::Uri(draft.url.trim().to_string()),
    };
    let style = LinkStyle { visible: draft.border, ..draft.style };
    let edit = match draft.edit {
        Some(index) => Edit::SetLink { page: draft.page, index, rect: Some(rect), action: Some(action), style: Some(style) },
        None => Edit::AddLink { page: draft.page, rect, action, style },
    };
    apply(shell, edit);
}

/// Draws the dialog that adds text to a page.
fn text_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(mut draft) = shell.structure.text.take() else { return };
    let mut done = false;
    let mut cancel = false;
    if !ui.is_dialog_open(TEXT) {
        ui.open_dialog(TEXT);
    }
    ui.dialog(TEXT).title(tr("Add text")).children(|ui| {
        ui.column().w(400.0).gap(8.0).children(|ui| {
            ui.text(tr("Text")).muted();
            ui.text_input(&mut draft.text).placeholder(tr("Text")).w_fill();
            ui.row().w_fill().gap(6.0).items_center().children(|ui| {
                ui.text(tr("Size")).w(48.0);
                ui.number_input(&mut draft.size, 1.0..=500.0).decimals(1).step(1.0);
            });
            ui.text(tr("Place on the page (points from the top-left corner)")).muted();
            ui.row().w_fill().gap(6.0).children(|ui| {
                ui.text(tr("Left")).w(48.0);
                ui.number_input(&mut draft.left, 0.0..=2000.0).decimals(0).step(10.0);
                ui.text(tr("Top")).w(48.0);
                ui.number_input(&mut draft.top, 0.0..=2000.0).decimals(0).step(10.0);
            });
            ui.row().w_fill().gap(6.0).children(|ui| {
                ui.text(tr("Width")).w(48.0);
                ui.number_input(&mut draft.width, 10.0..=2000.0).decimals(0).step(10.0);
            });
            ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                if ui.button(tr("Cancel")).clicked() {
                    cancel = true;
                }
                if ui.button(tr("Add")).primary().clicked() {
                    done = true;
                }
            });
        });
    });
    if ui.dialog_dismissed(TEXT) {
        ui.close_dialog(TEXT);
        return;
    }
    if cancel {
        ui.close_dialog(TEXT);
        return;
    }
    if !done {
        shell.structure.text = Some(draft);
        return;
    }
    ui.close_dialog(TEXT);
    apply_text(shell, &draft);
}

/// Puts the text the dialog collected on its page.
fn apply_text(shell: &mut Shell, draft: &Text) {
    if draft.text.trim().is_empty() {
        shell.say(tr("Type some text first"));
        return;
    }
    let Some(info) = page_info(shell, draft.page) else {
        shell.say(tr("This page is gone"));
        return;
    };
    let rect = text_rect(&info, draft.left, draft.top, draft.width, draft.size);
    let text = AddedText { rect, text: draft.text.clone(), size: draft.size, ..AddedText::default() };
    apply(shell, Edit::AddText { page: draft.page, text });
}

/// Draws the dialog that describes the file being attached.
fn attach_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(mut draft) = shell.structure.attach.take() else { return };
    let mut done = false;
    let mut cancel = false;
    if !ui.is_dialog_open(ATTACH) {
        ui.open_dialog(ATTACH);
    }
    ui.dialog(ATTACH).title(tr("Attach a file")).children(|ui| {
        ui.column().w(400.0).gap(8.0).children(|ui| {
            ui.text(fill("{} ({} bytes)", &[&draft.name, &draft.bytes.len()])).muted();
            ui.text(tr("Description")).muted();
            ui.text_input(&mut draft.description).placeholder(tr("Description")).w_fill();
            ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                if ui.button(tr("Cancel")).clicked() {
                    cancel = true;
                }
                if ui.button(tr("Attach")).primary().clicked() {
                    done = true;
                }
            });
        });
    });
    if ui.dialog_dismissed(ATTACH) {
        ui.close_dialog(ATTACH);
        return;
    }
    if cancel {
        ui.close_dialog(ATTACH);
        return;
    }
    if !done {
        shell.structure.attach = Some(draft);
        return;
    }
    ui.close_dialog(ATTACH);
    let description = draft.description.trim();
    let edit = Edit::AddAttachment {
        name: draft.name.clone(),
        bytes: draft.bytes.clone(),
        description: (!description.is_empty()).then(|| description.to_string()),
        mime: mime_for_name(&draft.name).map(str::to_string),
    };
    if apply(shell, edit) {
        shell.show_panel(Panel::Attachments);
    }
}

/// Draws the dialog that changes the description of an attachment.
fn describe_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(mut draft) = shell.structure.describe.take() else { return };
    let mut done = false;
    let mut cancel = false;
    if !ui.is_dialog_open(DESCRIBE) {
        ui.open_dialog(DESCRIBE);
    }
    ui.dialog(DESCRIBE).title(tr("Attachment description")).children(|ui| {
        ui.column().w(400.0).gap(8.0).children(|ui| {
            ui.text_input(&mut draft.text).placeholder(tr("Description")).w_fill();
            ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                if ui.button(tr("Cancel")).clicked() {
                    cancel = true;
                }
                if ui.button(tr("Save")).primary().clicked() {
                    done = true;
                }
            });
        });
    });
    if ui.dialog_dismissed(DESCRIBE) {
        ui.close_dialog(DESCRIBE);
        return;
    }
    if cancel {
        ui.close_dialog(DESCRIBE);
        return;
    }
    if !done {
        shell.structure.describe = Some(draft);
        return;
    }
    ui.close_dialog(DESCRIBE);
    let text = draft.text.trim();
    let description = (!text.is_empty()).then(|| text.to_string());
    apply(shell, Edit::EditAttachmentDescription { key: draft.key, description });
}

// ---- the panels ---------------------------------------------------------------------------

/// What the Bookmarks panel was asked to do.
enum BmAction {
    /// A new bookmark.
    Add,
    /// The picked bookmark is renamed.
    Rename,
    /// The picked bookmark is deleted.
    Delete,
    /// The picked bookmark goes to the current page.
    Page,
}

/// The Bookmarks panel: the outline, and what can be done to a bookmark.
fn bookmarks_panel(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(doc) = shell.active_doc() else { return };
    let mut rows = Vec::new();
    outline_rows(&doc.info.outline, 0, &mut Vec::new(), &mut rows);
    let picked = shell.structure.picked.clone();
    let mut action: Option<BmAction> = None;
    ui.flow().w_fill().px(6.0).py(4.0).gap(2.0).children(|ui| {
        if ui.button(tr("Add")).small().ghost().clicked() {
            action = Some(BmAction::Add);
        }
        if ui.button(tr("Rename")).small().ghost().disabled(picked.is_none()).clicked() {
            action = Some(BmAction::Rename);
        }
        if ui.button(tr("Delete")).small().ghost().disabled(picked.is_none()).clicked() {
            action = Some(BmAction::Delete);
        }
        if ui.button(tr("Set page")).small().ghost().disabled(picked.is_none()).clicked() {
            action = Some(BmAction::Page);
        }
    });
    ui.separator();
    let theme = ui.theme();
    let mut go = None;
    ui.list(rows.len()).row_height(26.0).fill().show(|ui, row| {
        let row = &rows[row];
        let indent = 8.0 + 14.0 * row.depth as f32;
        let background = if picked.as_ref() == Some(&row.path) { theme.selection } else { Color::hex(0x000000).alpha(0.0) };
        let (_, response) = ui.row().w_fill().h_fill().px(6.0).pl(indent).gap(6.0).items_center().bg(background).children_with_response(|ui| {
            ui.text(row.title.clone()).truncate();
            ui.spacer();
            if let Some(page) = row.page {
                ui.text(format!("{}", page + 1)).muted().tabular_nums(true);
            }
        });
        if response.clicked() {
            shell.structure.picked = Some(row.path.clone());
            go = row.page;
        }
    });
    if rows.is_empty() {
        ui.row().w_fill().px(6.0).children(|ui| {
            ui.text(tr("This document has no bookmarks.")).muted();
        });
    }
    if let Some(page) = go {
        shell.go_to_page(page);
    }
    match action {
        Some(BmAction::Add) => open_bookmark(shell),
        Some(BmAction::Rename) => open_rename(shell),
        Some(BmAction::Delete) => {
            if let Some(path) = shell.structure.picked.clone() {
                apply(shell, Edit::DeleteBookmark { path });
            }
        }
        Some(BmAction::Page) => {
            if let Some(path) = shell.structure.picked.clone()
                && let Some(page) = current_page(shell)
            {
                apply(shell, Edit::SetBookmarkPage { path, page });
            }
        }
        None => {}
    }
}

/// Opens the dialog that renames the picked bookmark.
fn open_rename(shell: &mut Shell) {
    let Some(path) = shell.structure.picked.clone() else { return };
    let Some(doc) = shell.active_doc() else { return };
    let Some(title) = bookmark_at(&doc.info.outline, &path).map(|item| item.title.clone()) else { return };
    shell.structure.rename = Some(Rename { path, title });
}

/// An attachment of the document, as the panel lists it.
struct Att {
    /// Its name.
    name: String,
    /// Its description.
    description: String,
    /// Its size, in words.
    size: String,
    /// Its key in the document's name tree, when it has one.
    key: Option<String>,
    /// Its place in the document's list of attachments.
    index: usize,
}

/// The Attachments panel: the files of the document, and what can be done to them.
fn attachments_panel(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(doc) = shell.active_doc() else { return };
    let rows: Vec<Att> = doc
        .info
        .attachments
        .iter()
        .enumerate()
        .map(|(index, file)| Att {
            name: file.name.clone(),
            description: file.description.clone().unwrap_or_default(),
            size: file.size.or(file.declared_size).map_or_else(|| "?".to_string(), files::file_size),
            key: attachment_key(file),
            index,
        })
        .collect();
    let mut save: Option<(usize, String)> = None;
    let mut remove: Option<String> = None;
    let mut describe: Option<(String, String)> = None;
    ui.list(rows.len()).row_height(60.0).fill().show(|ui, row| {
        let row = &rows[row];
        ui.column().w_fill().px(6.0).py(4.0).gap(2.0).children(|ui| {
            ui.row().w_fill().gap(4.0).items_center().children(|ui| {
                ui.text(row.name.clone()).truncate();
                ui.spacer();
                if ui.button(tr("Save")).small().ghost().clicked() {
                    save = Some((row.index, row.name.clone()));
                }
                if ui.button(tr("Delete")).small().ghost().disabled(row.key.is_none()).clicked() {
                    remove = row.key.clone();
                }
                if ui.button(tr("Describe")).small().ghost().disabled(row.key.is_none()).clicked() {
                    describe = Some((row.key.clone().unwrap_or_default(), row.description.clone()));
                }
            });
            ui.row().w_fill().gap(6.0).items_center().children(|ui| {
                ui.text(row.description.clone()).muted().truncate();
                ui.spacer();
                ui.text(row.size.clone()).muted().tabular_nums(true);
            });
        });
    });
    if rows.is_empty() {
        ui.row().w_fill().px(6.0).children(|ui| {
            ui.text(tr("This document has no attachments.")).muted();
        });
    }
    if let Some((index, name)) = save {
        shell.structure.saving = Some(index);
        ui.show_file_dialog(files::ATTACHMENT, FileDialog::save_file().title(tr("Save the attachment")).file_name(name));
    }
    if let Some(key) = remove {
        apply(shell, Edit::DeleteAttachment { key });
    }
    if let Some((key, description)) = describe {
        shell.structure.describe = Some(Describe { key, text: description });
    }
}

/// Writes the attachment the Save dialog was for to the chosen file.
fn save_attachment(shell: &mut Shell, paths: &[PathBuf]) {
    let Some(path) = paths.first() else { return };
    let Some(index) = shell.structure.saving.take() else {
        shell.say(tr("No attachment was chosen"));
        return;
    };
    match attachment_bytes(shell, index).and_then(|bytes| files::write(path, &bytes)) {
        Ok(()) => shell.say(fill("Saved {}", &[&path.display()])),
        Err(why) => shell.say(why),
    }
}

/// The bytes of the attachment at this place in the document's list of them.
fn attachment_bytes(shell: &Shell, index: usize) -> Result<Vec<u8>, String> {
    let Some(doc) = shell.active_doc() else { return Err(tr("Open a document first").to_string()) };
    let Some(file) = doc.info.attachments.get(index) else {
        return Err(tr("The attachment is gone").to_string());
    };
    pdfcraft_render::attachment_data(&doc.bytes, doc.password.as_deref(), file)
}

// ---- the helpers --------------------------------------------------------------------------

/// The page the view shows.
fn current_page(shell: &Shell) -> Option<usize> {
    shell.active.and_then(|index| shell.tabs.get(index)).map(|tab| tab.view.page)
}

/// How many pages the active document has.
fn page_count(shell: &Shell) -> usize {
    shell.active_doc().map_or(0, |doc| doc.info.pages.len())
}

/// What is known about a page of the active document.
fn page_info(shell: &Shell, page: usize) -> Option<PageInfo> {
    shell.active_doc().and_then(|doc| doc.info.pages.get(page).cloned())
}

/// The links of a page of the active document.
fn page_links(shell: &Shell, page: usize) -> Vec<LinkItem> {
    shell.active_doc().map_or_else(Vec::new, |doc| doc.links().iter().filter(|link| link.page == page).cloned().collect())
}

/// The name of a file, for the attachment or the picture it holds.
fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| "file".to_string(), |name| name.to_string_lossy().into_owned())
}

/// The key an attachment has in the document's name tree, when it has one.
fn attachment_key(file: &Attachment) -> Option<String> {
    match &file.source {
        AttachmentSource::Document { key } => Some(key.clone()),
        AttachmentSource::Annotation { .. } => None,
    }
}

/// The outline as rows: each bookmark with its depth, its page and its place in the outline.
fn outline_rows(items: &[OutlineItem], depth: usize, path: &mut Vec<usize>, rows: &mut Vec<Row>) {
    for (index, item) in items.iter().enumerate() {
        path.push(index);
        rows.push(Row { depth, title: item.title.clone(), page: item.page, path: path.clone(), children: item.children.len() });
        outline_rows(&item.children, depth + 1, path, rows);
        path.pop();
    }
}

/// The bookmark at this path of the outline.
fn bookmark_at<'a>(items: &'a [OutlineItem], path: &[usize]) -> Option<&'a OutlineItem> {
    let (&first, rest) = path.split_first()?;
    let mut item = items.get(first)?;
    for &index in rest {
        item = item.children.get(index)?;
    }
    Some(item)
}

/// The places a new bookmark can go: the top level, and under every bookmark of the outline.
fn bookmark_places(shell: &Shell) -> Vec<Place> {
    let Some(doc) = shell.active_doc() else { return Vec::new() };
    let mut rows = Vec::new();
    outline_rows(&doc.info.outline, 0, &mut Vec::new(), &mut rows);
    let mut places = vec![Place { parent: Vec::new(), title: String::new(), depth: 0, index: doc.info.outline.len() }];
    for row in rows {
        places.push(Place { parent: row.path, title: row.title, depth: row.depth, index: row.children });
    }
    places
}

/// The styles chosen for the levels, level 1 first, up to the first level left without one.
fn chosen_levels(draft: &Styles) -> Vec<TextStyle> {
    draft.levels.iter().map_while(|level| level.and_then(|index| draft.styles.get(index)).map(|style| style.style.clone())).collect()
}

/// How a text style is named: its font, its size, how many lines are set in it and a sample.
fn style_label(style: &TextStyleUse) -> String {
    let mut label = format!("{} — {:.1} pt", style.style.font, style.style.size);
    if style.style.bold {
        label.push_str(tr(", bold"));
    }
    if style.style.italic {
        label.push_str(tr(", italic"));
    }
    label.push_str(&fill(" ({} lines)", &[&style.lines]));
    let sample: String = style.sample.chars().take(30).collect();
    if !sample.is_empty() {
        label.push_str(&fill(" — {}", &[&sample]));
    }
    label
}

/// What a link points at, as a line of text.
fn link_label(link: &LinkItem) -> String {
    match &link.action {
        LinkAction::Page { page, .. } => fill("Page {}", &[&(page + 1)]),
        LinkAction::Uri(url) => url.clone(),
        LinkAction::Other(what) => what.clone(),
    }
}

/// The dialog's values for an existing link.
fn link_draft(link: &LinkItem, info: &PageInfo) -> Link {
    let box_ = view_rect(info, link.rect);
    let (kind, page_to, url, zoom) = match &link.action {
        LinkAction::Page { page, zoom } => (Kind::Page, page + 1, String::new(), *zoom),
        LinkAction::Uri(url) => (Kind::Uri, 1, url.clone(), LinkZoom::Inherit),
        LinkAction::Other(_) => (Kind::Page, 1, String::new(), LinkZoom::Inherit),
    };
    Link {
        edit: Some(link.index),
        page: link.page,
        left: box_[0],
        top: box_[1],
        width: box_[2],
        height: box_[3],
        kind,
        page_to,
        url,
        zoom,
        style: link.style,
        border: link.style.visible,
    }
}

/// A rectangle in user space as points from the top-left of the page as shown.
fn view_rect(info: &PageInfo, rect: [f64; 4]) -> [f64; 4] {
    let a = info.user_to_view(rect[0] as f32, rect[1] as f32);
    let b = info.user_to_view(rect[2] as f32, rect[3] as f32);
    let (left, right) = (f64::from(a[0].min(b[0])), f64::from(a[0].max(b[0])));
    let (top, bottom) = (f64::from(a[1].min(b[1])), f64::from(a[1].max(b[1])));
    [left, top, right - left, bottom - top]
}

/// The box of a text in the page's display space: points from the bottom-left of the page as
/// shown, with the top of the first line at the top of the box.
fn text_rect(info: &PageInfo, left: f64, top: f64, width: f64, size: f64) -> [f64; 4] {
    let height = f64::from(info.height);
    let y = height - top;
    [left, y - size * 1.2, left + width, y]
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdfcraft_render::DestView;

    fn item(title: &str, page: Option<usize>, children: Vec<OutlineItem>) -> OutlineItem {
        OutlineItem {
            title: title.to_string(),
            page,
            view: DestView::Top,
            action: None,
            children,
            open: true,
            color: None,
            italic: false,
            bold: false,
        }
    }

    fn page(width: f32, height: f32) -> PageInfo {
        PageInfo { width, height, label: "1".to_string(), crop: [0.0, 0.0, width, height], rotation: 0 }
    }

    #[test]
    fn the_outline_is_listed_with_its_depth_and_its_place() {
        let outline = vec![item("One", Some(0), vec![item("One A", Some(1), Vec::new())]), item("Two", Some(2), Vec::new())];
        let mut rows = Vec::new();
        outline_rows(&outline, 0, &mut Vec::new(), &mut rows);
        let titles: Vec<&str> = rows.iter().map(|row| row.title.as_str()).collect();
        assert_eq!(titles, ["One", "One A", "Two"]);
        assert_eq!(rows.iter().map(|row| row.depth).collect::<Vec<usize>>(), [0, 1, 0]);
        assert_eq!(rows[1].path, [0, 0]);
        assert_eq!(rows[0].children, 1);
    }

    #[test]
    fn a_bookmark_is_found_by_its_path() {
        let outline = vec![item("One", Some(0), vec![item("One A", Some(1), Vec::new())])];
        assert_eq!(bookmark_at(&outline, &[0]).map(|item| item.title.as_str()), Some("One"));
        assert_eq!(bookmark_at(&outline, &[0, 0]).map(|item| item.title.as_str()), Some("One A"));
        assert!(bookmark_at(&outline, &[1]).is_none());
        assert!(bookmark_at(&outline, &[0, 1]).is_none());
    }

    #[test]
    fn the_levels_end_at_the_first_one_without_a_style() {
        let styles = Styles { styles: Vec::new(), levels: [Some(0), None, Some(2), None] };
        assert!(chosen_levels(&styles).is_empty());
    }

    #[test]
    fn a_link_shows_where_it_goes() {
        let style = LinkStyle::default();
        let page = LinkItem { page: 0, index: 0, obj: None, rect: [0.0; 4], action: LinkAction::Page { page: 2, zoom: LinkZoom::Inherit }, style };
        assert_eq!(link_label(&page), "Page 3");
        let uri = LinkItem { action: LinkAction::Uri("https://example.com".to_string()), ..page };
        assert_eq!(link_label(&uri), "https://example.com");
    }

    #[test]
    fn a_box_is_written_in_the_page_s_display_space() {
        let info = page(600.0, 800.0);
        // A box 100 points from the top and 200 wide, at the top of a page 800 points tall.
        let rect = text_rect(&info, 40.0, 100.0, 200.0, 12.0);
        assert_eq!(rect[0], 40.0);
        assert_eq!(rect[2], 240.0);
        assert_eq!(rect[3], 700.0, "the top of the text is 100 points below the top of the page");
        assert!(rect[1] < rect[3], "the box is below its top");
    }

    #[test]
    fn a_link_s_box_is_read_in_the_page_s_view_space() {
        let info = page(600.0, 800.0);
        // A box in user space, at the bottom-left of the page, is at the top-left as shown.
        let box_ = view_rect(&info, [0.0, 0.0, 100.0, 50.0]);
        assert_eq!(box_[0], 0.0);
        assert_eq!(box_[1], 750.0);
        assert_eq!(box_[2], 100.0);
        assert_eq!(box_[3], 50.0);
    }
}
