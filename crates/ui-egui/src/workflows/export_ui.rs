//! Export a PDF ▸ Image (PNG, JPEG, TIFF) and Text (Acrobat's Export a PDF tool, first formats).
//!
//! The export runs as a job and reports progress in the notice bar; the files go through the host's
//! file service, which downloads them on the web.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft::host::queue::Priority;
use craft::host::{PickRequest, WriteIntent};
use craft::pages::ui::range::{PageRangeChoices, PageRangeOptions};
use craft::pages::{PageRange, PageScope, parse_pages};
use craft::theme::variant::Tone;
use craft::ui::contract::{Bind, Politeness, Show as _};
use craft::ui::dialog::{DialogResult, dialog_id};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, Param, ParamDialog, ParamKind};
use craft::ui::runtime::env::Label;
use craft::ui::value_drag::SliderScale;
use pdfcraft_engine::export::{ExportSource, Exporter, ImageFormat};

use super::job_count::JobCount;
use crate::PdfCraftApp;
use crate::notices::{self, ProgressKey, ProgressNotice};

/// The queue of exports, keyed by document, each answering with its summary line.
pub(crate) type ExportJobs = craft::host::queue::JobQueue<crate::DocId, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportKind {
    Image,
    Text,
    /// Export all images: the images pages use, as files.
    AllImages,
}

impl ExportKind {
    const ALL: [ExportKind; 3] = [ExportKind::Image, ExportKind::Text, ExportKind::AllImages];

    /// The dialog's key: the command that opens it. Each kind has its own so a result says which it answers.
    fn key(self) -> &'static str {
        match self {
            ExportKind::Image => "export.image",
            ExportKind::Text => "export.text",
            ExportKind::AllImages => "export.all_images",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportDraft {
    pub dpi: f64,
    pub range: PageRange,
    /// Page numbers and ranges as typed ("2, 4, 6-9"), taken instead of `range` when the dialog lists pages.
    pub list: Option<String>,
    pub format: ImageFormat,
    /// Export all images ▸ skip images with fewer pixels than this on their shorter side.
    pub min_side: u32,
}

impl Default for ExportDraft {
    fn default() -> Self {
        Self { dpi: 150.0, range: PageRange::default(), list: None, format: ImageFormat::Png, min_side: 0 }
    }
}

impl ExportDraft {
    /// Takes the page choice from the dialog's values.
    fn read_pages(&mut self, fields: &DialogFields) {
        if let Some(range) = PageRangeOptions::value(fields, "pages") {
            self.range = range;
        }
        self.list = (fields.bool("listed") == Some(true)).then(|| fields.text("list").unwrap_or_default().to_owned());
    }

    /// The pages (0-based) to export; none while the list can't be read.
    fn pages(&self, count: usize, current: usize, selection: &[usize]) -> Vec<usize> {
        match &self.list {
            Some(list) => parse_pages(list, count).unwrap_or_default(),
            None => self.range.pages(count, current, selection),
        }
    }
}

/// The range a dialog opens on: the selected pages when there are any, as in Print and Rotate, else the last one.
fn opening_range(last: PageRange, selecting: bool) -> PageRange {
    match last.scope {
        _ if selecting => PageRange { scope: PageScope::Selection, ..PageRange::default() },
        PageScope::Selection => PageRange::default(),
        _ => last,
    }
}

const DPIS: [u32; 5] = [72, 96, 150, 300, 600];
const MIN_SIDES: [u32; 6] = [0, 16, 32, 64, 128, 256];
const DEFAULT_QUALITY: u8 = 85;

fn min_side_label(n: u32) -> String {
    if n == 0 { tl!("No limit").to_string() } else { crate::i18n::trn(crate::i18n::current(), u64::from(n), "{n} pixel", "{n} pixels") }
}

fn format_id(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg { .. } => "jpeg",
        ImageFormat::Tiff => "tiff",
    }
}

/// The dialog's rows for `kind` over a document of `count` pages; `selecting` offers the selected pages.
fn params(kind: ExportKind, count: usize, current: usize, selecting: bool) -> Vec<Param> {
    let mut rows = Vec::new();
    match kind {
        ExportKind::Image => {
            let dpis =
                DPIS.iter().map(|n| (n.to_string(), Label::from(crate::i18n::fmt(tl!("{dpi} pixels/inch"), &[("dpi", &n.to_string())])))).collect();
            rows.push(Param::new("dpi", tl!("Resolution"), ParamKind::choice(dpis, Some("150".into()))));
            let formats = ["png", "jpeg", "tiff"]
                .iter()
                .map(|id| {
                    let label = match *id {
                        "png" => ImageFormat::Png.label(),
                        "jpeg" => ImageFormat::Jpeg { quality: DEFAULT_QUALITY }.label(),
                        _ => ImageFormat::Tiff.label(),
                    };
                    (id.to_string(), Label::from(label))
                })
                .collect();
            rows.push(Param::new("format", tl!("Format"), ParamKind::choice(formats, Some("png".into()))));
            rows.push(
                Param::new("quality", tl!("Quality"), ParamKind::range(10.0, 100.0, f64::from(DEFAULT_QUALITY), SliderScale::Linear))
                    .decimals(0)
                    .visible_when("format", "jpeg"),
            );
        }
        ExportKind::AllImages => {
            let sides = MIN_SIDES.iter().map(|n| (n.to_string(), Label::from(min_side_label(*n)))).collect();
            rows.push(Param::new("min", tl!("Exclude images smaller than"), ParamKind::choice(sides, Some("0".into()))));
        }
        ExportKind::Text => {}
    }
    let choices = if selecting { PageRangeChoices::Selection } else { PageRangeChoices::Current };
    rows.push(Param::new("listed", tl!("Specify multiple page ranges"), ParamKind::bool(false)));
    rows.push(PageRangeOptions::param("pages", tl!("Pages"), count, current, choices).visible_when("listed", false));
    rows.push(Param::new("list", tl!("Page ranges"), ParamKind::text("")).visible_when("listed", true));
    rows
}

/// The dialog's opening values: the last used ones, and the pages of `range`.
fn fields_of(d: &ExportDraft, range: &PageRange) -> DialogFields {
    let mut fields = DialogFields::new();
    fields.set("dpi", FieldValue::Text((d.dpi as u32).to_string()));
    fields.set("format", FieldValue::Text(format_id(d.format).into()));
    if let ImageFormat::Jpeg { quality } = d.format {
        fields.set("quality", FieldValue::Number(f64::from(quality)));
    }
    fields.set("min", FieldValue::Text(d.min_side.to_string()));
    fields.set("pages", PageRangeOptions::field_value(range));
    fields
}

/// Opens the Export dialog for `kind` over the active document.
pub(crate) fn open(app: &mut PdfCraftApp, ctx: &egui::Context, kind: ExportKind) {
    let Some((i, id)) = app.active_ids() else { return };
    let count = app.session.get(id).map_or(0, |d| d.info.pages.len());
    let current = app.views[i].current();
    let selection = app.views[i].target_pages();
    let selecting = !app.views[i].selected.items.is_empty();
    let fields = fields_of(&app.export_draft, &opening_range(app.export_draft.range, selecting));
    let dialog = HostedParamDialog::new(ctx, kind.key(), fields, move |fields| {
        let mut chosen = ExportDraft::default();
        chosen.read_pages(fields);
        let usable = !chosen.pages(count, current, &selection).is_empty();
        let reason = match chosen.list {
            Some(_) => tl!("Enter valid page numbers or ranges within the document, for example 1-3, 5."),
            None => tl!("Choose at least one page."),
        };
        let (title, note) = match kind {
            ExportKind::Image => {
                let f = match fields.text("format") {
                    Some("jpeg") => ImageFormat::Jpeg { quality: DEFAULT_QUALITY },
                    Some("tiff") => ImageFormat::Tiff,
                    _ => ImageFormat::Png,
                };
                (tl!("Export to Image"), crate::i18n::fmt(tl!("One {f} file per page, named after the document."), &[("f", f.label())]))
            }
            ExportKind::Text => (tl!("Export to Text"), tl!("Plain text in reading order; pages are separated by form feeds.").to_string()),
            ExportKind::AllImages => (
                tl!("Export All Images"),
                tl!("Each image once, named after the document and page. JPEG images are saved unchanged; others as PNG.").to_string(),
            ),
        };
        ParamDialog::new(kind.key(), title, params(kind, count, current, selecting))
            .shaped(|dialog| dialog.roomy(true))
            .values(Bind::bound(fields))
            .ok_label(tl!("Export").into())
            .ok_enabled(usable)
            .ok_reason(reason.into())
            .below(move |ui, _| {
                if !usable {
                    Notice::new(Tone::Bad, reason).layout(NoticeLayout::Inline).announce(Politeness::Polite).show(ui);
                }
            })
            .footer_note(note)
    })
    .held_ok();
    crate::dialogs::host::open(app, dialog);
}

/// The kind of Export dialog on the host, if one is open.
#[cfg(test)]
pub(crate) fn open_kind(app: &PdfCraftApp) -> Option<ExportKind> {
    ExportKind::ALL.into_iter().find(|k| app.dialogs.get_by_id::<HostedParamDialog>(dialog_id(k.key())).is_some())
}

/// Answers a pressed Export: a list typed or pasted in the same pass as its Enter is only checked here. Without
/// pages the dialog stays open, and its notice says why.
fn answer_ok(app: &mut PdfCraftApp, kind: ExportKind) {
    let key = dialog_id(kind.key());
    let Some(pressed) = app.dialogs.get_mut_by_id::<HostedParamDialog>(key).and_then(|d| d.take_ok()) else { return };
    let mut chosen = ExportDraft::default();
    chosen.read_pages(&pressed.fields);
    let has_pages = app.active_ids().is_none_or(|(view, id)| {
        let (count, view) = (app.session.get(id).map_or(0, |d| d.info.pages.len()), &app.views[view]);
        !chosen.pages(count, view.current(), &view.target_pages()).is_empty()
    });
    let Some(dialog) = app.dialogs.get_mut_by_id::<HostedParamDialog>(key) else { return };
    if has_pages { dialog.answer_ok(Ok(())) } else { dialog.withdraw_ok() }
}

/// Takes what the Export dialogs answered this pass: OK stores the values and starts the export.
pub(crate) fn pass(ctx: &egui::Context, app: &mut PdfCraftApp) {
    for kind in ExportKind::ALL {
        answer_ok(app, kind);
        let Some(DialogResult::Ok(result)) = app.dialogs.take_by_id::<HostedParamDialog>(dialog_id(kind.key())) else { continue };
        let f = &result.fields;
        let d = &mut app.export_draft;
        d.read_pages(f);
        if let Some(dpi) = f.text("dpi").and_then(|t| t.parse::<f64>().ok()) {
            d.dpi = dpi;
        }
        if let Some(n) = f.text("min").and_then(|t| t.parse::<u32>().ok()) {
            d.min_side = n;
        }
        match f.text("format") {
            Some("jpeg") => {
                let quality = f.number("quality").unwrap_or(f64::from(DEFAULT_QUALITY)).clamp(10.0, 100.0).round() as u8;
                d.format = ImageFormat::Jpeg { quality };
            }
            Some("tiff") => d.format = ImageFormat::Tiff,
            Some(_) => d.format = ImageFormat::Png,
            None => {}
        }
        app.start_export(ctx, kind);
    }
}

/// Write the files (`name`, bytes) produced for `pages`, reporting progress.
struct ExportTask<'a> {
    src: ExportSource,
    kind: ExportKind,
    dpi: f64,
    format: ImageFormat,
    min_side: u32,
    pages: Vec<usize>,
    stem: String,
    status: &'a JobCount,
    lang: crate::i18n::Lang,
}

/// Run one export, handing each file it makes to `sink` by name, and return the message that
/// says how it went. The status shows how many pages are done while it runs.
fn run(task: ExportTask<'_>, mut sink: impl FnMut(&str, Vec<u8>) -> Result<(), String>) -> String {
    let ExportTask { src, kind, dpi, format, min_side, pages, stem, status, lang } = task;
    // Runs on a worker thread: messages are drawn in the UI's language.
    crate::i18n::set_current(lang);
    let total = pages.len();
    let set = |done: usize| status.set(done, total);
    if kind == ExportKind::AllImages {
        set(0);
        let out = match pdfcraft_engine::export::extract_images(&src, &pages, min_side) {
            Ok(o) => o,
            Err(e) => return crate::i18n::fmt(tl!("Export stopped: {e}"), &[("e", &e.to_string())]),
        };
        for (k, img) in out.images.iter().enumerate() {
            if let Err(e) = sink(&pdfcraft_engine::export::image_file_name(&stem, img, k + 1, src.pages, out.images.len()), img.data.clone()) {
                return crate::i18n::fmt(tl!("Export stopped: {e}"), &[("e", &e.to_string())]);
            }
        }
        let n = out.images.len();
        let mut msg = if n == 1 {
            crate::i18n::fmt(tl!("Exported 1 image"), &[])
        } else {
            crate::i18n::fmt(tl!("Exported {n} images"), &[("n", &n.to_string())])
        };
        if !out.skipped.is_empty() {
            msg.push_str(&crate::i18n::fmt(
                tl!(" ({s} not exported: {first})"),
                &[("s", &out.skipped.len().to_string()), ("first", &out.skipped[0].2)],
            ));
        }
        return msg;
    }
    let mut ex = Exporter::from_source(src);
    match kind {
        // Handled above.
        ExportKind::AllImages => String::new(),
        ExportKind::Image => {
            set(0);
            // Pages are drawn several at once and handed over in order: the progress counts the
            // pages written so far.
            let mut done = 0;
            let result = ex.images(&pages, dpi, format, |p, img| {
                sink(&format!("{stem}_page_{}.{}", p + 1, format.extension()), img)?;
                done += 1;
                set(done);
                Ok(())
            });
            if let Err(e) = result {
                return crate::i18n::fmt(tl!("Export stopped: {e}"), &[("e", &e.to_string())]);
            }
            let mut msg = if total == 1 {
                crate::i18n::fmt(tl!("Exported 1 image"), &[])
            } else {
                crate::i18n::fmt(tl!("Exported {n} images"), &[("n", &total.to_string())])
            };
            // Pages too large for the renderer at the chosen resolution are drawn at the most it
            // allows: say so, rather than leave a smaller image unexplained.
            let lowered: Vec<f64> = pages.iter().map(|p| ex.dpi_used(*p, dpi)).filter(|used| *used < dpi.clamp(18.0, 1200.0) - 0.5).collect();
            if let Some(lowest) = lowered.iter().copied().reduce(f64::min) {
                msg.push_str(&crate::i18n::fmt(
                    tl!(" ({n} at {dpi} dpi, the largest size they can be drawn at)"),
                    &[("n", &lowered.len().to_string()), ("dpi", &format!("{}", lowest.floor()))],
                ));
            }
            msg
        }
        ExportKind::Text => {
            set(0);
            match ex.text_of(&pages).and_then(|text| sink(&format!("{stem}.txt"), text.into_bytes())) {
                Ok(()) => {
                    if total == 1 {
                        crate::i18n::fmt(tl!("Exported the text of 1 page"), &[])
                    } else {
                        crate::i18n::fmt(tl!("Exported the text of {n} pages"), &[("n", &total.to_string())])
                    }
                }
                Err(e) => crate::i18n::fmt(tl!("Export stopped: {e}"), &[("e", &e.to_string())]),
            }
        }
    }
}

/// Choose the starting folder for an export picker (#9214):
/// 1. the folder picked for an export of `doc_path` earlier in this run (if it still exists);
/// 2. `doc_path`'s own folder (if it exists on disk);
/// 3. `fallback` (whatever unsaved/new documents fall back to).
pub(crate) fn export_start_folder(doc_path: Option<&Path>, session_folders: &HashMap<PathBuf, PathBuf>, fallback: Option<&Path>) -> Option<PathBuf> {
    export_start_folder_with(doc_path, session_folders, fallback, Path::is_dir)
}

fn export_start_folder_with(
    doc_path: Option<&Path>,
    session_folders: &HashMap<PathBuf, PathBuf>,
    fallback: Option<&Path>,
    dir_exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if let Some(doc_path) = doc_path {
        if let Some(remembered) = session_folders.get(doc_path).filter(|d| !d.as_os_str().is_empty() && dir_exists(d)) {
            return Some(remembered.clone());
        }
        if let Some(parent) = doc_path.parent().filter(|d| !d.as_os_str().is_empty() && dir_exists(d)) {
            return Some(parent.to_path_buf());
        }
    }
    fallback.filter(|d| !d.as_os_str().is_empty() && dir_exists(d)).map(Path::to_path_buf)
}

impl PdfCraftApp {
    /// Remember `dir` as the export folder for `doc_path` for the rest of this run (never saved to prefs).
    pub(crate) fn remember_export_folder(&mut self, doc_path: PathBuf, dir: PathBuf) {
        if !dir.as_os_str().is_empty() {
            self.export_folders.insert(doc_path, dir);
        }
    }

    /// Remember `dir` for document `id` under its path now, not the one `captured` when its picker
    /// opened: the panel can be modeless (macOS) and a rename or Save As meanwhile moved the document.
    pub(crate) fn remember_export_folder_of(&mut self, id: crate::DocId, captured: Option<PathBuf>, dir: PathBuf) {
        let path = self.session.get(id).and_then(|d| d.path.as_deref().map(PathBuf::from)).or(captured);
        if let Some(path) = path {
            self.remember_export_folder(path, dir);
        }
    }

    /// Carry a document's remembered export folder to `new` after Save As or Rename. `old` is `None`
    /// for a document that had no file yet.
    pub(crate) fn move_export_folder(&mut self, old: Option<&Path>, new: PathBuf) {
        if old == Some(new.as_path()) {
            return;
        }
        // The file saved over at `new` no longer exists as itself, so its remembered folder goes too.
        match old.and_then(|old| self.export_folders.remove(old)) {
            Some(dir) => {
                self.export_folders.insert(new, dir);
            }
            None => {
                self.export_folders.remove(&new);
            }
        }
    }

    /// Start exporting the active document with the dialog's settings.
    pub(crate) fn start_export(&mut self, ctx: &egui::Context, kind: ExportKind) {
        let Some((_, id)) = self.active_ids() else { return };
        // What's typed in a form field (#166) or open text box (#10895) is part of the document.
        let pages = self.page_count(id);
        if !self.commit_typing_in(ctx, id) {
            return;
        }
        // An XFA form can be laid out on other pages by it, so chosen pages would be different ones.
        if self.page_count(id) != pages && self.export_draft.range.scope != craft::pages::PageScope::All {
            self.notify_tr("The text being typed changed the number of pages. Check the page range, then export again.");
            return;
        }
        let Some((view, id)) = self.active_ids() else { return };
        if !self.may_copy(id) {
            return;
        }
        let Some(doc) = self.session.get(id) else { return };
        let src = doc.export_source();
        let stem = doc.name.trim_end_matches(".pdf").trim_end_matches(".PDF").to_string();
        #[cfg(not(target_arch = "wasm32"))]
        let doc_path = doc.path.as_deref().map(PathBuf::from);
        let view = &self.views[view];
        let pages = self.export_draft.pages(src.pages, view.current(), &view.target_pages());
        let dpi = self.export_draft.dpi;
        let format = self.export_draft.format;
        let min_side = self.export_draft.min_side;
        let task = move |app: &mut Self, dir: PathBuf| app.submit_export(id, ExportTask_ { src, kind, dpi, format, min_side, pages, stem }, dir);
        // The web has no folder to pick: the files download.
        #[cfg(target_arch = "wasm32")]
        task(self, PathBuf::new());
        #[cfg(not(target_arch = "wasm32"))]
        {
            let fallback = self.host.files().last_folder("export.folder");
            let mut request = PickRequest::folder("export.folder").title(tl!("Choose a folder for the exported files"));
            if let Some(dir) = export_start_folder(doc_path.as_deref(), &self.export_folders, fallback.as_deref()) {
                request = request.directory(dir);
            }
            self.pick_first(request, None, move |app, _, dir| {
                app.remember_export_folder_of(id, doc_path, dir.clone());
                task(app, dir)
            });
        }
    }

    /// Submits the export of `task` into `dir` (empty on the web).
    fn submit_export(&mut self, id: crate::DocId, task: ExportTask_, dir: PathBuf) {
        let ExportTask_ { src, kind, dpi, format, min_side, pages, stem } = task;
        let count = Arc::new(JobCount::default());
        let job_count = count.clone();
        let host = self.host.clone(); // PLAN: assumed `PdfCraftApp::host: Arc<Host>` (pdf-hub-w1)

        let lang = crate::i18n::current();
        let shown = dir.display().to_string();
        self.export_jobs.submit(id, Priority::VISIBLE, move |_| {
            let sink = |name: &str, bytes: Vec<u8>| {
                host.files().write(&dir.join(name), &bytes, WriteIntent::SaveAs).map(|_| ()).map_err(|e| format!("{name}: {e}"))
            };
            let msg = run(ExportTask { src, kind, dpi, format, min_side, pages, stem, status: &job_count, lang }, sink);

            if shown.is_empty() { msg } else { crate::i18n::fmt(tl!("{msg} to {dir}"), &[("msg", &msg), ("dir", &shown)]) }
        });
        self.export_status = Some(count);
    }

    /// Show export progress, and the result once it is done.
    pub(crate) fn poll_export(&mut self) {
        // Without lanes the owner runs the job, one per pass.
        #[cfg(target_arch = "wasm32")]
        self.export_jobs.run_inline(1);
        let Some(count) = self.export_status.clone() else { return };
        if let Some(finished) = self.export_jobs.try_recv() {
            self.export_status = None;
            notices::end_progress(self, ProgressKey::Export);
            self.notify(finished.result);
            return;
        }
        let Some((done, total)) = count.take_change() else { return };
        if total > 1 {
            let label = crate::i18n::fmt(tl!("Exporting… {d} of {t}"), &[("d", &done.to_string()), ("t", &total.to_string())]);
            notices::set_progress(self, ProgressKey::Export, ProgressNotice { label, fraction: done as f32 / total as f32, cancellable: false });
        }
    }
}

/// What the folder pick carries to the job: the export without its status and language.
struct ExportTask_ {
    src: ExportSource,
    kind: ExportKind,
    dpi: f64,
    format: ImageFormat,
    min_side: u32,
    pages: Vec<usize>,
    stem: String,
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::export_start_folder;

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("pdfcraft-export-folder-{tag}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create test folder");
            Self(dir)
        }

        fn subdir(&self, name: &str) -> PathBuf {
            let dir = self.0.join(name);
            std::fs::create_dir_all(&dir).expect("create test subfolder");
            dir
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn doc_in_existing_folder_proposes_its_folder_over_fallback() {
        let root = TempDir::new("existing");
        let doc_dir = root.subdir("doc");
        let doc_path = doc_dir.join("report.pdf");
        let fallback = root.subdir("old_fallback");

        let chosen = export_start_folder(Some(&doc_path), &HashMap::new(), Some(&fallback));
        assert_eq!(chosen, Some(doc_dir));
    }

    #[test]
    fn session_pick_for_this_doc_wins_over_doc_folder_and_fallback() {
        let root = TempDir::new("same-doc");
        let doc_dir = root.subdir("doc");
        let doc_path = doc_dir.join("report.pdf");
        let picked = root.subdir("picked");
        let fallback = root.subdir("old_fallback");

        let mut session = HashMap::new();
        session.insert(doc_path.clone(), picked.clone());

        let chosen = export_start_folder(Some(&doc_path), &session, Some(&fallback));
        assert_eq!(chosen, Some(picked));
    }

    #[test]
    fn session_pick_for_another_doc_does_not_win() {
        let root = TempDir::new("other-doc");
        let dir_a = root.subdir("a");
        let dir_b = root.subdir("b");
        let picked_a = root.subdir("picked_a");
        let doc_a = dir_a.join("a.pdf");
        let doc_b = dir_b.join("b.pdf");

        let mut session = HashMap::new();
        session.insert(doc_a, picked_a.clone());

        let chosen = export_start_folder(Some(&doc_b), &session, Some(&picked_a));
        assert_eq!(chosen, Some(dir_b));
    }

    #[test]
    fn doc_without_path_uses_fallback() {
        let root = TempDir::new("unsaved");
        let dir_a = root.subdir("a");
        let picked_a = root.subdir("picked_a");
        let fallback = root.subdir("fallback");

        let mut session = HashMap::new();
        session.insert(dir_a.join("a.pdf"), picked_a);

        assert_eq!(export_start_folder(None, &session, Some(&fallback)), Some(fallback));
        assert_eq!(export_start_folder(None, &session, None), None);
    }

    #[test]
    fn doc_path_whose_folder_vanished_uses_fallback() {
        let root = TempDir::new("vanished");
        let vanished = root.0.join("gone");
        let doc_path = vanished.join("report.pdf");
        let fallback = root.subdir("fallback");

        assert_eq!(export_start_folder(Some(&doc_path), &HashMap::new(), Some(&fallback)), Some(fallback));
        assert_eq!(export_start_folder(Some(&doc_path), &HashMap::new(), None), None);
        // A last-used folder deleted since is no start either.
        assert_eq!(export_start_folder(Some(&doc_path), &HashMap::new(), Some(&root.0.join("deleted_fallback"))), None);
        assert_eq!(export_start_folder(None, &HashMap::new(), Some(&root.0.join("deleted_fallback"))), None);
    }

    #[test]
    fn vanished_session_pick_falls_back_to_existing_doc_folder() {
        let root = TempDir::new("vanished-pick");
        let doc_dir = root.subdir("doc");
        let doc_path = doc_dir.join("report.pdf");
        let vanished_pick = root.0.join("deleted_pick");

        let mut session = HashMap::new();
        session.insert(doc_path.clone(), vanished_pick);

        assert_eq!(export_start_folder(Some(&doc_path), &session, Some(Path::new("/unused"))), Some(doc_dir));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn move_export_folder_carries_entry_to_new_path() {
        let mut app = crate::PdfCraftApp::for_unit_tests();
        let old = PathBuf::from("/docs/a.pdf");
        let new = PathBuf::from("/docs/b.pdf");
        let picked = PathBuf::from("/exports");

        // No entry -> nothing inserted.
        app.move_export_folder(Some(&old), new.clone());
        assert!(app.export_folders.is_empty());

        // Remembered entry moves to the new path.
        app.remember_export_folder(old.clone(), picked.clone());
        app.move_export_folder(Some(&old), new.clone());
        assert_eq!(app.export_folders.get(&old), None);
        assert_eq!(app.export_folders.get(&new), Some(&picked));

        // Same path -> kept in place.
        app.move_export_folder(Some(&new), new.clone());
        assert_eq!(app.export_folders.get(&new), Some(&picked));

        // Saving a document with no entry over a file that had one drops the replaced file's entry.
        let other = PathBuf::from("/docs/c.pdf");
        app.move_export_folder(Some(&other), new.clone());
        assert_eq!(app.export_folders.get(&new), None);

        // So does saving or signing a document that had no file yet over it.
        app.remember_export_folder(new.clone(), picked.clone());
        app.move_export_folder(None, new.clone());
        assert_eq!(app.export_folders.get(&new), None);
    }
}
