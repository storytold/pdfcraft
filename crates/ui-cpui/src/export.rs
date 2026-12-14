//! Export, print and optimize: what leaves the document as a file.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use cpui::Ui;
use pdfcraft_engine::compare::OfficeFormat;
use pdfcraft_engine::export::{ExportSource, Exporter, ImageFormat};
use pdfcraft_engine::optimize;
use pdfcraft_engine::print;
use pdfcraft_engine::word_count;
use pdfcraft_engine::{DocId, OptimizeReport};

use crate::app::Shell;
use crate::dialogs::Dialog;
use crate::files;
use crate::panels::Panel;
use crate::text::{fill, tr};
use crate::tools;

/// The key the print dialog is opened under.
const PRINT_KEY: &str = "export::print";
/// The key the image export dialog is opened under.
const IMAGE_KEY: &str = "export::image";
/// The key the text export dialog is opened under.
const TEXT_KEY: &str = "export::text";
/// The key the advanced optimization dialog is opened under.
const OPTIMIZE_KEY: &str = "export::optimize";
/// The key the space audit dialog is opened under.
const AUDIT_KEY: &str = "export::audit";
/// The key the word count dialog is opened under.
const WORDS_KEY: &str = "export::words";

/// The default quality of a JPEG export.
const DEFAULT_QUALITY: u32 = 85;

/// The orientations the print dialog offers.
const ORIENTATIONS: [(print::Orientation, &str); 3] =
    [(print::Orientation::Auto, "Automatic"), (print::Orientation::Portrait, "Portrait"), (print::Orientation::Landscape, "Landscape")];

/// What the print dialog offers to print.
const CONTENTS: [(print::Content, &str); 4] = [
    (print::Content::Document, "Document"),
    (print::Content::DocumentAndMarkups, "Document and markups"),
    (print::Content::DocumentAndStamps, "Document and stamps"),
    (print::Content::FormFieldsOnly, "Form fields only"),
];

/// The layouts the print dialog offers.
const LAYOUTS: [(Layout, &str); 12] = [
    (Layout::Fit, "One page per sheet, fitted"),
    (Layout::Actual, "One page per sheet, actual size"),
    (Layout::Shrink, "One page per sheet, shrunk to fit"),
    (Layout::Custom, "One page per sheet, custom scale"),
    (Layout::Multiple(2), "Two pages per sheet"),
    (Layout::Multiple(4), "Four pages per sheet"),
    (Layout::Multiple(6), "Six pages per sheet"),
    (Layout::Multiple(9), "Nine pages per sheet"),
    (Layout::Multiple(16), "Sixteen pages per sheet"),
    (Layout::Booklet, "Booklet"),
    (Layout::Poster, "Poster"),
    (Layout::Label, "Shipping label"),
];

/// The image formats the export offers.
const FORMATS: [(Format, &str); 3] = [(Format::Png, "PNG"), (Format::Jpeg, "JPEG"), (Format::Tiff, "TIFF")];

/// The presets the advanced optimization starts from.
const PRESETS: [(optimize::Preset, &str); 2] = [(optimize::Preset::Standard, "Standard"), (optimize::Preset::Mobile, "Mobile")];

/// What this module remembers between frames: its dialogs and their options.
#[derive(Default)]
pub struct State {
    /// The print dialog.
    pub print: Print,
    /// The image export.
    pub image: Image,
    /// The text export.
    pub text: Text,
    /// The advanced optimization.
    pub optimize: Optimize,
    /// The word count.
    pub words: Words,
    /// The space audit.
    pub audit: Audit,
    /// The export waiting for the file the user is about to choose.
    pub pending: Option<Pending>,
    /// The file dialog an export is waiting for.
    pub ask: Option<Ask>,
    /// The exports running on a worker thread.
    jobs: Vec<Job>,
}

/// The choices of the print dialog.
#[derive(Clone, Debug)]
pub struct Print {
    /// Whether the dialog is open.
    pub open: bool,
    /// The pages to print, as typed ("1-3, 5", "all").
    pub pages: String,
    /// The paper's index in [`print::PAPERS`].
    pub paper: usize,
    /// The orientation of the sheet.
    pub orientation: print::Orientation,
    /// How the pages are laid out on the sheet.
    pub layout: Layout,
    /// The scale of a custom layout, in percent.
    pub scale: f64,
    /// What is printed.
    pub content: print::Content,
    /// Print the pages as pictures, at `dpi`.
    pub raster: bool,
    /// The resolution of those pictures.
    pub dpi: u32,
    /// Print them in grey.
    pub grayscale: bool,
    /// The area of the one page to print, in the page's points: "x0,y0,x1,y1".
    pub area: String,
    /// The box every page is cut to for a label sheet: "x0,y0,x1,y1".
    pub crop: String,
}

impl Default for Print {
    fn default() -> Self {
        Print {
            open: false,
            pages: String::new(),
            paper: 0,
            orientation: print::Orientation::Auto,
            layout: Layout::Fit,
            scale: 100.0,
            content: print::Content::default(),
            raster: false,
            dpi: 300,
            grayscale: false,
            area: String::new(),
            crop: String::new(),
        }
    }
}

/// How the pages are laid out on the sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// One page per sheet, fitted to the paper.
    Fit,
    /// One page per sheet, at its own size.
    Actual,
    /// One page per sheet, shrunk when it does not fit.
    Shrink,
    /// One page per sheet, at a chosen scale.
    Custom,
    /// Several pages on a sheet, in a grid.
    Multiple(usize),
    /// Saddle-stitched sheets.
    Booklet,
    /// The page enlarged over several sheets.
    Poster,
    /// The page cut to its box and placed as a shipping label.
    Label,
}

/// The choices of the image export.
#[derive(Clone, Debug)]
pub struct Image {
    /// Whether the dialog is open.
    pub open: bool,
    /// The pages to export, as typed.
    pub pages: String,
    /// The resolution.
    pub dpi: u32,
    /// The format.
    pub format: Format,
    /// The quality of a JPEG.
    pub quality: u32,
}

impl Default for Image {
    fn default() -> Self {
        Image { open: false, pages: String::new(), dpi: 150, format: Format::Png, quality: DEFAULT_QUALITY }
    }
}

/// The image format the export writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
    Tiff,
}

impl Format {
    /// The engine's format, with the quality a JPEG is written with.
    fn image(self, quality: u32) -> ImageFormat {
        match self {
            Format::Png => ImageFormat::Png,
            Format::Jpeg => ImageFormat::Jpeg { quality: quality.clamp(1, 100) as u8 },
            Format::Tiff => ImageFormat::Tiff,
        }
    }

    /// The extension a file of this format has.
    fn extension(self) -> &'static str {
        match self {
            Format::Png => "png",
            Format::Jpeg => "jpg",
            Format::Tiff => "tif",
        }
    }
}

/// The choices of the text export.
#[derive(Clone, Debug, Default)]
pub struct Text {
    /// Whether the dialog is open.
    pub open: bool,
    /// The pages to export, as typed.
    pub pages: String,
}

/// The choices of the advanced optimization.
#[derive(Clone, Debug)]
pub struct Optimize {
    /// Whether the dialog is open.
    pub open: bool,
    /// The preset the other choices start from.
    pub preset: optimize::Preset,
    /// Resample the images that are too large.
    pub downsample: bool,
    /// The resolution the images are brought down to.
    pub target_ppi: u32,
    /// The resolution above which they are resampled.
    pub above_ppi: u32,
    /// Put the fragments of a page picture back together.
    pub merge_fragments: bool,
    /// Drop the page thumbnails.
    pub discard_thumbnails: bool,
    /// Drop the images a page does not draw.
    pub discard_alternate_images: bool,
    /// Drop the tags.
    pub discard_tags: bool,
    /// Drop the search index of the catalog.
    pub discard_search_index: bool,
    /// Drop the print settings.
    pub discard_print_settings: bool,
    /// Drop the form actions.
    pub discard_form_actions: bool,
    /// Pack the objects into compressed object streams.
    pub object_streams: bool,
    /// Compress the streams that are stored without a filter.
    pub flate_unencoded: bool,
    /// Replace the LZW compression with Flate.
    pub lzw_to_flate: bool,
    /// Remove the links and bookmarks that point nowhere.
    pub remove_invalid_links: bool,
    /// Remove the destinations nothing refers to.
    pub remove_unreferenced_dests: bool,
    /// Take out the links and bookmarks that open another document.
    pub discard_external_refs: bool,
}

impl Default for Optimize {
    fn default() -> Self {
        Optimize::of(&optimize::Settings::default())
    }
}

impl Optimize {
    /// The choices the settings ask for, keeping what the dialog does not show.
    fn settings(&self) -> optimize::Settings {
        let base = self.preset.settings();
        optimize::Settings {
            merge_fragments: self.merge_fragments,
            color: images(&base.color, self),
            gray: images(&base.gray, self),
            discard_thumbnails: self.discard_thumbnails,
            discard_alternate_images: self.discard_alternate_images,
            discard_tags: self.discard_tags,
            discard_search_index: self.discard_search_index,
            discard_print_settings: self.discard_print_settings,
            discard_form_actions: self.discard_form_actions,
            flate_unencoded: self.flate_unencoded,
            object_streams: self.object_streams,
            lzw_to_flate: self.lzw_to_flate,
            remove_invalid_links: self.remove_invalid_links,
            remove_unreferenced_dests: self.remove_unreferenced_dests,
            discard_external_refs: self.discard_external_refs,
            ..base
        }
    }

    /// The choices the settings describe.
    fn of(settings: &optimize::Settings) -> Optimize {
        Optimize {
            open: false,
            preset: optimize::Preset::of(settings).unwrap_or(optimize::Preset::Standard),
            downsample: settings.color.downsample,
            target_ppi: settings.color.target_ppi.round() as u32,
            above_ppi: settings.color.above_ppi.round() as u32,
            merge_fragments: settings.merge_fragments,
            discard_thumbnails: settings.discard_thumbnails,
            discard_alternate_images: settings.discard_alternate_images,
            discard_tags: settings.discard_tags,
            discard_search_index: settings.discard_search_index,
            discard_print_settings: settings.discard_print_settings,
            discard_form_actions: settings.discard_form_actions,
            object_streams: settings.object_streams,
            flate_unencoded: settings.flate_unencoded,
            lzw_to_flate: settings.lzw_to_flate,
            remove_invalid_links: settings.remove_invalid_links,
            remove_unreferenced_dests: settings.remove_unreferenced_dests,
            discard_external_refs: settings.discard_external_refs,
        }
    }
}

/// The image settings the choices ask for, keeping the preset's compression.
fn images(base: &optimize::ImageSettings, state: &Optimize) -> optimize::ImageSettings {
    optimize::ImageSettings {
        downsample: state.downsample,
        target_ppi: f64::from(state.target_ppi),
        above_ppi: f64::from(state.above_ppi),
        compression: base.compression,
    }
}

/// The choices of the word count.
#[derive(Clone, Debug, Default)]
pub struct Words {
    /// Whether the dialog is open.
    pub open: bool,
    /// Count only the page the view is on.
    pub current_page: bool,
    /// Leave the tagged tables out.
    pub exclude_tables: bool,
    /// Leave the tagged code out.
    pub exclude_code: bool,
    /// Leave the text of the images out.
    pub exclude_images: bool,
    /// The last count.
    pub report: Option<word_count::Report>,
    /// Why the last count failed.
    pub error: Option<String>,
    /// Whether a count is running on a worker.
    pub busy: bool,
}

/// The space audit of the document.
#[derive(Clone, Debug, Default)]
pub struct Audit {
    /// Whether the dialog is open.
    pub open: bool,
    /// What each kind of content takes.
    pub rows: Vec<Row>,
    /// Whether the measurement is running on a worker.
    pub busy: bool,
}

/// One row of the space audit.
#[derive(Clone, Debug)]
pub struct Row {
    /// What the bytes are spent on.
    pub label: String,
    /// How many bytes.
    pub bytes: u64,
    /// The share of the file, in percent.
    pub percent: f64,
}

/// An export waiting for the file the user is about to choose.
#[derive(Clone, Debug)]
pub enum Pending {
    /// The pages of the document as images.
    Images { pages: Vec<usize>, dpi: f64, format: ImageFormat },
    /// The text of the pages.
    Text { pages: Vec<usize> },
    /// The document as a Word, PowerPoint, HTML or RTF file.
    Office { format: OfficeFormat },
}

/// The file dialog an export is waiting for.
#[derive(Clone, Debug)]
pub struct Ask {
    /// The name the dialog suggests.
    pub suggested: String,
    /// The extension the file must have.
    pub extension: String,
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
        "print.dialog" => open_print(shell),
        "export.image" => open_image(shell),
        "export.text" => open_text(shell),
        "export.all_images" => {
            shell.say(tr("Export all images is not in this build: the engine's image-export type is not re-exported"));
            return true;
        }
        "export.docx" => ask_office(shell, ui, OfficeFormat::Docx),
        "export.pptx" => ask_office(shell, ui, OfficeFormat::Pptx),
        "export.html" => ask_office(shell, ui, OfficeFormat::Html),
        "export.rtf" => ask_office(shell, ui, OfficeFormat::Rtf),
        "optimize.reduce" => reduce(shell),
        "optimize.advanced" => open_optimize(shell),
        "optimize.audit" => open_audit(shell),
        "file.word_count" => open_words(shell),
        _ => return false,
    }
    true
}

/// Whether one of this module's dialogs is open. The page view leaves the pointer alone
/// while one is, so a click meant for the dialog does not reach the pages behind it.
pub fn dialog_open(shell: &Shell) -> bool {
    let state = &shell.export;
    state.print.open || state.image.open || state.text.open || state.optimize.open || state.words.open || state.audit.open
}

/// Draws the module's dialogs.
pub fn dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    ask_file(shell, ui);
    print_dialog(shell, ui);
    image_dialog(shell, ui);
    text_dialog(shell, ui);
    optimize_dialog(shell, ui);
    audit_dialog(shell, ui);
    words_dialog(shell, ui);
}

/// Draws the side panel `panel` when it is one of this module's; returns whether it drew it.
pub fn panel(_shell: &mut Shell, _ui: &mut Ui<'_>, _panel: Panel) -> bool {
    false
}

/// Acts on the file a dialog of this module returned; returns whether the dialog was its own.
pub fn file_result(shell: &mut Shell, key: &str, paths: &[PathBuf]) -> bool {
    if key != files::EXPORT {
        return false;
    }
    let Some(pending) = shell.export.pending.take() else {
        shell.say(tr("Nothing was exported"));
        return true;
    };
    let Some(path) = paths.first() else { return true };
    match pending {
        Pending::Images { pages, dpi, format } => write_images(shell, path, &pages, dpi, format),
        Pending::Text { pages } => write_text(shell, path, &pages),
        Pending::Office { format } => write_office(shell, path, format),
    }
    true
}

/// Acts on a click on a page that was not a drag; returns whether it did something.
pub fn clicked(_shell: &mut Shell, _page: usize, _x: f32, _y: f32) -> bool {
    false
}

// ---- the dialogs ---------------------------------------------------------------------------

/// Opens the native file dialog an export is waiting for, when no other dialog is up.
fn ask_file(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !matches!(shell.dialog, Dialog::None) {
        return;
    }
    let Some(ask) = shell.export.ask.take() else { return };
    files::ask_export(ui, &ask.suggested, &ask.extension);
}

/// Opens the print dialog, on the pages the page commands would work on.
fn open_print(shell: &mut Shell) {
    if shell.active_id().is_none() {
        shell.say(tr("Open a document first"));
        return;
    }
    let pages = tools::target_pages(shell);
    shell.export.print.pages = tools::range_text(&pages);
    shell.export.print.open = true;
}

/// The print dialog: what is printed, and how.
fn print_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !shell.export.print.open {
        return;
    }
    if !ui.is_dialog_open(PRINT_KEY) {
        ui.open_dialog(PRINT_KEY);
    }
    let count = page_count(shell);
    let size = page_size(shell);
    let mut state = shell.export.print.clone();
    let mut answer = Answer::Keep;
    ui.dialog(PRINT_KEY).title(tr("Print")).children(|ui| {
        draw_print(ui, &mut state, count, size, &mut answer);
    });
    if ui.dialog_dismissed(PRINT_KEY) {
        answer = Answer::Cancel;
    }
    shell.export.print = state;
    match answer {
        Answer::Keep => {}
        Answer::Cancel => {
            shell.export.print.open = false;
            ui.close_dialog(PRINT_KEY);
        }
        Answer::Apply => {
            shell.export.print.open = false;
            ui.close_dialog(PRINT_KEY);
            print_document(shell);
        }
    }
}

/// The fields of the print dialog.
fn draw_print(ui: &mut Ui<'_>, state: &mut Print, count: usize, size: (f32, f32), answer: &mut Answer) {
    ui.column().w(440.0).gap(8.0).children(|ui| {
        ui.text(tr("Pages")).muted();
        ui.text_input(&mut state.pages).placeholder(tr("all")).w_fill();
        ui.text(fill("The document has {} pages.", &[&count])).muted();
        ui.text(tr("Paper")).muted();
        let papers: Vec<(usize, &str)> = print::PAPERS.iter().enumerate().map(|(index, (name, _))| (index, *name)).collect();
        ui.select(&mut state.paper, &papers).w_fill();
        ui.text(tr("Orientation")).muted();
        let orientations: Vec<(print::Orientation, &str)> = ORIENTATIONS.iter().map(|(orientation, label)| (*orientation, tr(label))).collect();
        ui.select(&mut state.orientation, &orientations).w_fill();
        ui.text(tr("Layout")).muted();
        let layouts: Vec<(Layout, &str)> = LAYOUTS.iter().map(|(layout, label)| (*layout, tr(label))).collect();
        ui.select(&mut state.layout, &layouts).w_fill();
        if state.layout == Layout::Custom {
            ui.text(tr("Scale (%)")).muted();
            ui.number_input(&mut state.scale, 10.0..=400.0);
        }
        ui.text(tr("Print")).muted();
        let contents: Vec<(print::Content, &str)> = CONTENTS.iter().map(|(content, label)| (*content, tr(label))).collect();
        ui.select(&mut state.content, &contents).w_fill();
        ui.checkbox(&mut state.raster, tr("Print as image"));
        if state.raster {
            ui.number_input(&mut state.dpi, 72..=600);
            ui.checkbox(&mut state.grayscale, tr("In grey"));
        }
        if state.layout == Layout::Label {
            ui.text(tr("Crop of each page (x0,y0,x1,y1)")).muted();
            ui.text_input(&mut state.crop).placeholder(tr("the whole page")).w_fill();
        }
        ui.text(tr("Area to print (x0,y0,x1,y1), of one page")).muted();
        ui.text_input(&mut state.area).placeholder(tr("the whole page")).w_fill();
        ui.text(fill("The page is {} x {} points, from its bottom left corner.", &[&size.0.round(), &size.1.round()])).muted();
        ui.text(tr("The print-ready PDF is written and opened; nothing is sent to a printer.")).muted();
        buttons(ui, answer, tr("Prepare PDF"));
    });
}

/// The buttons of a dialog: Cancel, and the one that does the work.
fn buttons(ui: &mut Ui<'_>, answer: &mut Answer, action: &str) {
    ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
        if ui.button(tr("Cancel")).clicked() {
            *answer = Answer::Cancel;
        }
        if ui.button(action).primary().clicked() {
            *answer = Answer::Apply;
        }
    });
}

// ---- the work that leaves the frame thread -------------------------------------------------

/// The heavy exports that run on a worker: they take seconds on a long document, and the
/// frame thread must keep drawing meanwhile.
struct Job {
    result: Receiver<Done>,
}

/// What a worker made of an export.
enum Done {
    /// An optimized copy, and how large the document was before.
    Optimize { before: usize, result: Result<(Arc<Vec<u8>>, OptimizeReport), String> },
    /// A reduced copy, and how large the document was before.
    Reduced { before: usize, result: Result<(Arc<Vec<u8>>, usize, usize), String> },
    /// What each kind of content takes.
    Audit(Vec<Row>),
    /// The word count of the document.
    Words(Result<word_count::Report, String>),
    /// The worker stopped without an answer, so nothing was made of it.
    Failed(String),
}

/// Runs `work` on a worker thread and wakes the window when it is done.
fn start(shell: &mut Shell, work: impl FnOnce() -> Done + Send + 'static) {
    let (sender, result) = channel();
    crate::worker::run(shell.waker(), move || {
        let _ = sender.send(work());
    });
    shell.export.jobs.push(Job { result });
}

/// Collects what the export jobs have finished. Called every frame, before the dialogs are drawn.
pub fn poll(shell: &mut Shell) {
    let mut finished = Vec::new();
    for (index, job) in shell.export.jobs.iter().enumerate() {
        match job.result.try_recv() {
            Ok(done) => finished.push((index, done)),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => finished.push((index, Done::Failed(tr("The export stopped before it finished").to_string()))),
        }
    }
    for (index, done) in finished.into_iter().rev() {
        shell.export.jobs.remove(index);
        finish(shell, done);
    }
}

/// Acts on what a worker made of an export.
fn finish(shell: &mut Shell, done: Done) {
    match done {
        Done::Optimize { before, result } => match result {
            Ok((bytes, report)) => {
                let after = bytes.len();
                let name = new_name(shell, "optimized");
                shell.open_bytes(name, bytes);
                shell.say(optimize_summary(before, after, &report));
            }
            Err(why) => shell.say(why),
        },
        Done::Reduced { before, result } => match result {
            Ok((bytes, merged, refused)) => {
                let after = bytes.len();
                let name = new_name(shell, "reduced");
                shell.open_bytes(name, bytes);
                shell.say(reduce_summary(before, after, merged, refused));
            }
            Err(why) => shell.say(why),
        },
        Done::Audit(rows) => {
            shell.export.audit.rows = rows;
            shell.export.audit.busy = false;
        }
        Done::Words(result) => {
            shell.export.words.busy = false;
            match result {
                Ok(report) => {
                    shell.export.words.report = Some(report);
                    shell.export.words.error = None;
                }
                Err(why) => {
                    shell.export.words.report = None;
                    shell.export.words.error = Some(why);
                }
            }
        }
        Done::Failed(why) => shell.say(why),
    }
}

/// Prints the document: a print-ready PDF is written and handed to the system.
fn print_document(shell: &mut Shell) {
    let Some(id) = shell.active_id() else {
        shell.say(tr("Open a document first"));
        return;
    };
    let state = shell.export.print.clone();
    let settings = match print_settings(shell, &state) {
        Ok(settings) => settings,
        Err(why) => {
            shell.say(why);
            return;
        }
    };
    match shell.session.print_pdf(id, &settings) {
        Ok(bytes) => write_print(shell, id, &bytes),
        Err(why) => shell.say(why.to_string()),
    }
}

/// The print settings the dialog asks for.
fn print_settings(shell: &Shell, state: &Print) -> Result<print::Settings, String> {
    let count = page_count(shell);
    let pages = tools::parse_pages(&state.pages, count).ok_or(tr("That page range is not in this document"))?;
    if pages.is_empty() {
        return Err(tr("There is no page to print").to_string());
    }
    let paper = print::PAPERS.get(state.paper).map_or((612.0, 792.0), |paper| paper.1);
    let mut settings = print::Settings {
        pages,
        paper,
        orientation: state.orientation,
        layout: print_layout(state.layout, state.scale),
        content: state.content,
        raster: None,
        crops: Vec::new(),
        area: None,
    };
    if state.raster {
        settings.raster = Some(print::Raster { dpi: f64::from(state.dpi), grayscale: state.grayscale, colour: None });
    }
    settings.crops = crop_settings(shell, &settings, state)?;
    settings.area = area_setting(&settings.pages, state)?;
    Ok(settings)
}

/// The layout the dialog asks for, as the engine's own.
fn print_layout(layout: Layout, scale: f64) -> print::Layout {
    match layout {
        Layout::Fit => print::Layout::Size(print::SizeMode::Fit),
        Layout::Actual => print::Layout::Size(print::SizeMode::Actual),
        Layout::Shrink => print::Layout::Size(print::SizeMode::Shrink),
        Layout::Custom => print::Layout::Size(print::SizeMode::Custom(scale)),
        Layout::Multiple(per_sheet) => print::Layout::multiple(per_sheet),
        Layout::Booklet => print::Layout::Booklet { subset: print::BookletSubset::BothSides, binding: print::Binding::Left, creep: 0.0 },
        Layout::Poster => print::Layout::Poster { scale: 100.0, overlap: 0.0, cut_marks: false },
        Layout::Label => print::Layout::Label { flip: false },
    }
}

/// The box every page is cut to, for a sheet of labels.
fn crop_settings(shell: &Shell, settings: &print::Settings, state: &Print) -> Result<Vec<Option<print::Crop>>, String> {
    if !matches!(settings.layout, print::Layout::Label { .. }) {
        return Ok(Vec::new());
    }
    if state.crop.trim().is_empty() {
        return Ok(Vec::new());
    }
    let rect = rectangle(&state.crop).ok_or(tr("The crop is written as x0,y0,x1,y1"))?;
    let Some(id) = shell.active_id() else { return Ok(Vec::new()) };
    let upright = shell.session.print_text_up(id, &settings.pages);
    Ok(settings
        .pages
        .iter()
        .enumerate()
        .map(|(index, _)| Some(print::Crop { rect, text_up: upright.get(index).copied().unwrap_or(false) }))
        .collect())
}

/// The area of the page to print, when one is given.
fn area_setting(pages: &[usize], state: &Print) -> Result<Option<[f64; 4]>, String> {
    if state.area.trim().is_empty() {
        return Ok(None);
    }
    let rect = rectangle(&state.area).ok_or(tr("The area is written as x0,y0,x1,y1"))?;
    if pages.len() != 1 {
        return Err(tr("Only one page can be printed from an area").to_string());
    }
    Ok(Some(rect))
}

/// Writes the print-ready PDF and hands it to the system.
fn write_print(shell: &mut Shell, id: DocId, bytes: &[u8]) {
    let Some(doc) = shell.session.get(id) else { return };
    let path = files::temp_path(&format!("{}-print.pdf", stem_of(&doc.name)));
    if let Err(why) = files::write(&path, bytes) {
        shell.say(why);
        return;
    }
    let where_ = path.display().to_string();
    match files::open_in_system(&path) {
        Ok(()) => shell.say(fill("Wrote the print-ready PDF to {} and opened it; nothing was sent to a printer", &[&where_])),
        Err(why) => shell.say(fill("Wrote the print-ready PDF to {}, but it could not be opened: {}", &[&where_, &why])),
    }
}

/// Opens the image export dialog, on the pages the page commands would work on.
fn open_image(shell: &mut Shell) {
    if !may_copy(shell) {
        return;
    }
    let pages = tools::target_pages(shell);
    shell.export.image.pages = tools::range_text(&pages);
    shell.export.image.open = true;
}

/// The image export dialog: which pages, at what resolution, in what format.
fn image_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !shell.export.image.open {
        return;
    }
    if !ui.is_dialog_open(IMAGE_KEY) {
        ui.open_dialog(IMAGE_KEY);
    }
    let count = page_count(shell);
    let mut state = shell.export.image.clone();
    let mut answer = Answer::Keep;
    ui.dialog(IMAGE_KEY).title(tr("Export to image")).children(|ui| {
        draw_image(ui, &mut state, count, &mut answer);
    });
    if ui.dialog_dismissed(IMAGE_KEY) {
        answer = Answer::Cancel;
    }
    shell.export.image = state;
    match answer {
        Answer::Keep => {}
        Answer::Cancel => {
            shell.export.image.open = false;
            ui.close_dialog(IMAGE_KEY);
        }
        Answer::Apply => {
            shell.export.image.open = false;
            ui.close_dialog(IMAGE_KEY);
            ask_images(shell);
        }
    }
}

/// The fields of the image export dialog.
fn draw_image(ui: &mut Ui<'_>, state: &mut Image, count: usize, answer: &mut Answer) {
    ui.column().w(400.0).gap(8.0).children(|ui| {
        ui.text(tr("Pages")).muted();
        ui.text_input(&mut state.pages).placeholder(tr("all")).w_fill();
        ui.text(fill("The document has {} pages.", &[&count])).muted();
        ui.text(tr("Resolution (pixels per inch)")).muted();
        ui.number_input(&mut state.dpi, 18..=1200);
        ui.text(tr("Format")).muted();
        let formats: Vec<(Format, &str)> = FORMATS.iter().map(|(format, label)| (*format, tr(label))).collect();
        ui.select(&mut state.format, &formats).w_fill();
        if state.format == Format::Jpeg {
            ui.text(tr("Quality")).muted();
            ui.number_input(&mut state.quality, 1..=100);
        }
        ui.text(tr("One file per page, named after the document.")).muted();
        buttons(ui, answer, tr("Export"));
    });
}

/// Prepares the image export and asks where to write it.
fn ask_images(shell: &mut Shell) {
    let count = page_count(shell);
    let state = shell.export.image.clone();
    let Some(pages) = tools::parse_pages(&state.pages, count) else {
        shell.say(tr("That page range is not in this document"));
        return;
    };
    if pages.is_empty() {
        shell.say(tr("There is no page to export"));
        return;
    }
    let format = state.format.image(state.quality);
    shell.export.pending = Some(Pending::Images { pages, dpi: f64::from(state.dpi), format });
    ask_where(shell, state.format.extension());
}

/// Opens the text export dialog, on the pages the page commands would work on.
fn open_text(shell: &mut Shell) {
    if !may_copy(shell) {
        return;
    }
    let pages = tools::target_pages(shell);
    shell.export.text.pages = tools::range_text(&pages);
    shell.export.text.open = true;
}

/// The text export dialog: which pages.
fn text_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !shell.export.text.open {
        return;
    }
    if !ui.is_dialog_open(TEXT_KEY) {
        ui.open_dialog(TEXT_KEY);
    }
    let count = page_count(shell);
    let mut state = shell.export.text.clone();
    let mut answer = Answer::Keep;
    ui.dialog(TEXT_KEY).title(tr("Export to text")).children(|ui| {
        draw_text(ui, &mut state, count, &mut answer);
    });
    if ui.dialog_dismissed(TEXT_KEY) {
        answer = Answer::Cancel;
    }
    shell.export.text = state;
    match answer {
        Answer::Keep => {}
        Answer::Cancel => {
            shell.export.text.open = false;
            ui.close_dialog(TEXT_KEY);
        }
        Answer::Apply => {
            shell.export.text.open = false;
            ui.close_dialog(TEXT_KEY);
            ask_text(shell);
        }
    }
}

/// The fields of the text export dialog.
fn draw_text(ui: &mut Ui<'_>, state: &mut Text, count: usize, answer: &mut Answer) {
    ui.column().w(400.0).gap(8.0).children(|ui| {
        ui.text(tr("Pages")).muted();
        ui.text_input(&mut state.pages).placeholder(tr("all")).w_fill();
        ui.text(fill("The document has {} pages.", &[&count])).muted();
        ui.text(tr("Plain text in reading order; the pages are separated by form feeds.")).muted();
        buttons(ui, answer, tr("Export"));
    });
}

/// Prepares the text export and asks where to write it.
fn ask_text(shell: &mut Shell) {
    let count = page_count(shell);
    let state = shell.export.text.clone();
    let Some(pages) = tools::parse_pages(&state.pages, count) else {
        shell.say(tr("That page range is not in this document"));
        return;
    };
    if pages.is_empty() {
        shell.say(tr("There is no page to export"));
        return;
    }
    shell.export.pending = Some(Pending::Text { pages });
    ask_where(shell, "txt");
}

/// Asks for the file an export is written to.
fn ask_where(shell: &mut Shell, extension: &str) {
    let Some(name) = export_name(shell, extension) else { return };
    shell.export.ask = Some(Ask { suggested: name, extension: extension.to_string() });
}

/// Asks where the document is written as a Word, PowerPoint, HTML or RTF file.
fn ask_office(shell: &mut Shell, ui: &mut Ui<'_>, format: OfficeFormat) {
    if !may_copy(shell) {
        return;
    }
    let Some(name) = export_name(shell, format.extension()) else { return };
    shell.export.pending = Some(Pending::Office { format });
    files::ask_export(ui, &name, format.extension());
}

/// Writes the pages as image files.
fn write_images(shell: &mut Shell, path: &Path, pages: &[usize], dpi: f64, format: ImageFormat) {
    let Some(source) = export_source(shell) else { return };
    let extension = format.extension();
    let mut exporter = Exporter::from_source(source);
    if pages.len() == 1 {
        match exporter.image(pages[0], dpi, format) {
            Ok(bytes) => write_file(shell, &named(path, extension), &bytes, tr("the image")),
            Err(why) => shell.say(fill("The export stopped: {}", &[&why])),
        }
        return;
    }
    let folder = path.parent().unwrap_or_else(|| Path::new(""));
    let stem = path.file_stem().map_or_else(|| "page".to_string(), |stem| stem.to_string_lossy().into_owned());
    let result = exporter.images(pages, dpi, format, |page, bytes| {
        let target = folder.join(format!("{stem}_page_{}.{extension}", page + 1));
        files::write(&target, &bytes)
    });
    match result {
        Ok(()) => shell.say(fill("Wrote {} image files next to {}", &[&pages.len(), &path.display()])),
        Err(why) => shell.say(fill("The export stopped: {}", &[&why])),
    }
}

/// Writes the text of the pages.
fn write_text(shell: &mut Shell, path: &Path, pages: &[usize]) {
    let Some(source) = export_source(shell) else { return };
    let mut exporter = Exporter::from_source(source);
    match exporter.text_of(pages) {
        Ok(text) => write_file(shell, &named(path, "txt"), text.as_bytes(), tr("the text")),
        Err(why) => shell.say(fill("The export stopped: {}", &[&why])),
    }
}

/// Writes the document as a Word, PowerPoint, HTML or RTF file.
fn write_office(shell: &mut Shell, path: &Path, format: OfficeFormat) {
    let Some(doc) = shell.active_doc() else { return };
    let exported = doc.export_office_checked(format);
    let target = named(path, format.extension());
    if let Err(why) = files::write(&target, &exported.bytes) {
        shell.say(why);
        return;
    }
    let mut message = fill("Wrote the {} file to {}", &[&office_name(format), &target.display()]);
    if !exported.truncated_pages.is_empty() {
        message.push_str(&fill("; {} page(s) were left out", &[&exported.truncated_pages.len()]));
    }
    shell.say(message);
}

/// What the office formats are called.
fn office_name(format: OfficeFormat) -> &'static str {
    match format {
        OfficeFormat::Docx => "Word",
        OfficeFormat::Pptx => "PowerPoint",
        OfficeFormat::Html | OfficeFormat::HtmlSimple => "HTML",
        OfficeFormat::Rtf => "RTF",
        OfficeFormat::Markdown => "Markdown",
    }
}

/// Writes a file and says where it went.
fn write_file(shell: &mut Shell, path: &Path, bytes: &[u8], what: &str) {
    match files::write(path, bytes) {
        Ok(()) => shell.say(fill("Wrote {} to {}", &[&what, &path.display()])),
        Err(why) => shell.say(why),
    }
}

// ---- optimizing -----------------------------------------------------------------------------

/// Reduces the file size and opens the result as a new document.
fn reduce(shell: &mut Shell) {
    let Some(id) = shell.active_id() else {
        shell.say(tr("Open a document first"));
        return;
    };
    let Some(before) = shell.session.get(id).map(|doc| doc.bytes.len()) else { return };
    let job = match shell.session.optimize_job(id, &optimize::Settings::default(), &[]) {
        Ok(job) => job,
        Err(why) => {
            shell.say(why.to_string());
            return;
        }
    };
    shell.say(tr("Reducing…"));
    start(shell, move || match job.run(|_| true) {
        Ok((bytes, report)) => Done::Reduced { before, result: Ok((bytes, report.merged, report.optimize.images_refused)) },
        Err(why) => Done::Reduced { before, result: Err(why.to_string()) },
    });
}

/// What the reduction did.
fn reduce_summary(before: usize, after: usize, merged: usize, refused: usize) -> String {
    let mut message = if after < before {
        fill(
            "Reduced the file from {} to {} ({} saved); {} identical objects were merged",
            &[&files::file_size(before), &files::file_size(after), &files::file_size(before - after), &merged],
        )
    } else {
        fill(
            "The reduced copy is {}; the original was {}; {} identical objects were merged",
            &[&files::file_size(after), &files::file_size(before), &merged],
        )
    };
    if refused > 0 {
        message.push_str(&fill("; {} image(s) were left as they are", &[&refused]));
    }
    message
}

/// Opens the advanced optimization dialog.
fn open_optimize(shell: &mut Shell) {
    if shell.active_id().is_none() {
        shell.say(tr("Open a document first"));
        return;
    }
    shell.export.optimize.open = true;
}

/// The advanced optimization dialog: what the copy is made of.
fn optimize_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !shell.export.optimize.open {
        return;
    }
    if !ui.is_dialog_open(OPTIMIZE_KEY) {
        ui.open_dialog(OPTIMIZE_KEY);
    }
    let mut state = shell.export.optimize.clone();
    let mut answer = Answer::Keep;
    let preset = state.preset;
    ui.dialog(OPTIMIZE_KEY).title(tr("Optimize PDF")).children(|ui| {
        draw_optimize(ui, &mut state, &mut answer);
    });
    if ui.dialog_dismissed(OPTIMIZE_KEY) {
        answer = Answer::Cancel;
    }
    if state.preset != preset {
        state = Optimize::of(&state.preset.settings());
        state.open = true;
    }
    shell.export.optimize = state;
    match answer {
        Answer::Keep => {}
        Answer::Cancel => {
            shell.export.optimize.open = false;
            ui.close_dialog(OPTIMIZE_KEY);
        }
        Answer::Apply => {
            shell.export.optimize.open = false;
            ui.close_dialog(OPTIMIZE_KEY);
            optimize_document(shell);
        }
    }
}

/// The fields of the advanced optimization dialog.
fn draw_optimize(ui: &mut Ui<'_>, state: &mut Optimize, answer: &mut Answer) {
    ui.column().w(460.0).gap(8.0).children(|ui| {
        ui.scroll().h(400.0).w(440.0).children(|ui| {
            ui.text(tr("Preset")).muted();
            let presets: Vec<(optimize::Preset, &str)> = PRESETS.iter().map(|(preset, label)| (*preset, tr(label))).collect();
            ui.select(&mut state.preset, &presets).w_fill();
            ui.text(tr("Images")).muted();
            ui.checkbox(&mut state.downsample, tr("Resample the images that are too large"));
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text(tr("Down to")).muted().w(150.0);
                ui.number_input(&mut state.target_ppi, 24..=600);
                ui.text(tr("pixels per inch")).muted();
            });
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text(tr("Above")).muted().w(150.0);
                ui.number_input(&mut state.above_ppi, 24..=1200);
                ui.text(tr("pixels per inch")).muted();
            });
            ui.checkbox(&mut state.merge_fragments, tr("Put the pieces of a page picture back together"));
            ui.text(tr("Discard")).muted();
            ui.checkbox(&mut state.discard_thumbnails, tr("Page thumbnails"));
            ui.checkbox(&mut state.discard_alternate_images, tr("Images a page does not draw"));
            ui.checkbox(&mut state.discard_tags, tr("Tags"));
            ui.checkbox(&mut state.discard_search_index, tr("The search index"));
            ui.checkbox(&mut state.discard_print_settings, tr("The print settings"));
            ui.checkbox(&mut state.discard_form_actions, tr("The form actions"));
            ui.checkbox(&mut state.discard_external_refs, tr("Links and bookmarks that open another document"));
            ui.text(tr("Clean up")).muted();
            ui.checkbox(&mut state.object_streams, tr("Pack the objects into compressed object streams"));
            ui.checkbox(&mut state.flate_unencoded, tr("Compress the streams that are stored plain"));
            ui.checkbox(&mut state.lzw_to_flate, tr("Replace the LZW compression with Flate"));
            ui.checkbox(&mut state.remove_invalid_links, tr("Links and bookmarks that point nowhere"));
            ui.checkbox(&mut state.remove_unreferenced_dests, tr("Destinations nothing refers to"));
        });
        buttons(ui, answer, tr("Optimize"));
    });
}

/// Optimizes the document on a worker, and opens the copy when it is ready.
fn optimize_document(shell: &mut Shell) {
    let Some(id) = shell.active_id() else {
        shell.say(tr("Open a document first"));
        return;
    };
    let before = shell.session.get(id).map_or(0, |doc| doc.bytes.len());
    let settings = shell.export.optimize.settings();
    let job = match shell.session.optimize_job(id, &settings, &[]) {
        Ok(job) => job,
        Err(why) => {
            shell.say(why.to_string());
            return;
        }
    };
    shell.say(tr("Optimizing…"));
    start(shell, move || match job.run(|_| true) {
        Ok((bytes, report)) => Done::Optimize { before, result: Ok((bytes, report)) },
        Err(why) => Done::Optimize { before, result: Err(why.to_string()) },
    });
}

/// What the optimization did.
fn optimize_summary(before: usize, after: usize, report: &OptimizeReport) -> String {
    let done = &report.optimize;
    let mut message = fill(
        "Optimized the file: {} image(s) read, {} resampled, {} recompressed, {} object(s) merged",
        &[&done.images, &done.images_resampled, &done.images_recompressed, &report.merged],
    );
    if before > 0 {
        message.push_str(&fill("; the copy is {} (the original was {})", &[&files::file_size(after), &files::file_size(before)]));
    }
    if done.images_refused > 0 {
        message.push_str(&fill("; {} image(s) were left as they are", &[&done.images_refused]));
    }
    if done.thumbnails > 0 {
        message.push_str(&fill("; {} thumbnail(s) dropped", &[&done.thumbnails]));
    }
    if !report.discarded.is_empty() {
        let count: usize = report.discarded.iter().map(|(_, count)| count).sum();
        message.push_str(&fill("; {} hidden item(s) discarded", &[&count]));
    }
    message
}

/// Opens the space audit of the document; the measurement itself runs on a worker.
fn open_audit(shell: &mut Shell) {
    let Some(doc) = shell.active_doc() else {
        shell.say(tr("Open a document first"));
        return;
    };
    let job = doc.space_audit_job();
    shell.export.audit = Audit { open: true, rows: Vec::new(), busy: true };
    start(shell, move || {
        Done::Audit(
            job.run().into_iter().map(|use_| Row { label: use_.category.label().to_string(), bytes: use_.bytes, percent: use_.percent }).collect(),
        )
    });
}

/// The space audit: what each kind of content takes.
fn audit_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !shell.export.audit.open {
        return;
    }
    if !ui.is_dialog_open(AUDIT_KEY) {
        ui.open_dialog(AUDIT_KEY);
    }
    let rows = shell.export.audit.rows.clone();
    let busy = shell.export.audit.busy;
    let mut answer = Answer::Keep;
    ui.dialog(AUDIT_KEY).title(tr("Space usage")).children(|ui| {
        draw_audit(ui, &rows, busy, &mut answer);
    });
    if ui.dialog_dismissed(AUDIT_KEY) {
        answer = Answer::Cancel;
    }
    if answer == Answer::Cancel {
        shell.export.audit.open = false;
        ui.close_dialog(AUDIT_KEY);
    }
}

/// The rows of the space audit.
fn draw_audit(ui: &mut Ui<'_>, rows: &[Row], busy: bool, answer: &mut Answer) {
    ui.column().w(420.0).gap(8.0).children(|ui| {
        if busy {
            ui.text(tr("Measuring…")).muted();
        } else if rows.is_empty() {
            ui.text(tr("Nothing to show: this document cannot be read for editing.")).muted();
        } else {
            ui.scroll().h(320.0).w(400.0).children(|ui| {
                ui.list(rows.len()).row_height(24.0).fill().show(|ui, row| {
                    let row = &rows[row];
                    ui.row().w_fill().gap(8.0).children(|ui| {
                        ui.text(row.label.as_str()).w(200.0);
                        ui.text(files::file_size(row.bytes as usize)).tabular_nums(true).w(80.0);
                        ui.text(format!("{:.1}%", row.percent)).tabular_nums(true);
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

// ---- the word count -------------------------------------------------------------------------

/// Opens the word count of the document.
fn open_words(shell: &mut Shell) {
    if shell.active_id().is_none() {
        shell.say(tr("Open a document first"));
        return;
    }
    shell.export.words.open = true;
    count_words(shell);
}

/// Counts the words of the document on a worker.
fn count_words(shell: &mut Shell) {
    let Some(source) = export_source(shell) else { return };
    let pages: Vec<usize> = if shell.export.words.current_page { vec![current_page(shell)] } else { (0..source.pages).collect() };
    let options = word_count::Options {
        exclude_tables: shell.export.words.exclude_tables,
        exclude_code: shell.export.words.exclude_code,
        exclude_images: shell.export.words.exclude_images,
    };
    shell.export.words.report = None;
    shell.export.words.error = None;
    shell.export.words.busy = true;
    start(shell, move || Done::Words(word_count::count(source, &pages, options, |_| true)));
}

/// The word count dialog: what is counted, and what was counted.
fn words_dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    if !shell.export.words.open {
        return;
    }
    if !ui.is_dialog_open(WORDS_KEY) {
        ui.open_dialog(WORDS_KEY);
    }
    let mut state = shell.export.words.clone();
    let mut answer = Answer::Keep;
    let mut changed = false;
    ui.dialog(WORDS_KEY).title(tr("Word count")).children(|ui| {
        draw_words(ui, &mut state, &mut changed, &mut answer);
    });
    if ui.dialog_dismissed(WORDS_KEY) {
        answer = Answer::Cancel;
    }
    shell.export.words = state;
    if answer == Answer::Cancel {
        shell.export.words.open = false;
        ui.close_dialog(WORDS_KEY);
    } else if changed {
        count_words(shell);
    }
}

/// The fields and the result of the word count dialog.
fn draw_words(ui: &mut Ui<'_>, state: &mut Words, changed: &mut bool, answer: &mut Answer) {
    ui.column().w(400.0).gap(8.0).children(|ui| {
        if ui.checkbox(&mut state.current_page, tr("Current page only")).changed() {
            *changed = true;
        }
        if ui.checkbox(&mut state.exclude_tables, tr("Exclude tagged tables")).changed() {
            *changed = true;
        }
        if ui.checkbox(&mut state.exclude_code, tr("Exclude tagged code blocks")).changed() {
            *changed = true;
        }
        if ui.checkbox(&mut state.exclude_images, tr("Exclude image and OCR text")).changed() {
            *changed = true;
        }
        ui.text(tr("The exclusions use the PDF tags; untagged tables and code stay in.")).muted();
        draw_counts(ui, state);
        ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
            if ui.button(tr("Close")).clicked() {
                *answer = Answer::Cancel;
            }
        });
    });
}

/// The figures of the last count.
fn draw_counts(ui: &mut Ui<'_>, state: &Words) {
    if let Some(why) = &state.error {
        ui.alert(why.clone());
        return;
    }
    if state.busy {
        ui.text(tr("Counting…")).muted();
        return;
    }
    let Some(report) = &state.report else { return };
    for (label, value) in [
        (tr("Words"), report.total.words),
        (tr("Characters"), report.total.characters),
        (tr("Characters without spaces"), report.total.characters_without_spaces),
        (tr("Pages counted"), report.pages.len()),
    ] {
        ui.row().w_fill().gap(8.0).children(|ui| {
            ui.text(label).muted().w(220.0);
            ui.text(value.to_string()).tabular_nums(true);
        });
    }
    if report.pages_without_text > 0 {
        ui.text(fill("{} page(s) hold no countable text; a scan needs OCR first.", &[&report.pages_without_text])).muted();
    }
    if report.unclassified_structure {
        ui.text(tr("Some content could not be classified safely and was kept in the count.")).muted();
    }
}

// ---- the helpers ----------------------------------------------------------------------------

/// Whether the active document lets its content be copied out of it.
fn may_copy(shell: &mut Shell) -> bool {
    let Some(id) = shell.active_id() else {
        shell.say(tr("Open a document first"));
        return false;
    };
    let Some(doc) = shell.session.get(id) else { return false };
    if let Err(why) = doc.check_copying() {
        shell.say(why.to_string());
        return false;
    }
    true
}

/// How many pages the active document has.
fn page_count(shell: &Shell) -> usize {
    shell.active_doc().map_or(0, |doc| doc.info.pages.len())
}

/// The size of the page the view is on, in points.
fn page_size(shell: &Shell) -> (f32, f32) {
    let page = current_page(shell);
    shell.active_doc().and_then(|doc| doc.info.pages.get(page)).map_or((0.0, 0.0), |info| (info.width, info.height))
}

/// The page the view is on.
fn current_page(shell: &Shell) -> usize {
    shell.active.and_then(|index| shell.tabs.get(index)).map_or(0, |tab| tab.view.page)
}

/// What an export reads: the document as it is shown.
fn export_source(shell: &Shell) -> Option<ExportSource> {
    Some(shell.active_doc()?.export_source())
}

/// The name an export is suggested under: the document's, with another extension.
fn export_name(shell: &Shell, extension: &str) -> Option<String> {
    let doc = shell.active_doc()?;
    Some(files::with_extension(&doc.name, extension))
}

/// The name a new document gets: the active document's, with a word in it.
fn new_name(shell: &Shell, word: &str) -> String {
    let stem = shell.active_doc().map_or_else(|| "document".to_string(), |doc| stem_of(&doc.name));
    format!("{stem} ({word}).pdf")
}

/// A file name without its extension.
fn stem_of(name: &str) -> String {
    Path::new(name).file_stem().map_or_else(|| "document".to_string(), |stem| stem.to_string_lossy().into_owned())
}

/// The path a file is written to, with the extension the format asks for.
fn named(path: &Path, extension: &str) -> PathBuf {
    if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case(extension)) {
        return path.to_path_buf();
    }
    path.with_extension(extension)
}

/// A rectangle written as "x0,y0,x1,y1".
fn rectangle(text: &str) -> Option<[f64; 4]> {
    let mut parts = text.split(',').map(str::trim);
    let x0 = parts.next()?.parse::<f64>().ok()?;
    let y0 = parts.next()?.parse::<f64>().ok()?;
    let x1 = parts.next()?.parse::<f64>().ok()?;
    let y1 = parts.next()?.parse::<f64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some([x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rectangle_is_read_in_any_order() {
        assert_eq!(rectangle("10,20,30,40"), Some([10.0, 20.0, 30.0, 40.0]));
        assert_eq!(rectangle(" 30 , 40 , 10 , 20 "), Some([10.0, 20.0, 30.0, 40.0]));
        assert_eq!(rectangle("10,20,30"), None);
        assert_eq!(rectangle("10,20,30,40,50"), None);
        assert_eq!(rectangle("a,b,c,d"), None);
        assert_eq!(rectangle(""), None);
    }

    #[test]
    fn a_format_writes_the_extension_it_names() {
        assert_eq!(Format::Png.image(80), ImageFormat::Png);
        assert_eq!(Format::Jpeg.image(80), ImageFormat::Jpeg { quality: 80 });
        assert_eq!(Format::Jpeg.image(200), ImageFormat::Jpeg { quality: 100 });
        assert_eq!(Format::Tiff.image(80), ImageFormat::Tiff);
        assert_eq!(Format::Jpeg.extension(), "jpg");
        assert_eq!(Format::Tiff.extension(), "tif");
    }

    #[test]
    fn a_layout_becomes_the_engine_s_own() {
        assert!(matches!(print_layout(Layout::Fit, 100.0), print::Layout::Size(print::SizeMode::Fit)));
        assert!(matches!(print_layout(Layout::Custom, 62.5), print::Layout::Size(print::SizeMode::Custom(62.5))));
        assert!(matches!(print_layout(Layout::Multiple(4), 100.0), print::Layout::Multiple { per_sheet: 4, .. }));
        assert!(matches!(print_layout(Layout::Label, 100.0), print::Layout::Label { .. }));
    }

    #[test]
    fn an_export_keeps_the_extension_it_already_has() {
        assert_eq!(named(Path::new("report.png"), "png"), PathBuf::from("report.png"));
        assert_eq!(named(Path::new("report"), "png"), PathBuf::from("report.png"));
        assert_eq!(named(Path::new("report.pdf"), "png"), PathBuf::from("report.png"));
    }

    #[test]
    fn the_optimization_choices_describe_the_settings() {
        let settings = optimize::Settings::default();
        let state = Optimize::of(&settings);
        assert!(state.downsample);
        assert_eq!(state.target_ppi, 150);
        assert_eq!(state.above_ppi, 225);
        assert!(state.merge_fragments);
        assert!(state.discard_thumbnails);
        let back = state.settings();
        assert_eq!(back.color.target_ppi, 150.0);
        assert_eq!(back.gray.above_ppi, 225.0);
        assert!(back.object_streams);
    }

    #[test]
    fn the_reduction_says_how_much_was_saved() {
        assert!(reduce_summary(2048, 1024, 3, 0).contains(&files::file_size(1024)));
        assert!(reduce_summary(1024, 2048, 3, 0).contains(&files::file_size(1024)));
        assert!(reduce_summary(2048, 1024, 3, 2).contains(&fill("; {} image(s) were left as they are", &[&2])));
    }

    #[test]
    fn the_area_needs_a_single_page() {
        let state = Print { area: "1,2,3,4".to_string(), ..Print::default() };
        assert_eq!(area_setting(&[0], &state), Ok(Some([1.0, 2.0, 3.0, 4.0])));
        assert!(area_setting(&[0, 1], &state).is_err());
        let empty = Print::default();
        assert_eq!(area_setting(&[0, 1], &empty), Ok(None));
    }
}
