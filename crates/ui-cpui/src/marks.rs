//! Page marks: watermarks, headers and footers, backgrounds, printer marks, the prepress
//! fixes, and the redaction marks that hide what is under them.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::app::Shell;
use crate::files;
use crate::panels::Panel;
use crate::text::{fill, tr};
use crate::tools::{apply, author, parse_pages, range_text, target_pages, user_rect};
use cpui::{Color, FileDialog, Ui};
use pdfcraft_engine::{
    Background, ColourTarget, ConvertColours, Edit, FontFamily, Hairlines, HeaderFooter, HeaderFooterMark, MarkFile, MarkKind, NewAnnotation,
    OverlayFont, OverlayLook, PrinterMarks, Rgb, Shape, Style, Watermark, rect_quad,
};

/// The keys the dialogs of this module are opened under.
const HEADER_FOOTER_KEY: &str = "marks.header_footer";
const WATERMARK_KEY: &str = "marks.watermark";
const BACKGROUND_KEY: &str = "marks.background";
const PRINTER_KEY: &str = "marks.printer";
const HAIRLINES_KEY: &str = "marks.hairlines";
const COLOURS_KEY: &str = "marks.colours";
const REDACT_PAGES_KEY: &str = "marks.redact_pages";
const REDACT_SEARCH_KEY: &str = "marks.redact_search";
const REDACT_PROPERTIES_KEY: &str = "marks.redact_properties";

/// The key the picture of a watermark or of a background is chosen under.
const PICTURE_KEY: &str = "marks.picture";

/// The files a watermark or a background can be drawn from.
const PICTURES: &[&str] = &["pdf", "png", "jpg", "jpeg", "tif", "tiff", "bmp", "webp", "gif"];

/// The width of a label column. Far wider than the English keys it holds: their French runs
/// longer, and a wrapped label pushes the field it names out of line.
const LABEL: f32 = 150.0;

/// The six boxes of a header and a footer.
const BOXES: [&str; 6] = ["Left header", "Centre header", "Right header", "Left footer", "Centre footer", "Right footer"];

/// The margins of a header and a footer, in the order the dialog shows them.
const MARGINS: [&str; 4] = ["Top", "Bottom", "Left", "Right"];

/// The faces a header or a footer is drawn in.
const FACES: [(FontFamily, &str); 3] = [(FontFamily::Helvetica, "Helvetica"), (FontFamily::Times, "Times"), (FontFamily::Courier, "Courier")];

/// The faces a redaction's overlay text is drawn in.
const OVERLAY_FONTS: [(OverlayFont, &str); 3] =
    [(OverlayFont::Helvetica, "Helvetica"), (OverlayFont::Times, "Times"), (OverlayFont::Courier, "Courier")];

/// The places a redaction's overlay text is drawn in.
const ALIGNS: [(u8, &str); 3] = [(0, "Left"), (1, "Centre"), (2, "Right")];

/// The spaces a document's colours are converted to.
const TARGETS: [(ColourTarget, &str); 3] = [(ColourTarget::Gray, "Grayscale"), (ColourTarget::Rgb, "RGB"), (ColourTarget::Cmyk, "CMYK")];

/// The widths a printer mark's lines are drawn with.
const WEIGHTS: [(f64, &str); 3] = [(0.25, "0.25 pt"), (0.5, "0.5 pt"), (1.0, "1 pt")];

/// Which pages a mark goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    /// The pages picked in the Pages panel.
    Picked,
    /// The page the view shows.
    Current,
    /// Every page of the document.
    All,
    /// The pages a range names.
    Range,
}

/// The scopes the choice row offers.
const SCOPES: [(Scope, &str); 4] =
    [(Scope::Picked, "Picked pages"), (Scope::Current, "Current page"), (Scope::All, "All pages"), (Scope::Range, "A range")];

/// Which pages a mark goes on: a scope and the range it names.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Pages {
    scope: Scope,
    range: String,
}

impl Default for Pages {
    fn default() -> Pages {
        Pages { scope: Scope::Picked, range: String::new() }
    }
}

/// A picture a watermark or a background is drawn from.
#[derive(Clone, Debug)]
struct Picture {
    name: String,
    bytes: Arc<Vec<u8>>,
    /// The page of a PDF the picture is (0-based).
    page: usize,
}

/// The header and footer dialog's options.
#[derive(Clone, Debug, Default)]
struct HeaderFooterDraft {
    settings: HeaderFooter,
    pages: Pages,
    /// Whether the marks of these pages are replaced.
    replace: bool,
    /// The header and footers the document has.
    found: Vec<HeaderFooterMark>,
    /// Which of them an update changes.
    updating: Option<usize>,
}

/// The watermark dialog's options.
#[derive(Clone, Debug, Default)]
struct WatermarkDraft {
    settings: Watermark,
    pages: Pages,
    /// Whether the marks of these pages are replaced.
    replace: bool,
    /// Whether a picture is drawn instead of the text.
    use_file: bool,
    file: Option<Picture>,
    /// Whether the file dialog is to be opened again.
    choose_file: bool,
}

/// The background dialog's options.
#[derive(Clone, Debug, Default)]
struct BackgroundDraft {
    settings: Background,
    pages: Pages,
    /// Whether the marks of these pages are replaced.
    replace: bool,
    /// Whether a picture is drawn instead of the colour.
    use_file: bool,
    file: Option<Picture>,
    /// Whether the file dialog is to be opened again.
    choose_file: bool,
}

/// The printer marks dialog's options.
#[derive(Clone, Debug, Default)]
struct PrinterDraft {
    settings: PrinterMarks,
    pages: Pages,
}

/// The fix hairlines dialog's options.
#[derive(Clone, Debug, Default)]
struct HairlinesDraft {
    settings: Hairlines,
    pages: Pages,
}

/// The convert colours dialog's options.
#[derive(Clone, Debug, Default)]
struct ColoursDraft {
    settings: ConvertColours,
    pages: Pages,
}

/// The find text and redact dialog's options.
#[derive(Clone, Debug, Default)]
struct SearchDraft {
    query: String,
    case_sensitive: bool,
    whole_words: bool,
}

/// How new redaction marks look: the text drawn over what is redacted, and the box around it.
#[derive(Clone, Debug)]
struct RedactProperties {
    /// The text drawn over what is redacted; empty for none.
    overlay: String,
    /// How the overlay text is drawn.
    look: OverlayLook,
    /// The colour of the box around the redacted area.
    outline: Rgb,
}

impl Default for RedactProperties {
    fn default() -> RedactProperties {
        RedactProperties { overlay: String::new(), look: OverlayLook::default(), outline: [0.89, 0.13, 0.13] }
    }
}

/// Which of this module's dialogs is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Open {
    HeaderFooter,
    Watermark,
    Background,
    Printer,
    Hairlines,
    Colours,
    RedactPages,
    RedactSearch,
    RedactProperties,
}

/// What this module remembers between frames: its dialogs and their options.
#[derive(Default)]
pub struct State {
    /// Which of this module's dialogs is open.
    open: Option<Open>,
    /// The header and footer dialog's options.
    header_footer: HeaderFooterDraft,
    /// The watermark dialog's options.
    watermark: WatermarkDraft,
    /// The background dialog's options.
    background: BackgroundDraft,
    /// The printer marks dialog's options.
    printer: PrinterDraft,
    /// The fix hairlines dialog's options.
    hairlines: HairlinesDraft,
    /// The convert colours dialog's options.
    colours: ColoursDraft,
    /// The redact pages dialog's options.
    redact_pages: Pages,
    /// The find text and redact dialog's options.
    redact_search: SearchDraft,
    /// How new redaction marks look.
    redact_properties: RedactProperties,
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

/// What the buttons of the find text and redact dialog asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SearchAnswer {
    /// Nothing yet: the dialog stays open.
    Keep,
    /// The dialog closes without doing anything.
    Cancel,
    /// The document is to be searched for the text.
    Find,
    /// The hits that were found are to be marked.
    Mark,
}

/// Runs the command `id` when it is one of this module's; returns whether it was.
pub fn run(shell: &mut Shell, id: &str, ui: &mut Ui<'_>) -> bool {
    match id {
        "edit.header_footer" => open(shell, ui, Open::HeaderFooter, false),
        "edit.header_footer.update" => open(shell, ui, Open::HeaderFooter, true),
        "edit.header_footer.remove" => remove(shell, MarkKind::HeaderFooter),
        "edit.watermark" => open(shell, ui, Open::Watermark, false),
        "edit.watermark.update" => open(shell, ui, Open::Watermark, true),
        "edit.watermark.remove" => remove(shell, MarkKind::Watermark),
        "edit.background" => open(shell, ui, Open::Background, false),
        "edit.background.update" => open(shell, ui, Open::Background, true),
        "edit.background.remove" => remove(shell, MarkKind::Background),
        "prepress.marks" => open(shell, ui, Open::Printer, false),
        "prepress.marks.remove" => remove(shell, MarkKind::PrinterMarks),
        "prepress.hairlines" => open(shell, ui, Open::Hairlines, false),
        "prepress.convert_colors" => open(shell, ui, Open::Colours, false),
        "redact.pages" => open(shell, ui, Open::RedactPages, false),
        "redact.search" => open(shell, ui, Open::RedactSearch, false),
        "redact.properties" => open(shell, ui, Open::RedactProperties, false),
        "redact.sanitize" => sanitize(shell),
        _ => false,
    }
}

/// Whether one of this module's dialogs is open. The page view leaves the pointer alone
/// while one is, so a click meant for the dialog does not reach the pages behind it.
pub fn dialog_open(shell: &Shell) -> bool {
    shell.marks.open.is_some()
}

/// Draws the module's dialog, when one is open.
pub fn dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    picture(shell, ui);
    match shell.marks.open {
        Some(Open::HeaderFooter) => header_footer_dialog(shell, ui),
        Some(Open::Watermark) => watermark_dialog(shell, ui),
        Some(Open::Background) => background_dialog(shell, ui),
        Some(Open::Printer) => printer_dialog(shell, ui),
        Some(Open::Hairlines) => hairlines_dialog(shell, ui),
        Some(Open::Colours) => colours_dialog(shell, ui),
        Some(Open::RedactPages) => redact_pages_dialog(shell, ui),
        Some(Open::RedactSearch) => redact_search_dialog(shell, ui),
        Some(Open::RedactProperties) => redact_properties_dialog(shell, ui),
        None => {}
    }
}

/// Draws the side panel `panel` when it is one of this module's; returns whether it drew it.
pub fn panel(_shell: &mut Shell, _ui: &mut Ui<'_>, _panel: Panel) -> bool {
    false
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

/// Opens one of this module's dialogs, with its options seeded from the document.
fn open(shell: &mut Shell, ui: &mut Ui<'_>, which: Open, replace: bool) -> bool {
    if let Some(previous) = shell.marks.open {
        ui.close_dialog(dialog_key(previous));
    }
    match which {
        Open::HeaderFooter => seed_header_footer(shell, replace),
        Open::Watermark => seed_watermark(shell, replace),
        Open::Background => seed_background(shell, replace),
        Open::Printer => seed_printer(shell),
        Open::Hairlines => seed_hairlines(shell),
        Open::Colours => seed_colours(shell),
        Open::RedactPages => shell.marks.redact_pages = Pages { scope: Scope::Picked, range: range_text(&target_pages(shell)) },
        Open::RedactSearch | Open::RedactProperties => {}
    }
    shell.marks.open = Some(which);
    true
}

/// Removes every mark of a kind from every page.
fn remove(shell: &mut Shell, kind: MarkKind) -> bool {
    apply(shell, Edit::RemoveMarks { kind });
    true
}

/// Removes what the document hides: its metadata, its scripts, its embedded files.
fn sanitize(shell: &mut Shell) -> bool {
    apply(shell, Edit::Sanitize);
    true
}

/// Fills the header and footer dialog with the document's own header and footer.
fn seed_header_footer(shell: &mut Shell, replace: bool) {
    let range = range_text(&target_pages(shell));
    let found = shell.active_doc().map(|doc| doc.header_footers()).unwrap_or_default();
    let newest = if replace { shell.active_doc().and_then(|doc| doc.newest_header_footer(current_page(shell).unwrap_or(0))) } else { None };
    let index = newest_index(&found, newest);
    let draft = &mut shell.marks.header_footer;
    draft.settings = HeaderFooter::default();
    draft.pages = Pages { scope: Scope::Picked, range };
    draft.replace = replace;
    draft.found = found;
    draft.updating = None;
    if let Some(index) = index {
        choose_header_footer(draft, index);
    }
}

/// Fills the dialog with the header and footer of the list that is changed.
fn choose_header_footer(draft: &mut HeaderFooterDraft, index: usize) {
    let Some((settings, pages)) = draft.found.get(index).map(|mark| (mark.settings.clone(), mark.pages.clone())) else { return };
    draft.settings = settings;
    draft.pages.scope = Scope::Range;
    draft.pages.range = range_text(&pages);
    draft.updating = Some(index);
}

/// Fills the watermark dialog with its defaults.
fn seed_watermark(shell: &mut Shell, replace: bool) {
    let range = range_text(&target_pages(shell));
    let draft = &mut shell.marks.watermark;
    draft.settings = Watermark::default();
    draft.pages = Pages { scope: Scope::Picked, range };
    draft.replace = replace;
    draft.use_file = false;
    draft.choose_file = false;
    draft.file = None;
}

/// Fills the background dialog with its defaults.
fn seed_background(shell: &mut Shell, replace: bool) {
    let range = range_text(&target_pages(shell));
    let draft = &mut shell.marks.background;
    draft.settings = Background::default();
    draft.pages = Pages { scope: Scope::Picked, range };
    draft.replace = replace;
    draft.use_file = false;
    draft.choose_file = false;
    draft.file = None;
}

/// Fills the printer marks dialog with its defaults.
fn seed_printer(shell: &mut Shell) {
    let name = shell.active_doc().map(|doc| doc.name.clone()).unwrap_or_default();
    let range = range_text(&target_pages(shell));
    let draft = &mut shell.marks.printer;
    draft.settings = PrinterMarks::default();
    draft.settings.label = name;
    draft.pages = Pages { scope: Scope::Picked, range };
}

/// Fills the fix hairlines dialog with its defaults.
fn seed_hairlines(shell: &mut Shell) {
    let range = range_text(&target_pages(shell));
    let draft = &mut shell.marks.hairlines;
    draft.settings = Hairlines::default();
    draft.pages = Pages { scope: Scope::Picked, range };
}

/// Fills the convert colours dialog with its defaults.
fn seed_colours(shell: &mut Shell) {
    let range = range_text(&target_pages(shell));
    let draft = &mut shell.marks.colours;
    draft.settings = ConvertColours::default();
    draft.pages = Pages { scope: Scope::Picked, range };
}

// ---- the dialogs ----------------------------------------------------------------------------

/// The header and footer dialog: the text of the header and of the footer, and where they go.
fn header_footer_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !ui.is_dialog_open(HEADER_FOOTER_KEY) {
        ui.open_dialog(HEADER_FOOTER_KEY);
    }
    let mut answer = Answer::Keep;
    ui.dialog(HEADER_FOOTER_KEY).title(tr("Header and footer")).children(|ui| {
        answer = header_footer_body(ui, &mut shell.marks.header_footer);
    });
    if ui.dialog_dismissed(HEADER_FOOTER_KEY) {
        close(shell, ui, HEADER_FOOTER_KEY);
        return;
    }
    match answer {
        Answer::Keep => {}
        Answer::Cancel => close(shell, ui, HEADER_FOOTER_KEY),
        Answer::Apply => {
            close(shell, ui, HEADER_FOOTER_KEY);
            apply_header_footer(shell);
        }
    }
}

/// The body of the header and footer dialog.
fn header_footer_body(ui: &mut Ui<'_>, draft: &mut HeaderFooterDraft) -> Answer {
    let replace = draft.replace;
    let found = draft.found.clone();
    let mut text = draft.settings.text.clone();
    let mut font = draft.settings.font;
    let mut font_size = draft.settings.font_size;
    let mut color = draft.settings.color;
    let mut underline = draft.settings.underline;
    let mut margins = draft.settings.margins;
    let mut start = draft.settings.start_number;
    let mut shrink = draft.settings.shrink;
    let mut pages = draft.pages.clone();
    let mut updating = draft.updating;
    let was = updating;
    let mut answer = Answer::Keep;
    ui.column().w(460.0).gap(8.0).children(|ui| {
        if replace {
            which_mark(ui, &found, &mut updating);
        }
        for (index, name) in BOXES.iter().enumerate() {
            let mut box_text = text[index].clone();
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text(tr(name)).muted().w(LABEL);
                ui.text_input(&mut box_text).placeholder(tr("Text")).w_fill();
            });
            text[index] = box_text;
        }
        if updating != was
            && let Some((marked, marked_pages)) = fill_from_mark(&found, updating)
        {
            text = marked.text;
            font = marked.font;
            font_size = marked.font_size;
            color = marked.color;
            margins = marked.margins;
            pages.scope = Scope::Range;
            pages.range = range_text(&marked_pages);
        }
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Font")).muted().w(LABEL);
            ui.select(&mut font, &FACES.map(|(face, name)| (face, tr(name)))).w_fill();
            ui.number_input(&mut font_size, 1.0..=200.0).decimals(1).w(90.0);
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Colour")).muted().w(LABEL);
            let mut swatch = to_color(color);
            ui.color_picker(&mut swatch);
            color = from_color(swatch);
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.checkbox(&mut underline, tr("Underline the text"));
        });
        for (index, name) in MARGINS.iter().enumerate() {
            let mut margin = margins[index];
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text(fill("{} margin", &[&tr(name)])).muted().w(LABEL);
                ui.number_input(&mut margin, 0.0..=5000.0).decimals(1).w(110.0);
            });
            margins[index] = margin;
        }
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("First number")).muted().w(LABEL);
            ui.number_input(&mut start, 1..=99999).w(90.0);
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.checkbox(&mut shrink, tr("Shrink the page content to make room"));
        });
        pages_row(ui, &mut pages);
        ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
            if ui.button(tr("Cancel")).clicked() {
                answer = Answer::Cancel;
            }
            if ui.button(tr("Apply")).primary().clicked() {
                answer = Answer::Apply;
            }
        });
    });
    let settings = &mut draft.settings;
    settings.text = text;
    settings.font = font;
    settings.font_size = font_size;
    settings.color = color;
    settings.underline = underline;
    settings.margins = margins;
    settings.start_number = start;
    settings.shrink = shrink;
    draft.pages = pages;
    draft.updating = updating;
    answer
}

/// The row that says which header and footer an update changes.
fn which_mark(ui: &mut Ui<'_>, found: &[HeaderFooterMark], updating: &mut Option<usize>) {
    if found.is_empty() {
        ui.text(tr("This document has no header and footer to change.")).muted();
        return;
    }
    let labels: Vec<(usize, String)> = found.iter().enumerate().map(|(index, mark)| (index, mark_label(mark))).collect();
    let mut chosen = updating.unwrap_or(0);
    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
        ui.text(tr("Change")).muted().w(LABEL);
        ui.select(&mut chosen, &labels).w_fill();
    });
    *updating = Some(chosen);
}

/// The header and footer the update changes, with the pages it is on.
fn fill_from_mark(found: &[HeaderFooterMark], updating: Option<usize>) -> Option<(HeaderFooter, Vec<usize>)> {
    let mark = chosen_mark(found, updating)?;
    Some((mark.settings.clone(), mark.pages.clone()))
}

/// The header and footer the update changes, if it is one of them.
fn chosen_mark(found: &[HeaderFooterMark], updating: Option<usize>) -> Option<&HeaderFooterMark> {
    updating.and_then(|index| found.get(index))
}

/// The watermark dialog: the text or the picture, and where it goes.
fn watermark_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !ui.is_dialog_open(WATERMARK_KEY) {
        ui.open_dialog(WATERMARK_KEY);
    }
    let mut answer = Answer::Keep;
    ui.dialog(WATERMARK_KEY).title(tr("Watermark")).children(|ui| {
        answer = watermark_body(ui, &mut shell.marks.watermark);
    });
    if shell.marks.watermark.choose_file {
        shell.marks.watermark.choose_file = false;
        ui.show_file_dialog(PICTURE_KEY, FileDialog::open_file().title(tr("Watermark picture")).filter(tr("Pictures and PDFs"), PICTURES));
    }
    if ui.dialog_dismissed(WATERMARK_KEY) {
        close(shell, ui, WATERMARK_KEY);
        return;
    }
    match answer {
        Answer::Keep => {}
        Answer::Cancel => close(shell, ui, WATERMARK_KEY),
        Answer::Apply => {
            close(shell, ui, WATERMARK_KEY);
            apply_watermark(shell);
        }
    }
}

/// The body of the watermark dialog.
fn watermark_body(ui: &mut Ui<'_>, draft: &mut WatermarkDraft) -> Answer {
    let file = draft.file.clone();
    let mut settings = draft.settings.clone();
    let mut pages = draft.pages.clone();
    let mut use_file = draft.use_file;
    let mut choose_file = false;
    let mut answer = Answer::Keep;
    ui.column().w(400.0).gap(8.0).children(|ui| {
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.checkbox(&mut use_file, tr("Use a picture file instead of the text"));
        });
        if use_file {
            picture_row(ui, &file, &mut choose_file);
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text(tr("Size")).muted().w(LABEL);
                ui.number_input(&mut settings.scale, 0.05..=2.0).decimals(2).w(90.0);
            });
        } else {
            let mut text = settings.text.clone();
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text(tr("Text")).muted().w(LABEL);
                ui.text_input(&mut text).placeholder(tr("DRAFT")).w_fill();
            });
            settings.text = text;
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text(tr("Size")).muted().w(LABEL);
                ui.number_input(&mut settings.font_size, 0.0..=400.0).decimals(1).w(90.0);
            });
        }
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Colour")).muted().w(LABEL);
            let mut swatch = to_color(settings.color);
            ui.color_picker(&mut swatch);
            settings.color = from_color(swatch);
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Opacity")).muted().w(LABEL);
            ui.number_input(&mut settings.opacity, 0.0..=1.0).step(0.05).decimals(2).w(90.0);
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Rotation")).muted().w(LABEL);
            ui.number_input(&mut settings.rotation, -180.0..=180.0).decimals(0).w(90.0);
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.checkbox(&mut settings.behind, tr("Draw it behind the page content"));
        });
        pages_row(ui, &mut pages);
        ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
            if ui.button(tr("Cancel")).clicked() {
                answer = Answer::Cancel;
            }
            if ui.button(tr("Apply")).primary().clicked() {
                answer = Answer::Apply;
            }
        });
    });
    draft.settings = settings;
    draft.pages = pages;
    draft.use_file = use_file;
    draft.choose_file = choose_file;
    answer
}

/// The background dialog: the colour or the picture behind the page, and where it goes.
fn background_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !ui.is_dialog_open(BACKGROUND_KEY) {
        ui.open_dialog(BACKGROUND_KEY);
    }
    let mut answer = Answer::Keep;
    ui.dialog(BACKGROUND_KEY).title(tr("Background")).children(|ui| {
        answer = background_body(ui, &mut shell.marks.background);
    });
    if shell.marks.background.choose_file {
        shell.marks.background.choose_file = false;
        ui.show_file_dialog(PICTURE_KEY, FileDialog::open_file().title(tr("Background picture")).filter(tr("Pictures and PDFs"), PICTURES));
    }
    if ui.dialog_dismissed(BACKGROUND_KEY) {
        close(shell, ui, BACKGROUND_KEY);
        return;
    }
    match answer {
        Answer::Keep => {}
        Answer::Cancel => close(shell, ui, BACKGROUND_KEY),
        Answer::Apply => {
            close(shell, ui, BACKGROUND_KEY);
            apply_background(shell);
        }
    }
}

/// The body of the background dialog.
fn background_body(ui: &mut Ui<'_>, draft: &mut BackgroundDraft) -> Answer {
    let file = draft.file.clone();
    let mut settings = draft.settings.clone();
    let mut pages = draft.pages.clone();
    let mut use_file = draft.use_file;
    let mut choose_file = false;
    let mut answer = Answer::Keep;
    ui.column().w(400.0).gap(8.0).children(|ui| {
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.checkbox(&mut use_file, tr("Use a picture file instead of the colour"));
        });
        if use_file {
            picture_row(ui, &file, &mut choose_file);
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text(tr("Size")).muted().w(LABEL);
                ui.number_input(&mut settings.scale, 0.05..=2.0).decimals(2).w(90.0);
            });
        } else {
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text(tr("Colour")).muted().w(LABEL);
                let mut swatch = to_color(settings.color);
                ui.color_picker(&mut swatch);
                settings.color = from_color(swatch);
            });
        }
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Opacity")).muted().w(LABEL);
            ui.number_input(&mut settings.opacity, 0.0..=1.0).step(0.05).decimals(2).w(90.0);
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.checkbox(&mut settings.replace_backdrop, tr("Replace the page's own white backdrop"));
        });
        pages_row(ui, &mut pages);
        ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
            if ui.button(tr("Cancel")).clicked() {
                answer = Answer::Cancel;
            }
            if ui.button(tr("Apply")).primary().clicked() {
                answer = Answer::Apply;
            }
        });
    });
    draft.settings = settings;
    draft.pages = pages;
    draft.use_file = use_file;
    draft.choose_file = choose_file;
    answer
}

/// The printer marks dialog: which marks are drawn, and on which pages.
fn printer_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !ui.is_dialog_open(PRINTER_KEY) {
        ui.open_dialog(PRINTER_KEY);
    }
    let mut answer = Answer::Keep;
    ui.dialog(PRINTER_KEY).title(tr("Printer marks")).children(|ui| {
        answer = printer_body(ui, &mut shell.marks.printer);
    });
    if ui.dialog_dismissed(PRINTER_KEY) {
        close(shell, ui, PRINTER_KEY);
        return;
    }
    match answer {
        Answer::Keep => {}
        Answer::Cancel => close(shell, ui, PRINTER_KEY),
        Answer::Apply => {
            close(shell, ui, PRINTER_KEY);
            apply_printer(shell);
        }
    }
}

/// The body of the printer marks dialog.
fn printer_body(ui: &mut Ui<'_>, draft: &mut PrinterDraft) -> Answer {
    let mut settings = draft.settings.clone();
    let mut pages = draft.pages.clone();
    let mut make_room = settings.make_room.is_some();
    let mut room = settings.make_room.unwrap_or(36.0);
    let mut answer = Answer::Keep;
    ui.column().w(400.0).gap(8.0).children(|ui| {
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.checkbox(&mut settings.trim, tr("Trim marks"));
            ui.checkbox(&mut settings.bleed, tr("Bleed marks"));
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.checkbox(&mut settings.registration, tr("Registration targets"));
            ui.checkbox(&mut settings.color_bars, tr("Colour bars"));
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.checkbox(&mut settings.page_info, tr("Page information"));
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Line weight")).muted().w(LABEL);
            ui.select(&mut settings.line_weight, &WEIGHTS.map(|(weight, name)| (weight, tr(name)))).w_fill();
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.checkbox(&mut make_room, tr("Widen the page to make room for the marks"));
        });
        if make_room {
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text(tr("Room")).muted().w(LABEL);
                ui.number_input(&mut room, 0.0..=500.0).decimals(1).w(90.0);
            });
        }
        pages_row(ui, &mut pages);
        ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
            if ui.button(tr("Cancel")).clicked() {
                answer = Answer::Cancel;
            }
            if ui.button(tr("Apply")).primary().clicked() {
                answer = Answer::Apply;
            }
        });
    });
    settings.make_room = make_room.then_some(room);
    draft.settings = settings;
    draft.pages = pages;
    answer
}

/// The fix hairlines dialog: what counts as a hairline, and what it is given.
fn hairlines_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !ui.is_dialog_open(HAIRLINES_KEY) {
        ui.open_dialog(HAIRLINES_KEY);
    }
    let mut answer = Answer::Keep;
    ui.dialog(HAIRLINES_KEY).title(tr("Fix hairlines")).children(|ui| {
        answer = hairlines_body(ui, &mut shell.marks.hairlines);
    });
    if ui.dialog_dismissed(HAIRLINES_KEY) {
        close(shell, ui, HAIRLINES_KEY);
        return;
    }
    match answer {
        Answer::Keep => {}
        Answer::Cancel => close(shell, ui, HAIRLINES_KEY),
        Answer::Apply => {
            close(shell, ui, HAIRLINES_KEY);
            apply_hairlines(shell);
        }
    }
}

/// The body of the fix hairlines dialog.
fn hairlines_body(ui: &mut Ui<'_>, draft: &mut HairlinesDraft) -> Answer {
    let mut settings = draft.settings.clone();
    let mut pages = draft.pages.clone();
    let mut answer = Answer::Keep;
    ui.column().w(400.0).gap(8.0).children(|ui| {
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Narrower than")).muted().w(140.0);
            ui.number_input(&mut settings.narrower_than, 0.0..=10.0).step(0.05).decimals(3).w(110.0);
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Given the width")).muted().w(140.0);
            ui.number_input(&mut settings.width, 0.01..=10.0).step(0.05).decimals(3).w(110.0);
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.checkbox(&mut settings.type3, tr("The strokes in Type 3 font glyphs too"));
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.checkbox(&mut settings.patterns, tr("The strokes in tiling patterns too"));
        });
        pages_row(ui, &mut pages);
        ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
            if ui.button(tr("Cancel")).clicked() {
                answer = Answer::Cancel;
            }
            if ui.button(tr("Apply")).primary().clicked() {
                answer = Answer::Apply;
            }
        });
    });
    draft.settings = settings;
    draft.pages = pages;
    answer
}

/// The convert colours dialog: the space the colours are converted to.
fn colours_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !ui.is_dialog_open(COLOURS_KEY) {
        ui.open_dialog(COLOURS_KEY);
    }
    let mut answer = Answer::Keep;
    ui.dialog(COLOURS_KEY).title(tr("Convert colours")).children(|ui| {
        answer = colours_body(ui, &mut shell.marks.colours);
    });
    if ui.dialog_dismissed(COLOURS_KEY) {
        close(shell, ui, COLOURS_KEY);
        return;
    }
    match answer {
        Answer::Keep => {}
        Answer::Cancel => close(shell, ui, COLOURS_KEY),
        Answer::Apply => {
            close(shell, ui, COLOURS_KEY);
            apply_colours(shell);
        }
    }
}

/// The body of the convert colours dialog.
fn colours_body(ui: &mut Ui<'_>, draft: &mut ColoursDraft) -> Answer {
    let mut settings = draft.settings.clone();
    let mut pages = draft.pages.clone();
    let mut answer = Answer::Keep;
    ui.column().w(400.0).gap(8.0).children(|ui| {
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Convert to")).muted().w(140.0);
            ui.select(&mut settings.target, &TARGETS.map(|(target, name)| (target, tr(name)))).w_fill();
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.checkbox(&mut settings.preserve_black, tr("Keep pure black as it is"));
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.checkbox(&mut settings.images, tr("Convert the pictures too"));
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.checkbox(&mut settings.annotations, tr("Convert the comments and the form fields too"));
        });
        pages_row(ui, &mut pages);
        ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
            if ui.button(tr("Cancel")).clicked() {
                answer = Answer::Cancel;
            }
            if ui.button(tr("Convert")).primary().clicked() {
                answer = Answer::Apply;
            }
        });
    });
    draft.settings = settings;
    draft.pages = pages;
    answer
}

/// The redact pages dialog: which pages are marked for redaction.
fn redact_pages_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !ui.is_dialog_open(REDACT_PAGES_KEY) {
        ui.open_dialog(REDACT_PAGES_KEY);
    }
    let mut pages = shell.marks.redact_pages.clone();
    let mut answer = Answer::Keep;
    ui.dialog(REDACT_PAGES_KEY).title(tr("Redact pages")).children(|ui| {
        ui.column().w(360.0).gap(8.0).children(|ui| {
            ui.text(tr("Every page named here is marked for redaction.")).muted();
            pages_row(ui, &mut pages);
            ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                if ui.button(tr("Cancel")).clicked() {
                    answer = Answer::Cancel;
                }
                if ui.button(tr("Mark")).primary().clicked() {
                    answer = Answer::Apply;
                }
            });
        });
    });
    shell.marks.redact_pages = pages;
    if ui.dialog_dismissed(REDACT_PAGES_KEY) {
        close(shell, ui, REDACT_PAGES_KEY);
        return;
    }
    match answer {
        Answer::Keep => {}
        Answer::Cancel => close(shell, ui, REDACT_PAGES_KEY),
        Answer::Apply => {
            close(shell, ui, REDACT_PAGES_KEY);
            apply_redact_pages(shell);
        }
    }
}

/// The find text and redact dialog: the query, its options and what was found.
fn redact_search_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !ui.is_dialog_open(REDACT_SEARCH_KEY) {
        ui.open_dialog(REDACT_SEARCH_KEY);
    }
    let query = shell.marks.redact_search.query.clone();
    let (hits, searching) = shell.active_tab().map_or((0, false), |tab| (tab.find.hits.len(), tab.find.query == query));
    let mut answer = SearchAnswer::Keep;
    ui.dialog(REDACT_SEARCH_KEY).title(tr("Find text and redact")).children(|ui| {
        answer = redact_search_body(ui, &mut shell.marks.redact_search, hits, searching);
    });
    if ui.dialog_dismissed(REDACT_SEARCH_KEY) {
        close(shell, ui, REDACT_SEARCH_KEY);
        return;
    }
    match answer {
        SearchAnswer::Keep => {}
        SearchAnswer::Cancel => close(shell, ui, REDACT_SEARCH_KEY),
        SearchAnswer::Find => find_text(shell),
        SearchAnswer::Mark => {
            close(shell, ui, REDACT_SEARCH_KEY);
            mark_hits(shell);
        }
    }
}

/// The body of the find text and redact dialog.
fn redact_search_body(ui: &mut Ui<'_>, draft: &mut SearchDraft, hits: usize, searching: bool) -> SearchAnswer {
    let mut query = draft.query.clone();
    let mut case = draft.case_sensitive;
    let mut whole = draft.whole_words;
    let mut answer = SearchAnswer::Keep;
    ui.column().w(400.0).gap(8.0).children(|ui| {
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Find")).muted().w(70.0);
            ui.text_input(&mut query).placeholder(tr("Text")).w_fill();
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.checkbox(&mut case, tr("Match case"));
            ui.checkbox(&mut whole, tr("Whole words"));
        });
        let found = if searching { fill("{} matches found", &[&hits]) } else { tr("Press Find to search the document").to_string() };
        ui.text(found).muted();
        ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
            if ui.button(tr("Cancel")).clicked() {
                answer = SearchAnswer::Cancel;
            }
            if ui.button(tr("Find")).clicked() {
                answer = SearchAnswer::Find;
            }
            if ui.button(tr("Mark matches")).primary().disabled(!searching || hits == 0).clicked() {
                answer = SearchAnswer::Mark;
            }
        });
    });
    draft.query = query;
    draft.case_sensitive = case;
    draft.whole_words = whole;
    answer
}

/// The redaction properties dialog: the text drawn over what is redacted, and how.
fn redact_properties_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !ui.is_dialog_open(REDACT_PROPERTIES_KEY) {
        ui.open_dialog(REDACT_PROPERTIES_KEY);
    }
    let mut answer = Answer::Keep;
    ui.dialog(REDACT_PROPERTIES_KEY).title(tr("Redaction properties")).children(|ui| {
        answer = redact_properties_body(ui, &mut shell.marks.redact_properties);
    });
    if ui.dialog_dismissed(REDACT_PROPERTIES_KEY) {
        close(shell, ui, REDACT_PROPERTIES_KEY);
        return;
    }
    match answer {
        Answer::Keep => {}
        Answer::Cancel => close(shell, ui, REDACT_PROPERTIES_KEY),
        Answer::Apply => {
            close(shell, ui, REDACT_PROPERTIES_KEY);
            shell.say(tr("The new redaction marks will look like this"));
        }
    }
}

/// The body of the redaction properties dialog.
fn redact_properties_body(ui: &mut Ui<'_>, properties: &mut RedactProperties) -> Answer {
    let mut overlay = properties.overlay.clone();
    let mut look = properties.look;
    let mut outline = properties.outline;
    let mut answer = Answer::Keep;
    ui.column().w(400.0).gap(8.0).children(|ui| {
        ui.text(tr("New redaction marks are made like this; the marks already in the document keep their own.")).muted();
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Overlay")).muted().w(LABEL);
            ui.text_input(&mut overlay).placeholder(tr("Text over the redaction")).w_fill();
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Font")).muted().w(LABEL);
            ui.select(&mut look.font, &OVERLAY_FONTS.map(|(face, name)| (face, tr(name)))).w_fill();
            ui.number_input(&mut look.size, 0.0..=400.0).decimals(1).w(90.0);
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Colour")).muted().w(LABEL);
            let mut swatch = to_color(look.color);
            ui.color_picker(&mut swatch);
            look.color = from_color(swatch);
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Alignment")).muted().w(LABEL);
            ui.select(&mut look.align, &ALIGNS.map(|(align, name)| (align, tr(name)))).w_fill();
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.checkbox(&mut look.repeat, tr("Repeat the text to fill the area"));
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Box colour")).muted().w(LABEL);
            let mut swatch = to_color(outline);
            ui.color_picker(&mut swatch);
            outline = from_color(swatch);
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
    properties.overlay = overlay;
    properties.look = look;
    properties.outline = outline;
    answer
}

/// The row that shows the picture chosen and lets another one be chosen.
fn picture_row(ui: &mut Ui<'_>, file: &Option<Picture>, choose: &mut bool) {
    let chosen = file.as_ref().map_or_else(String::new, |picture| picture.name.clone());
    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
        ui.text(tr("Picture")).muted().w(LABEL);
        ui.text(chosen).truncate().w_fill();
        if ui.button(tr("Choose...")).clicked() {
            *choose = true;
        }
    });
}

/// The row that says which pages a mark goes on.
fn pages_row(ui: &mut Ui<'_>, pages: &mut Pages) {
    let mut scope = pages.scope;
    let mut range = pages.range.clone();
    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
        ui.text(tr("Pages")).muted().w(LABEL);
        ui.select(&mut scope, &SCOPES.map(|(choice, name)| (choice, tr(name)))).w_fill();
    });
    if scope == Scope::Range {
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Range")).muted().w(LABEL);
            ui.text_input(&mut range).placeholder(tr("1-3, 5")).w_fill();
        });
    }
    pages.scope = scope;
    pages.range = range;
}

// ---- what the dialogs do ---------------------------------------------------------------------

/// Adds the header and footer the dialog names, or changes the one it names.
fn apply_header_footer(shell: &mut Shell) {
    let (settings, draft_pages, replacing, updating) = {
        let draft = &shell.marks.header_footer;
        (draft.settings.clone(), draft.pages.clone(), draft.replace, draft.updating)
    };
    let Some(pages) = chosen_pages(shell, &draft_pages) else {
        shell.say(tr("The range is not a range of this document's pages"));
        return;
    };
    if pages.is_empty() {
        shell.say(tr("There is no page to put a header and a footer on"));
        return;
    }
    let old = chosen_mark(&shell.marks.header_footer.found, updating).map(|mark| mark.settings.clone());
    let edit = match old {
        Some(old) => Edit::UpdateHeaderFooter { old, pages, settings },
        None => Edit::AddHeaderFooter { pages, settings, replace: replacing },
    };
    apply(shell, edit);
}

/// Adds the watermark the dialog names.
fn apply_watermark(shell: &mut Shell) {
    let (settings, draft_pages, replacing, file) = {
        let draft = &shell.marks.watermark;
        (draft.settings.clone(), draft.pages.clone(), draft.replace, draft.file.clone())
    };
    let Some(pages) = chosen_pages(shell, &draft_pages) else {
        shell.say(tr("The range is not a range of this document's pages"));
        return;
    };
    if pages.is_empty() {
        shell.say(tr("There is no page to put a watermark on"));
        return;
    }
    let file = file.map(|picture| MarkFile { name: picture.name, bytes: picture.bytes, page: picture.page });
    apply(shell, Edit::AddWatermark { pages, settings, replace: replacing, file });
}

/// Adds the background the dialog names.
fn apply_background(shell: &mut Shell) {
    let (settings, draft_pages, replacing, file) = {
        let draft = &shell.marks.background;
        (draft.settings.clone(), draft.pages.clone(), draft.replace, draft.file.clone())
    };
    let Some(pages) = chosen_pages(shell, &draft_pages) else {
        shell.say(tr("The range is not a range of this document's pages"));
        return;
    };
    if pages.is_empty() {
        shell.say(tr("There is no page to put a background on"));
        return;
    }
    let file = file.map(|picture| MarkFile { name: picture.name, bytes: picture.bytes, page: picture.page });
    apply(shell, Edit::AddBackground { pages, settings, replace: replacing, file });
}

/// Adds the printer marks the dialog names.
fn apply_printer(shell: &mut Shell) {
    let (settings, draft_pages) = {
        let draft = &shell.marks.printer;
        (draft.settings.clone(), draft.pages.clone())
    };
    let Some(pages) = chosen_pages(shell, &draft_pages) else {
        shell.say(tr("The range is not a range of this document's pages"));
        return;
    };
    if pages.is_empty() {
        shell.say(tr("There is no page to put printer marks on"));
        return;
    }
    apply(shell, Edit::AddPrinterMarks { pages, settings, replace: false });
}

/// Gives the hairlines of the pages the dialog names the width it names.
fn apply_hairlines(shell: &mut Shell) {
    let (settings, draft_pages) = {
        let draft = &shell.marks.hairlines;
        (draft.settings.clone(), draft.pages.clone())
    };
    let Some(pages) = chosen_pages(shell, &draft_pages) else {
        shell.say(tr("The range is not a range of this document's pages"));
        return;
    };
    if pages.is_empty() {
        shell.say(tr("There is no page to fix the hairlines of"));
        return;
    }
    apply(shell, Edit::FixHairlines { pages, settings });
}

/// Converts the colours of the pages the dialog names.
fn apply_colours(shell: &mut Shell) {
    let (settings, draft_pages) = {
        let draft = &shell.marks.colours;
        (draft.settings.clone(), draft.pages.clone())
    };
    let Some(pages) = chosen_pages(shell, &draft_pages) else {
        shell.say(tr("The range is not a range of this document's pages"));
        return;
    };
    if pages.is_empty() {
        shell.say(tr("There is no page to convert the colours of"));
        return;
    }
    apply(shell, Edit::ConvertColours { pages, settings });
}

/// Marks the pages the dialog names for redaction.
fn apply_redact_pages(shell: &mut Shell) {
    let draft = shell.marks.redact_pages.clone();
    let Some(pages) = chosen_pages(shell, &draft) else {
        shell.say(tr("The range is not a range of this document's pages"));
        return;
    };
    if pages.is_empty() {
        shell.say(tr("There is no page to mark"));
        return;
    }
    let quads = page_quads(shell, &pages);
    if quads.is_empty() {
        shell.say(tr("There is no page to mark"));
        return;
    }
    let edits: Vec<Edit> = quads.into_iter().map(|(page, quad)| redact_edit(shell, page, vec![quad])).collect();
    let count = edits.len();
    if apply(shell, Edit::Batch { label: tr("Mark pages for redaction").into(), edits }) {
        shell.say(fill("Marked {} pages for redaction", &[&count]));
    }
}

/// Searches the document for the text the dialog names.
fn find_text(shell: &mut Shell) {
    let (query, case, whole) = {
        let draft = &shell.marks.redact_search;
        (draft.query.clone(), draft.case_sensitive, draft.whole_words)
    };
    if query.trim().is_empty() {
        shell.say(tr("Type the text to look for first"));
        return;
    }
    shell.find(&query);
    if let Some(tab) = shell.active_tab() {
        tab.find.set_case_sensitive(case);
        tab.find.set_whole_words(whole);
    }
}

/// Marks every hit of the search for redaction.
fn mark_hits(shell: &mut Shell) {
    let marks: Vec<(usize, Vec<[f64; 8]>)> = shell
        .with_canvas(|canvas, pages| {
            canvas
                .tab
                .find
                .hits
                .iter()
                .filter_map(|hit| {
                    let text = canvas.tab.cache.text(hit.page)?;
                    let info = pages.get(hit.page)?;
                    let quads: Vec<[f64; 8]> = text.line_rects(hit.range.clone()).into_iter().map(|rect| rect_quad(user_rect(info, rect))).collect();
                    (!quads.is_empty()).then_some((hit.page, quads))
                })
                .collect()
        })
        .unwrap_or_default();
    if marks.is_empty() {
        shell.say(tr("No text was found to mark"));
        return;
    }
    let edits: Vec<Edit> = marks.into_iter().map(|(page, quads)| redact_edit(shell, page, quads)).collect();
    let count = edits.len();
    if apply(shell, Edit::Batch { label: tr("Mark text for redaction").into(), edits }) {
        shell.say(fill("Marked {} matches for redaction", &[&count]));
    }
}

/// The edit that marks `quads` on `page` for redaction, with the properties of this module.
fn redact_edit(shell: &Shell, page: usize, quads: Vec<[f64; 8]>) -> Edit {
    let properties = &shell.marks.redact_properties;
    let shape = Shape::Redact { quads, overlay: properties.overlay.clone(), look: properties.look };
    let mut style = Style::default_for(&shape);
    style.color = properties.outline;
    Edit::AddAnnotation(NewAnnotation { page, shape, style, contents: String::new(), author: author(shell) })
}

/// The redaction mark over each of `pages`: the page's own crop box.
fn page_quads(shell: &Shell, pages: &[usize]) -> Vec<(usize, [f64; 8])> {
    let Some(doc) = shell.active_doc() else { return Vec::new() };
    pages
        .iter()
        .filter_map(|&page| {
            let info = doc.info.pages.get(page)?;
            let crop = info.crop;
            Some((page, rect_quad([f64::from(crop[0]), f64::from(crop[1]), f64::from(crop[2]), f64::from(crop[3])])))
        })
        .collect()
}

// ---- the helpers ----------------------------------------------------------------------------

/// The key a dialog of this module is opened under.
fn dialog_key(which: Open) -> &'static str {
    match which {
        Open::HeaderFooter => HEADER_FOOTER_KEY,
        Open::Watermark => WATERMARK_KEY,
        Open::Background => BACKGROUND_KEY,
        Open::Printer => PRINTER_KEY,
        Open::Hairlines => HAIRLINES_KEY,
        Open::Colours => COLOURS_KEY,
        Open::RedactPages => REDACT_PAGES_KEY,
        Open::RedactSearch => REDACT_SEARCH_KEY,
        Open::RedactProperties => REDACT_PROPERTIES_KEY,
    }
}

/// Closes the dialog `key` and forgets that it was open.
fn close(shell: &mut Shell, ui: &mut Ui<'_>, key: &str) {
    ui.close_dialog(key);
    shell.marks.open = None;
}

/// The picture a file dialog of this module returned, put where it belongs.
fn picture(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(paths) = files::chosen(ui, PICTURE_KEY) else { return };
    let Some(path) = paths.first() else { return };
    let name = file_name(path);
    let bytes = match files::read(path) {
        Ok(bytes) => bytes,
        Err(why) => {
            shell.say(why);
            return;
        }
    };
    let picture = Picture { name, bytes, page: 0 };
    match shell.marks.open {
        Some(Open::Watermark) => shell.marks.watermark.file = Some(picture),
        Some(Open::Background) => shell.marks.background.file = Some(picture),
        _ => {}
    }
}

/// The number of pages of the active document.
fn page_count(shell: &Shell) -> usize {
    shell.active_doc().map_or(0, |doc| doc.info.pages.len())
}

/// The page the view shows.
fn current_page(shell: &Shell) -> Option<usize> {
    shell.active.and_then(|index| shell.tabs.get(index)).map(|tab| tab.view.page)
}

/// The pages a scope names in the active document; `None` when its range is not one of them.
fn chosen_pages(shell: &Shell, pages: &Pages) -> Option<Vec<usize>> {
    let count = page_count(shell);
    match pages.scope {
        Scope::Picked => Some(target_pages(shell)),
        Scope::Current => current_page(shell).map(|page| vec![page]),
        Scope::All => Some((0..count).collect()),
        Scope::Range => parse_pages(&pages.range, count),
    }
}

/// The index of the header and footer an update changes: the newest one on the page the view
/// shows, or the last one the document has.
fn newest_index(found: &[HeaderFooterMark], newest: Option<Option<HeaderFooter>>) -> Option<usize> {
    let last = found.len().checked_sub(1);
    match newest {
        Some(Some(settings)) => found.iter().position(|mark| mark.settings == settings).or(last),
        _ => last,
    }
}

/// What an update calls a header and footer: its pages and the start of its text.
fn mark_label(mark: &HeaderFooterMark) -> String {
    let text = mark.settings.text.iter().find(|t| !t.trim().is_empty()).map_or("", |t| t.trim());
    let text: String = text.chars().take(40).collect();
    fill("Pages {}: {}", &[&range_text(&mark.pages), &text])
}

/// A colour of the document as the interface shows it.
fn to_color(rgb: Rgb) -> Color {
    Color { r: rgb[0] as f32, g: rgb[1] as f32, b: rgb[2] as f32, a: 1.0 }
}

/// A colour of the interface as the document takes it.
fn from_color(color: Color) -> Rgb {
    [f64::from(color.r), f64::from(color.g), f64::from(color.b)]
}

/// The name of a file, as the document made from it is called.
fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |name| name.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A header and footer with the text of its centre header.
    fn mark(pages: Vec<usize>, text: &str) -> HeaderFooterMark {
        let mut settings = HeaderFooter::default();
        settings.text[1] = text.to_string();
        HeaderFooterMark { pages, settings }
    }

    #[test]
    fn an_update_changes_the_newest_mark_on_the_page() {
        let found = vec![mark(vec![0], "First"), mark(vec![0], "Second")];
        let newest = found[0].settings.clone();
        assert_eq!(newest_index(&found, Some(Some(newest))), Some(0), "the newest one on the page");
        assert_eq!(newest_index(&found, Some(None)), Some(1), "one without settings: the last one");
        assert_eq!(newest_index(&found, None), Some(1), "no page: the last one");
        assert_eq!(newest_index(&[], None), None, "nothing to change");
    }

    #[test]
    fn a_mark_is_named_by_its_pages_and_its_text() {
        let label = mark_label(&mark(vec![0, 1, 4], "Confidential"));
        assert!(label.contains("1-2, 5"), "{label}");
        assert!(label.contains("Confidential"), "{label}");
        let empty = mark_label(&mark(vec![2], ""));
        assert!(empty.contains("3"), "{empty}");
    }

    #[test]
    fn a_colour_survives_the_round_trip_to_the_interface() {
        let color = to_color([0.2, 0.4, 0.6]);
        assert_eq!((color.r, color.g, color.b), (0.2, 0.4, 0.6));
        let back = from_color(color);
        assert!((back[0] - 0.2).abs() < 1e-6, "{back:?}");
        assert!((back[1] - 0.4).abs() < 1e-6, "{back:?}");
        assert!((back[2] - 0.6).abs() < 1e-6, "{back:?}");
    }
}
