//! Pages: organizing them, rotating, cropping, numbering, splitting and extracting them,
//! and the documents made from other files.

use std::path::{Path, PathBuf};

use cpui::{FileDialog, Ui};
use pdfcraft_engine::{BoxSpec, Edit, FieldConflicts, LabelStyle, PageBox, SplitBy};
use pdfcraft_render::PageInfo;

use crate::app::Shell;
use crate::files;
use crate::panels::Panel;
use crate::text::{fill, tr};
use crate::tools::{apply, parse_pages, range_text, target_pages};

/// The keys the dialogs of this module are opened under.
const ORGANIZE_KEY: &str = "organize.pages";
const ROTATE_KEY: &str = "organize.rotate";
const BOXES_KEY: &str = "organize.boxes";
const NUMBER_KEY: &str = "organize.number";
const SPLIT_KEY: &str = "organize.split";
const PROPERTIES_KEY: &str = "organize.properties";
/// The keys the file dialogs this module opens itself are opened under.
const MULTIPLE_KEY: &str = "create-multiple";
const SEPARATE_KEY: &str = "create-multiple-separate";

/// The files a document can be made from: what the engine turns into a PDF.
const SOURCES: &[&str] = &[
    "pdf", "docx", "doc", "xlsx", "xls", "pptx", "ppt", "odt", "ods", "odp", "rtf", "txt", "md", "png", "jpg", "jpeg", "tif", "tiff", "bmp", "webp",
    "gif",
];

/// The pages copied or cut, waiting to be pasted.
#[derive(Clone, Debug)]
pub struct Clipboard {
    /// The pages (0-based) the clipboard holds.
    pub pages: Vec<usize>,
    /// Whether the pages were cut: pasting then moves them instead of copying them.
    pub cut: bool,
}

/// Which pages a command works on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    /// The pages picked in the Pages panel, or the current page.
    Picked,
    /// The current page.
    Current,
    /// Every page of the document.
    All,
    /// The pages a range names.
    Range,
}

/// The scopes the choice row offers.
const SCOPES: [(Scope, &str); 4] =
    [(Scope::Picked, "Picked pages"), (Scope::Current, "Current page"), (Scope::All, "All pages"), (Scope::Range, "A range")];

/// The rotations the dialog offers, in degrees clockwise.
const DEGREES: [(i64, &str); 3] = [(90, "90\u{b0} clockwise"), (270, "90\u{b0} counterclockwise"), (180, "180\u{b0}")];

/// The rotations a page can be put at.
const ROTATIONS: [(u16, &str); 4] = [(0, "0\u{b0}"), (90, "90\u{b0}"), (180, "180\u{b0}"), (270, "270\u{b0}")];

/// The label styles the number pages dialog offers.
const STYLES: [(LabelStyle, &str); 6] = [
    (LabelStyle::Decimal, "1, 2, 3"),
    (LabelStyle::LowerRoman, "i, ii, iii"),
    (LabelStyle::UpperRoman, "I, II, III"),
    (LabelStyle::LowerAlpha, "a, b, c"),
    (LabelStyle::UpperAlpha, "A, B, C"),
    (LabelStyle::None, "Prefix only"),
];

/// The boxes the page boxes dialog offers.
const BOXES: [(PageBox, &str); 5] =
    [(PageBox::Crop, "Crop"), (PageBox::Trim, "Trim"), (PageBox::Bleed, "Bleed"), (PageBox::Art, "Art"), (PageBox::Media, "Media")];

/// The margins of a page box, in the order the dialog shows them.
const MARGINS: [&str; 4] = ["Left", "Bottom", "Right", "Top"];

/// Which of this module's dialogs is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Open {
    Organize,
    Rotate,
    Boxes,
    Number,
    Split,
    Properties,
}

/// The rotate dialog's options.
#[derive(Clone, Debug)]
struct Rotate {
    scope: Scope,
    range: String,
    degrees: i64,
}

impl Default for Rotate {
    fn default() -> Rotate {
        Rotate { scope: Scope::Picked, range: String::new(), degrees: 90 }
    }
}

/// The page boxes dialog's options.
#[derive(Clone, Debug)]
struct Boxes {
    /// The box the dialog sets.
    which: PageBox,
    /// Whether only the crop box may be chosen (the Crop pages command).
    only_crop: bool,
    /// Whether the box goes back to its default.
    reset: bool,
    /// The margins from the media box: left, bottom, right, top.
    margins: [f64; 4],
    scope: Scope,
    range: String,
}

impl Default for Boxes {
    fn default() -> Boxes {
        Boxes { which: PageBox::Crop, only_crop: false, reset: false, margins: [0.0; 4], scope: Scope::Picked, range: String::new() }
    }
}

/// The number pages dialog's options.
#[derive(Clone, Debug)]
struct Number {
    /// The first page of the range (1-based).
    from: usize,
    /// The last page of the range (1-based).
    to: usize,
    style: LabelStyle,
    prefix: String,
    /// The number of the first page of the range.
    first: u32,
    /// Whether the dialog numbers the pages with a Bates prefix.
    bates: bool,
}

impl Default for Number {
    fn default() -> Number {
        Number { from: 1, to: 1, style: LabelStyle::Decimal, prefix: String::new(), first: 1, bates: false }
    }
}

/// The split dialog's options.
#[derive(Clone, Debug, Default)]
struct Split {
    /// Whether the document is split before each picked page instead of every `every` pages.
    by_selection: bool,
    /// How many pages each file holds.
    every: usize,
}

/// What this module remembers between frames: its dialogs and their options.
#[derive(Default)]
pub struct State {
    /// The pages copied or cut, waiting to be pasted.
    pub clipboard: Option<Clipboard>,
    /// Which of this module's dialogs is open.
    open: Option<Open>,
    /// The rotate dialog's options.
    rotate: Rotate,
    /// The page boxes dialog's options.
    boxes: Boxes,
    /// The number pages dialog's options.
    number: Number,
    /// The split dialog's options.
    split: Split,
}

/// What the buttons of a dialog of this module asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    /// Nothing yet: the dialog stays open.
    Keep,
    /// The dialog closes without doing anything.
    Cancel,
    /// The dialog's answer is to be applied.
    Apply,
}

/// Runs the command `id` when it is one of this module's; returns whether it was.
pub fn run(shell: &mut Shell, id: &str, ui: &mut Ui<'_>) -> bool {
    match id {
        "page.organize" => open(shell, ui, Open::Organize),
        "page.rotate_dialog" => open(shell, ui, Open::Rotate),
        "page.crop" => {
            shell.organize.boxes.which = PageBox::Crop;
            shell.organize.boxes.only_crop = true;
            open(shell, ui, Open::Boxes)
        }
        "page.boxes" => {
            shell.organize.boxes.only_crop = false;
            open(shell, ui, Open::Boxes)
        }
        "page.number" => {
            shell.organize.number.bates = false;
            open(shell, ui, Open::Number)
        }
        "edit.bates" => {
            shell.organize.number.bates = true;
            open(shell, ui, Open::Number)
        }
        "page.split" => open(shell, ui, Open::Split),
        "page.properties" => open(shell, ui, Open::Properties),
        "page.copy" => copy(shell, false),
        "page.cut" => copy(shell, true),
        "page.paste" => paste(shell),
        "page.rotate" => rotate(shell, 90),
        "page.rotate_ccw" => rotate(shell, -90),
        "page.delete" => {
            let pages = target_pages(shell);
            apply(shell, Edit::DeletePages { pages });
            true
        }
        "page.duplicate" => {
            let pages = target_pages(shell);
            apply(shell, Edit::DuplicatePages { pages, at: None });
            true
        }
        "page.reverse" => {
            let pages = target_pages(shell);
            apply(shell, Edit::ReversePages { pages });
            true
        }
        "page.insert_blank" => insert_blank(shell),
        "page.insert" => {
            files::ask_pdf(ui, files::INSERT, tr("Insert pages from file"));
            true
        }
        "page.replace" => {
            files::ask_pdf(ui, files::REPLACE, tr("Replace pages"));
            true
        }
        "page.extract" => extract(shell),
        "page.combine" => {
            ui.show_file_dialog(
                files::COMBINE,
                FileDialog::open_files().title(tr("Combine files")).filter(tr("Documents"), SOURCES).filter(tr("All files"), &["*"]),
            );
            true
        }
        "create.file" => {
            ui.show_file_dialog(
                files::CREATE_FILE,
                FileDialog::open_file().title(tr("Create PDF from file")).filter(tr("Documents"), SOURCES).filter(tr("All files"), &["*"]),
            );
            true
        }
        "create.images" => {
            files::ask_images(ui);
            true
        }
        "create.multiple" => {
            ui.show_file_dialog(
                MULTIPLE_KEY,
                FileDialog::open_files().title(tr("Create PDF from multiple files")).filter(tr("Documents"), SOURCES).filter(tr("All files"), &["*"]),
            );
            true
        }
        "create.multiple_separate" => {
            ui.show_file_dialog(
                SEPARATE_KEY,
                FileDialog::open_files().title(tr("Create separate PDFs")).filter(tr("Documents"), SOURCES).filter(tr("All files"), &["*"]),
            );
            true
        }
        _ => false,
    }
}

/// Whether one of this module's dialogs is open. The page view leaves the pointer alone
/// while one is, so a click meant for the dialog does not reach the pages behind it.
pub fn dialog_open(shell: &Shell) -> bool {
    shell.organize.open.is_some()
}

/// Draws the module's dialog, when one is open.
pub fn dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    match shell.organize.open {
        Some(Open::Organize) => organize_dialog(shell, ui),
        Some(Open::Rotate) => rotate_dialog(shell, ui),
        Some(Open::Boxes) => boxes_dialog(shell, ui),
        Some(Open::Number) => number_dialog(shell, ui),
        Some(Open::Split) => split_dialog(shell, ui),
        Some(Open::Properties) => properties_dialog(shell, ui),
        None => {}
    }
    multiple(shell, ui);
}

/// Draws the side panel `panel` when it is one of this module's; returns whether it drew it.
pub fn panel(_shell: &mut Shell, _ui: &mut Ui<'_>, _panel: Panel) -> bool {
    false
}

/// Acts on the file a dialog of this module returned; returns whether the dialog was its own.
pub fn file_result(shell: &mut Shell, key: &str, paths: &[PathBuf]) -> bool {
    match key {
        files::INSERT => {
            insert(shell, paths);
            true
        }
        files::REPLACE => {
            replace(shell, paths);
            true
        }
        files::COMBINE => {
            combine(shell, paths);
            true
        }
        files::CREATE_FILE => {
            create_file(shell, paths);
            true
        }
        files::CREATE_IMAGES => {
            create_images(shell, paths);
            true
        }
        _ => false,
    }
}

/// Acts on a click on a page that was not a drag (the point is in the page's view space);
/// returns whether it did something.
pub fn clicked(_shell: &mut Shell, _page: usize, _x: f32, _y: f32) -> bool {
    false
}

// ---- the commands ---------------------------------------------------------------------------

/// Opens one of this module's dialogs, with its options seeded from the document.
fn open(shell: &mut Shell, ui: &mut Ui<'_>, which: Open) -> bool {
    if let Some(previous) = shell.organize.open {
        ui.close_dialog(dialog_key(previous));
    }
    let range = range_text(&target_pages(shell));
    match which {
        Open::Rotate => {
            shell.organize.rotate.scope = Scope::Picked;
            shell.organize.rotate.range = range;
            shell.organize.rotate.degrees = 90;
        }
        Open::Boxes => {
            shell.organize.boxes.scope = Scope::Picked;
            shell.organize.boxes.range = range;
            shell.organize.boxes.reset = false;
            shell.organize.boxes.margins = [0.0; 4];
        }
        Open::Number => {
            let count = page_count(shell);
            shell.organize.number.from = 1;
            shell.organize.number.to = count.max(1);
            shell.organize.number.style = LabelStyle::Decimal;
            shell.organize.number.prefix.clear();
            shell.organize.number.first = 1;
        }
        Open::Split => {
            shell.organize.split.by_selection = false;
            shell.organize.split.every = 1;
        }
        Open::Organize | Open::Properties => {}
    }
    shell.organize.open = Some(which);
    true
}

/// Copies or cuts the pages a command works on.
fn copy(shell: &mut Shell, cut: bool) -> bool {
    let pages = target_pages(shell);
    if pages.is_empty() {
        shell.say(tr("There is no page to copy"));
        return true;
    }
    let count = pages.len();
    shell.organize.clipboard = Some(Clipboard { pages, cut });
    shell.say(if cut { fill("Cut {} pages", &[&count]) } else { fill("Copied {} pages", &[&count]) });
    true
}

/// Pastes the pages of the clipboard after the current page.
fn paste(shell: &mut Shell) -> bool {
    let Some(clip) = shell.organize.clipboard.clone() else {
        shell.say(tr("There are no pages to paste"));
        return true;
    };
    let Some(current) = current_page(shell) else {
        shell.say(tr("Open a document first"));
        return true;
    };
    let count = page_count(shell);
    let pages: Vec<usize> = clip.pages.iter().copied().filter(|page| *page < count).collect();
    if pages.is_empty() {
        shell.say(tr("The pages of the clipboard are not in this document"));
        return true;
    }
    let done = if clip.cut {
        apply(shell, Edit::MovePages { pages: pages.clone(), to: paste_position(&pages, current) })
    } else {
        apply(shell, Edit::DuplicatePages { pages, at: Some(current + 1) })
    };
    if done {
        if clip.cut {
            shell.organize.clipboard = None;
        }
        shell.say(tr("Pasted the pages"));
    }
    true
}

/// Rotates the pages a command works on.
fn rotate(shell: &mut Shell, degrees: i64) -> bool {
    let pages = target_pages(shell);
    if pages.is_empty() {
        shell.say(tr("There is no page to rotate"));
        return true;
    }
    apply(shell, Edit::RotatePages { pages, degrees });
    true
}

/// Inserts a blank page after the current one, the size of that page.
fn insert_blank(shell: &mut Shell) -> bool {
    let Some(page) = current_page(shell) else {
        shell.say(tr("Open a document first"));
        return true;
    };
    let info = shell.active_doc().and_then(|doc| doc.info.pages.get(page)).cloned();
    let Some(info) = info else {
        shell.say(tr("There is no page to copy the size of"));
        return true;
    };
    let width = f64::from(info.crop[2] - info.crop[0]);
    let height = f64::from(info.crop[3] - info.crop[1]);
    apply(shell, Edit::InsertBlankPage { at: page + 1, width, height });
    true
}

/// Extracts the pages a command works on into a new document.
fn extract(shell: &mut Shell) -> bool {
    let Some(id) = shell.active_id() else {
        shell.say(tr("Open a document first"));
        return true;
    };
    let pages = target_pages(shell);
    if pages.is_empty() {
        shell.say(tr("There is no page to extract"));
        return true;
    }
    let name = derived_name(&document_name(shell), &format!("pages {}", range_text(&pages)));
    match shell.session.extract(id, &pages) {
        Ok(bytes) => {
            shell.open_bytes(name, bytes);
            shell.say(tr("Extracted the pages"));
        }
        Err(why) => shell.say(why.to_string()),
    }
    true
}

// ---- the files -------------------------------------------------------------------------------

/// Inserts the pages of a file after the current page.
fn insert(shell: &mut Shell, paths: &[PathBuf]) {
    let Some(path) = paths.first() else { return };
    let Some(id) = shell.active_id() else {
        shell.say(tr("Open a document first"));
        return;
    };
    let bytes = match files::read(path) {
        Ok(bytes) => bytes,
        Err(why) => {
            shell.say(why);
            return;
        }
    };
    let name = file_name(path);
    let source = match shell.session.insert_source(id, &name, &bytes) {
        Ok((_, pdf)) => pdf,
        Err(why) => {
            shell.say(why.to_string());
            return;
        }
    };
    let count = page_count(shell);
    let at = current_page(shell).map_or(count, |page| page + 1).min(count);
    apply(shell, Edit::InsertPagesFrom { name, bytes: source, pages: None, at, field_conflicts: FieldConflicts::Rename });
}

/// Replaces the pages a command works on with the pages of a file.
fn replace(shell: &mut Shell, paths: &[PathBuf]) {
    let Some(path) = paths.first() else { return };
    let Some(id) = shell.active_id() else {
        shell.say(tr("Open a document first"));
        return;
    };
    let bytes = match files::read(path) {
        Ok(bytes) => bytes,
        Err(why) => {
            shell.say(why);
            return;
        }
    };
    let name = file_name(path);
    let available = match shell.session.replace_source(id, &name, &bytes) {
        Ok(count) => count,
        Err(why) => {
            shell.say(why.to_string());
            return;
        }
    };
    let pages = target_pages(shell);
    if pages.is_empty() {
        shell.say(tr("There is no page to replace"));
        return;
    }
    if available < pages.len() {
        shell.say(fill("The file has {} pages; {} are needed", &[&available, &pages.len()]));
        return;
    }
    let src_pages: Vec<usize> = (0..pages.len()).collect();
    apply(shell, Edit::ReplacePages { pages, name, bytes, src_pages });
}

/// Combines files into a new document.
fn combine(shell: &mut Shell, paths: &[PathBuf]) {
    let mut sources = Vec::new();
    for path in paths {
        match files::read(path) {
            Ok(bytes) => sources.push((file_name(path), bytes)),
            Err(why) => {
                shell.say(why);
                return;
            }
        }
    }
    if sources.is_empty() {
        shell.say(tr("No file was chosen"));
        return;
    }
    match shell.session.combine(&sources) {
        Ok(bytes) => {
            shell.open_bytes("Combined.pdf".to_string(), bytes);
            shell.say(tr("Combined the files"));
        }
        Err(why) => shell.say(why.to_string()),
    }
}

/// Creates a document from a file.
fn create_file(shell: &mut Shell, paths: &[PathBuf]) {
    let Some(path) = paths.first() else { return };
    let bytes = match files::read(path) {
        Ok(bytes) => bytes,
        Err(why) => {
            shell.say(why);
            return;
        }
    };
    let name = file_name(path);
    match shell.session.convert_to_pdf(&name, &bytes) {
        Ok((_, pdf)) => {
            shell.open_bytes(files::suggested_name(&name), pdf);
            shell.say(tr("Created the document"));
        }
        Err(why) => shell.say(why.to_string()),
    }
}

/// Creates a document with one page per image.
fn create_images(shell: &mut Shell, paths: &[PathBuf]) {
    let mut images = Vec::new();
    for path in paths {
        match files::read(path) {
            Ok(bytes) => images.push((file_name(path), bytes.as_ref().clone())),
            Err(why) => {
                shell.say(why);
                return;
            }
        }
    }
    if images.is_empty() {
        shell.say(tr("No image was chosen"));
        return;
    }
    match shell.session.create_from_images(&images) {
        Ok(bytes) => {
            shell.open_bytes("Images.pdf".to_string(), bytes);
            shell.say(tr("Created the document"));
        }
        Err(why) => shell.say(why.to_string()),
    }
}

/// Creates one document from several files, or one document per file.
fn create_multiple(shell: &mut Shell, paths: &[PathBuf], separate: bool) {
    if separate {
        for path in paths {
            let bytes = match files::read(path) {
                Ok(bytes) => bytes,
                Err(why) => {
                    shell.say(why);
                    return;
                }
            };
            let name = file_name(path);
            match shell.session.convert_to_pdf(&name, &bytes) {
                Ok((_, pdf)) => {
                    shell.open_bytes(files::suggested_name(&name), pdf);
                }
                Err(why) => {
                    shell.say(why.to_string());
                    return;
                }
            }
        }
        shell.say(fill("Created {} documents", &[&paths.len()]));
        return;
    }
    let mut sources = Vec::new();
    for path in paths {
        let bytes = match files::read(path) {
            Ok(bytes) => bytes,
            Err(why) => {
                shell.say(why);
                return;
            }
        };
        let name = file_name(path);
        match shell.session.as_pdf(&name, &bytes) {
            Ok(pdf) => sources.push((name, pdf)),
            Err(why) => {
                shell.say(why.to_string());
                return;
            }
        }
    }
    match shell.session.combine(&sources) {
        Ok(bytes) => {
            shell.open_bytes("Combined.pdf".to_string(), bytes);
            shell.say(tr("Created the document"));
        }
        Err(why) => shell.say(why.to_string()),
    }
}

/// The files the dialogs this module opened itself returned.
fn multiple(shell: &mut Shell, ui: &mut Ui<'_>) {
    if let Some(paths) = files::chosen(ui, MULTIPLE_KEY) {
        create_multiple(shell, &paths, false);
    }
    if let Some(paths) = files::chosen(ui, SEPARATE_KEY) {
        create_multiple(shell, &paths, true);
    }
}

// ---- the dialogs -----------------------------------------------------------------------------

/// The Organize pages dialog: every page of the document, and what can be done to it.
fn organize_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !ui.is_dialog_open(ORGANIZE_KEY) {
        ui.open_dialog(ORGANIZE_KEY);
    }
    let labels: Vec<String> = match shell.active_doc() {
        Some(doc) => doc.info.pages.iter().map(|info| info.label.clone()).collect(),
        None => Vec::new(),
    };
    let count = labels.len();
    if count == 0 {
        close(shell, ui, ORGANIZE_KEY);
        return;
    }
    let mut action: Option<Organize> = None;
    let mut done = false;
    ui.dialog(ORGANIZE_KEY).title(tr("Organize pages")).children(|ui| {
        ui.column().w(460.0).gap(8.0).children(|ui| {
            ui.row().w_fill().gap(6.0).children(|ui| {
                if ui.button(tr("Reverse all")).small().clicked() {
                    action = Some(Organize::Reverse);
                }
            });
            ui.list(count).row_height(28.0).h(360.0).show(|ui, row| {
                ui.row().w_fill().h_fill().gap(4.0).items_center().children(|ui| {
                    ui.text(format!("{}", row + 1)).w(36.0).tabular_nums(true);
                    ui.text(labels[row].clone()).muted().truncate();
                    ui.spacer();
                    organize_buttons(ui, row, count, &mut action);
                });
            });
            ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                if ui.button(tr("Close")).clicked() {
                    done = true;
                }
            });
        });
    });
    if done {
        close(shell, ui, ORGANIZE_KEY);
        return;
    }
    if ui.dialog_dismissed(ORGANIZE_KEY) {
        close(shell, ui, ORGANIZE_KEY);
        return;
    }
    if let Some(action) = action {
        organize_action(shell, action);
    }
}

/// The buttons of a page of the Organize pages dialog.
fn organize_buttons(ui: &mut Ui<'_>, row: usize, count: usize, action: &mut Option<Organize>) {
    if ui.button("\u{21ba}").small().ghost().tooltip(tr("Rotate left")).clicked() {
        *action = Some(Organize::RotateLeft(row));
    }
    if ui.button("\u{21bb}").small().ghost().tooltip(tr("Rotate right")).clicked() {
        *action = Some(Organize::RotateRight(row));
    }
    if ui.button("\u{29c9}").small().ghost().tooltip(tr("Duplicate")).clicked() {
        *action = Some(Organize::Duplicate(row));
    }
    if ui.button("\u{2191}").small().ghost().tooltip(tr("Move up")).disabled(row == 0).clicked() {
        *action = Some(Organize::Up(row));
    }
    if ui.button("\u{2193}").small().ghost().tooltip(tr("Move down")).disabled(row + 1 == count).clicked() {
        *action = Some(Organize::Down(row));
    }
    if ui.button("\u{2715}").small().ghost().tooltip(tr("Delete")).clicked() {
        *action = Some(Organize::Delete(row));
    }
}

/// What the Organize pages dialog asked for.
#[derive(Clone, Copy)]
enum Organize {
    RotateLeft(usize),
    RotateRight(usize),
    Duplicate(usize),
    Up(usize),
    Down(usize),
    Delete(usize),
    Reverse,
}

/// Does what the Organize pages dialog asked for.
fn organize_action(shell: &mut Shell, action: Organize) {
    match action {
        Organize::RotateLeft(page) => {
            apply(shell, Edit::RotatePages { pages: vec![page], degrees: -90 });
        }
        Organize::RotateRight(page) => {
            apply(shell, Edit::RotatePages { pages: vec![page], degrees: 90 });
        }
        Organize::Duplicate(page) => {
            apply(shell, Edit::DuplicatePages { pages: vec![page], at: Some(page + 1) });
        }
        Organize::Up(page) => {
            apply(shell, Edit::MovePages { pages: vec![page], to: page.saturating_sub(1) });
        }
        Organize::Down(page) => {
            apply(shell, Edit::MovePages { pages: vec![page], to: page + 1 });
        }
        Organize::Delete(page) => {
            apply(shell, Edit::DeletePages { pages: vec![page] });
        }
        Organize::Reverse => {
            let count = page_count(shell);
            apply(shell, Edit::ReversePages { pages: (0..count).collect() });
        }
    }
}

/// The Rotate pages dialog: which pages, and how far they turn.
fn rotate_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !ui.is_dialog_open(ROTATE_KEY) {
        ui.open_dialog(ROTATE_KEY);
    }
    let mut answer = Answer::Keep;
    ui.dialog(ROTATE_KEY).title(tr("Rotate pages")).children(|ui| {
        answer = rotate_body(ui, &mut shell.organize.rotate);
    });
    if ui.dialog_dismissed(ROTATE_KEY) {
        close(shell, ui, ROTATE_KEY);
        return;
    }
    match answer {
        Answer::Keep => {}
        Answer::Cancel => close(shell, ui, ROTATE_KEY),
        Answer::Apply => {
            close(shell, ui, ROTATE_KEY);
            apply_rotate(shell);
        }
    }
}

/// The body of the Rotate pages dialog.
fn rotate_body(ui: &mut Ui<'_>, draft: &mut Rotate) -> Answer {
    let mut scope = draft.scope;
    let mut range = draft.range.clone();
    let mut degrees = draft.degrees;
    let mut answer = Answer::Keep;
    ui.column().w(360.0).gap(8.0).children(|ui| {
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Pages")).muted().w(72.0);
            let options: [(Scope, &'static str); 4] = SCOPES.map(|(value, label)| (value, tr(label)));
            ui.select(&mut scope, &options).w_fill();
        });
        if scope == Scope::Range {
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text(tr("Range")).muted().w(72.0);
                ui.text_input(&mut range).placeholder(tr("1-3, 5")).w_fill();
            });
        }
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Rotation")).muted().w(72.0);
            let options: [(i64, &'static str); 3] = DEGREES.map(|(value, label)| (value, tr(label)));
            ui.select(&mut degrees, &options).w_fill();
        });
        ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
            if ui.button(tr("Cancel")).clicked() {
                answer = Answer::Cancel;
            }
            if ui.button(tr("Rotate")).primary().clicked() {
                answer = Answer::Apply;
            }
        });
    });
    draft.scope = scope;
    draft.range = range;
    draft.degrees = degrees;
    answer
}

/// Rotates the pages the dialog names.
fn apply_rotate(shell: &mut Shell) {
    let (scope, range, degrees) = {
        let draft = &shell.organize.rotate;
        (draft.scope, draft.range.clone(), draft.degrees)
    };
    let Some(pages) = chosen_pages(shell, scope, &range) else {
        shell.say(tr("The range is not a range of this document's pages"));
        return;
    };
    if pages.is_empty() {
        shell.say(tr("There is no page to rotate"));
        return;
    }
    apply(shell, Edit::RotatePages { pages, degrees });
}

/// The Set page boxes dialog: the box, its margins and the pages it is set on.
fn boxes_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !ui.is_dialog_open(BOXES_KEY) {
        ui.open_dialog(BOXES_KEY);
    }
    let mut answer = Answer::Keep;
    ui.dialog(BOXES_KEY).title(tr("Set page boxes")).children(|ui| {
        answer = boxes_body(ui, &mut shell.organize.boxes);
    });
    if ui.dialog_dismissed(BOXES_KEY) {
        close(shell, ui, BOXES_KEY);
        return;
    }
    match answer {
        Answer::Keep => {}
        Answer::Cancel => close(shell, ui, BOXES_KEY),
        Answer::Apply => {
            close(shell, ui, BOXES_KEY);
            apply_boxes(shell);
        }
    }
}

/// The body of the Set page boxes dialog.
fn boxes_body(ui: &mut Ui<'_>, draft: &mut Boxes) -> Answer {
    let only_crop = draft.only_crop;
    let mut which = draft.which;
    let mut reset = draft.reset;
    let mut margins = draft.margins;
    let mut scope = draft.scope;
    let mut range = draft.range.clone();
    let mut answer = Answer::Keep;
    ui.column().w(360.0).gap(8.0).children(|ui| {
        if !only_crop {
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text(tr("Box")).muted().w(72.0);
                let options: [(PageBox, &'static str); 5] = BOXES.map(|(value, label)| (value, tr(label)));
                ui.select(&mut which, &options).w_fill();
            });
        }
        for (index, name) in MARGINS.iter().enumerate() {
            let mut value = margins[index];
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text(tr(name)).muted().w(72.0);
                ui.number_input(&mut value, 0.0..=5000.0).decimals(2).w(120.0);
            });
            margins[index] = value;
        }
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.checkbox(&mut reset, tr("Reset the box to its default")).disabled(which == PageBox::Media);
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Pages")).muted().w(72.0);
            let options: [(Scope, &'static str); 4] = SCOPES.map(|(value, label)| (value, tr(label)));
            ui.select(&mut scope, &options).w_fill();
        });
        if scope == Scope::Range {
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text(tr("Range")).muted().w(72.0);
                ui.text_input(&mut range).placeholder(tr("1-3, 5")).w_fill();
            });
        }
        ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
            if ui.button(tr("Cancel")).clicked() {
                answer = Answer::Cancel;
            }
            if ui.button(tr("Apply")).primary().clicked() {
                answer = Answer::Apply;
            }
        });
    });
    draft.which = which;
    draft.reset = reset;
    draft.margins = margins;
    draft.scope = scope;
    draft.range = range;
    answer
}

/// Sets the box the dialog names on the pages it names.
fn apply_boxes(shell: &mut Shell) {
    let (which, reset, margins, scope, range) = {
        let draft = &shell.organize.boxes;
        (draft.which, draft.reset, draft.margins, draft.scope, draft.range.clone())
    };
    let Some(pages) = chosen_pages(shell, scope, &range) else {
        shell.say(tr("The range is not a range of this document's pages"));
        return;
    };
    if pages.is_empty() {
        shell.say(tr("There is no page to change"));
        return;
    }
    if reset {
        if which == PageBox::Media {
            shell.say(tr("The media box cannot be removed"));
            return;
        }
        apply(shell, Edit::SetPageBox { pages, which, spec: BoxSpec::Remove });
        return;
    }
    apply(shell, Edit::SetPageBox { pages, which, spec: BoxSpec::Margins(margins) });
}

/// The Number pages dialog: the range of pages, their style and their first number.
fn number_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !ui.is_dialog_open(NUMBER_KEY) {
        ui.open_dialog(NUMBER_KEY);
    }
    let count = page_count(shell).max(1);
    let bates = shell.organize.number.bates;
    let mut answer = Answer::Keep;
    ui.dialog(NUMBER_KEY).title(tr("Number pages")).children(|ui| {
        answer = number_body(ui, &mut shell.organize.number, count, bates);
    });
    if ui.dialog_dismissed(NUMBER_KEY) {
        close(shell, ui, NUMBER_KEY);
        return;
    }
    match answer {
        Answer::Keep => {}
        Answer::Cancel => close(shell, ui, NUMBER_KEY),
        Answer::Apply => {
            close(shell, ui, NUMBER_KEY);
            apply_number(shell);
        }
    }
}

/// The width of that dialog's label column: its French labels are longer than the English keys.
const NUMBER_LABEL: f32 = 92.0;

/// The body of the Number pages dialog.
fn number_body(ui: &mut Ui<'_>, draft: &mut Number, count: usize, bates: bool) -> Answer {
    let mut from = draft.from;
    let mut to = draft.to;
    let mut style = draft.style;
    let mut prefix = draft.prefix.clone();
    let mut first = draft.first;
    let mut answer = Answer::Keep;
    ui.column().w(380.0).gap(8.0).children(|ui| {
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("From")).muted().w(NUMBER_LABEL);
            ui.number_input(&mut from, 1..=count).w(90.0);
            ui.text(tr("to")).muted();
            ui.number_input(&mut to, 1..=count).w(90.0);
        });
        if !bates {
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text(tr("Style")).muted().w(NUMBER_LABEL);
                let options: [(LabelStyle, &'static str); 6] = STYLES.map(|(value, label)| (value, tr(label)));
                ui.select(&mut style, &options).w_fill();
            });
        }
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Prefix")).muted().w(NUMBER_LABEL);
            ui.text_input(&mut prefix).w_fill();
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Start at")).muted().w(NUMBER_LABEL);
            ui.number_input(&mut first, 1..=99999).w(90.0);
        });
        ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
            if ui.button(tr("Cancel")).clicked() {
                answer = Answer::Cancel;
            }
            if ui.button(tr("Apply")).primary().clicked() {
                answer = Answer::Apply;
            }
        });
    });
    draft.from = from;
    draft.to = to;
    draft.style = style;
    draft.prefix = prefix;
    draft.first = first;
    answer
}

/// Labels the pages the dialog names.
fn apply_number(shell: &mut Shell) {
    let (from, to, style, prefix, first) = {
        let draft = &shell.organize.number;
        (draft.from, draft.to, draft.style, draft.prefix.clone(), draft.first)
    };
    let count = page_count(shell);
    if from == 0 || to == 0 || from > to || to > count {
        shell.say(tr("The pages of the range are not in this document"));
        return;
    }
    apply(shell, Edit::NumberPages { from: from - 1, to: to - 1, style, prefix, first });
}

/// The Split document dialog: how the document is cut into files.
fn split_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !ui.is_dialog_open(SPLIT_KEY) {
        ui.open_dialog(SPLIT_KEY);
    }
    let mut answer = Answer::Keep;
    ui.dialog(SPLIT_KEY).title(tr("Split document")).children(|ui| {
        answer = split_body(ui, &mut shell.organize.split);
    });
    if ui.dialog_dismissed(SPLIT_KEY) {
        close(shell, ui, SPLIT_KEY);
        return;
    }
    match answer {
        Answer::Keep => {}
        Answer::Cancel => close(shell, ui, SPLIT_KEY),
        Answer::Apply => {
            close(shell, ui, SPLIT_KEY);
            apply_split(shell);
        }
    }
}

/// The body of the Split document dialog.
fn split_body(ui: &mut Ui<'_>, draft: &mut Split) -> Answer {
    let mut by_selection = draft.by_selection;
    let mut every = draft.every.max(1);
    let mut answer = Answer::Keep;
    ui.column().w(360.0).gap(8.0).children(|ui| {
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Every")).muted().w(72.0);
            ui.number_input(&mut every, 1..=1000).w(90.0);
            ui.text(tr("pages")).muted();
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.checkbox(&mut by_selection, tr("Before each picked page"));
        });
        ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
            if ui.button(tr("Cancel")).clicked() {
                answer = Answer::Cancel;
            }
            if ui.button(tr("Split")).primary().clicked() {
                answer = Answer::Apply;
            }
        });
    });
    draft.by_selection = by_selection;
    draft.every = every;
    answer
}

/// Splits the document the way the dialog names.
fn apply_split(shell: &mut Shell) {
    let (by_selection, every) = {
        let draft = &shell.organize.split;
        (draft.by_selection, draft.every.max(1))
    };
    let by = if by_selection {
        let cuts = picked_pages(shell);
        if cuts.is_empty() {
            shell.say(tr("Pick the pages the document is split before"));
            return;
        }
        SplitBy::Before(cuts)
    } else {
        SplitBy::PageCount(every)
    };
    let Some(id) = shell.active_id() else {
        shell.say(tr("Open a document first"));
        return;
    };
    match shell.session.split(id, &by) {
        Ok(parts) => {
            let count = parts.len();
            let document = document_name(shell);
            for (first, last, bytes) in parts {
                let name = derived_name(&document, &format!("pages {first}-{last}"));
                shell.open_bytes(name, bytes);
            }
            shell.say(fill("Split the document into {} files", &[&count]));
        }
        Err(why) => shell.say(why.to_string()),
    }
}

/// The Page properties dialog: what the current page is, and its rotation.
fn properties_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !ui.is_dialog_open(PROPERTIES_KEY) {
        ui.open_dialog(PROPERTIES_KEY);
    }
    let Some(page) = current_page(shell) else {
        close(shell, ui, PROPERTIES_KEY);
        return;
    };
    let info = shell.active_doc().and_then(|doc| doc.info.pages.get(page)).cloned();
    let Some(info) = info else {
        close(shell, ui, PROPERTIES_KEY);
        return;
    };
    let mut rotation = info.rotation;
    let mut answer = Answer::Keep;
    ui.dialog(PROPERTIES_KEY).title(tr("Page properties")).children(|ui| {
        answer = properties_body(ui, &info, &mut rotation);
    });
    if ui.dialog_dismissed(PROPERTIES_KEY) {
        close(shell, ui, PROPERTIES_KEY);
        return;
    }
    match answer {
        Answer::Keep => {}
        Answer::Cancel => close(shell, ui, PROPERTIES_KEY),
        Answer::Apply => {
            close(shell, ui, PROPERTIES_KEY);
            let degrees = rotation_delta(info.rotation, rotation);
            if degrees != 0 {
                apply(shell, Edit::RotatePages { pages: vec![page], degrees });
            }
        }
    }
}

/// The body of the Page properties dialog.
fn properties_body(ui: &mut Ui<'_>, info: &PageInfo, rotation: &mut u16) -> Answer {
    let mut chosen = *rotation;
    let mut answer = Answer::Keep;
    ui.column().w(360.0).gap(8.0).children(|ui| {
        let width = format!("{:.0}", info.width);
        let height = format!("{:.0}", info.height);
        let crop: Vec<String> = info.crop.iter().map(|value| format!("{value:.0}")).collect();
        ui.text(fill("Page: {}", &[&info.label])).muted();
        ui.text(fill("Size: {} \u{d7} {} points", &[&width, &height]));
        ui.text(fill("Crop box: {}, {}, {}, {}", &[&crop[0], &crop[1], &crop[2], &crop[3]]));
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Rotation")).muted().w(72.0);
            let options: [(u16, &'static str); 4] = ROTATIONS.map(|(value, label)| (value, tr(label)));
            ui.select(&mut chosen, &options).w_fill();
        });
        ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
            if ui.button(tr("Close")).clicked() {
                answer = Answer::Cancel;
            }
            if ui.button(tr("Apply")).primary().clicked() {
                answer = Answer::Apply;
            }
        });
    });
    *rotation = chosen;
    answer
}

// ---- the helpers ----------------------------------------------------------------------------

/// The key a dialog of this module is opened under.
fn dialog_key(which: Open) -> &'static str {
    match which {
        Open::Organize => ORGANIZE_KEY,
        Open::Rotate => ROTATE_KEY,
        Open::Boxes => BOXES_KEY,
        Open::Number => NUMBER_KEY,
        Open::Split => SPLIT_KEY,
        Open::Properties => PROPERTIES_KEY,
    }
}

/// Closes the dialog `key` and forgets that it was open.
fn close(shell: &mut Shell, ui: &mut Ui<'_>, key: &str) {
    ui.close_dialog(key);
    shell.organize.open = None;
}

/// The number of pages of the active document.
fn page_count(shell: &Shell) -> usize {
    shell.active_doc().map_or(0, |doc| doc.info.pages.len())
}

/// The name of the active document.
fn document_name(shell: &Shell) -> String {
    shell.active_doc().map_or_else(|| "document.pdf".to_string(), |doc| doc.name.clone())
}

/// The page the view shows.
fn current_page(shell: &Shell) -> Option<usize> {
    shell.active.and_then(|index| shell.tabs.get(index)).map(|tab| tab.view.page)
}

/// The pages picked in the Pages panel.
fn picked_pages(shell: &Shell) -> Vec<usize> {
    shell.active.and_then(|index| shell.tabs.get(index)).map(|tab| tab.picked.iter().copied().collect()).unwrap_or_default()
}

/// The pages a scope names in the active document; `None` when its range is not one of them.
fn chosen_pages(shell: &Shell, scope: Scope, range: &str) -> Option<Vec<usize>> {
    let count = page_count(shell);
    match scope {
        Scope::Picked => Some(target_pages(shell)),
        Scope::Current => current_page(shell).map(|page| vec![page]),
        Scope::All => Some((0..count).collect()),
        Scope::Range => parse_pages(range, count),
    }
}

/// The position the moved pages take in the document they are moved to: right after the
/// current page, whose own position moves when the pages before it are taken out.
fn paste_position(pages: &[usize], current: usize) -> usize {
    let before = pages.iter().filter(|page| **page < current).count();
    current - before + 1
}

/// The rotation to add to a page's `current` rotation to reach `target`, in degrees clockwise.
fn rotation_delta(current: u16, target: u16) -> i64 {
    (i64::from(target) - i64::from(current)).rem_euclid(360)
}

/// The name of a file, as the document made from it is called.
fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |name| name.to_string_lossy().into_owned())
}

/// The name a new document made from a document of that name gets.
fn derived_name(document: &str, suffix: &str) -> String {
    let name = files::suggested_name(document);
    let stem = name.strip_suffix(".pdf").unwrap_or(name.as_str());
    format!("{stem} {suffix}.pdf")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moved_page_lands_after_the_current_one() {
        assert_eq!(paste_position(&[3], 5), 5, "the page before the current one is taken out");
        assert_eq!(paste_position(&[0, 1], 5), 4, "the pages before the current one are taken out");
        assert_eq!(paste_position(&[5], 5), 6);
        assert_eq!(paste_position(&[7], 5), 6, "the pages after the current one do not move it");
    }

    #[test]
    fn a_rotation_reaches_its_angle_the_short_way() {
        assert_eq!(rotation_delta(0, 90), 90);
        assert_eq!(rotation_delta(90, 0), 270);
        assert_eq!(rotation_delta(270, 90), 180);
        assert_eq!(rotation_delta(180, 180), 0);
    }

    #[test]
    fn a_derived_name_keeps_the_stem_of_the_document() {
        assert_eq!(derived_name("report.pdf", "pages 1-2"), "report pages 1-2.pdf");
        assert_eq!(derived_name("report", "pages 1-2"), "report pages 1-2.pdf");
    }

    #[test]
    fn a_file_is_named_after_its_own_name() {
        assert_eq!(file_name(Path::new("docs/report.pdf")), "report.pdf");
        assert_eq!(file_name(Path::new("report.pdf")), "report.pdf");
    }
}
