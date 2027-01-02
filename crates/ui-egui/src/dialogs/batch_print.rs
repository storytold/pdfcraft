use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft::behavior::IconId;
#[cfg(not(target_arch = "wasm32"))]
use craft::host::queue::Priority;
use craft::theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft::ui::buttons::{Button, IconButton};
use craft::ui::choice::Checkbox;
use craft::ui::display::{Badge, Shade, Text};
use craft::ui::form::Field;
use craft::ui::patterns::form_dialogs::FormDialog;
use craft::ui::pickers::ComboBox;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::TypeRole;
use craft_ui::choice::Segmented;
use craft_ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _};
use egui::{Align, Layout};
use pdfcraft_engine::print;

use crate::PdfCraftApp;
use crate::workflows::print_ui::{self, Handling, PrintDraft, Which};

/// What a folder scan found: the PDFs it could read, and the names of those it could not.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug, Default)]
pub(crate) struct FolderScan {
    pub pdfs: Vec<ScannedPdf>,
    pub skipped: Vec<String>,
}

/// One valid PDF discovered while scanning a folder for batch printing.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
pub(crate) struct ScannedPdf {
    pub name: String,
    pub path: PathBuf,
    pub page_sizes: Vec<(f64, f64)>,
    pub page_labels: Vec<String>,
}

/// Source data needed to render a sheet preview off the UI thread.
#[cfg(not(target_arch = "wasm32"))]
struct PreviewSource {
    bytes: Option<Arc<Vec<u8>>>,
    path: Option<PathBuf>,
    page: usize,
    size: (f64, f64),
}

#[derive(Clone, Debug)]
pub struct BatchPrintItem {
    /// Monotonic identifier assigned when the item enters the list so asynchronous print
    /// completions never target a shifted row or a different dialog session.
    pub id: u64,
    pub name: String,
    pub path: Option<PathBuf>,
    pub doc_id: Option<pdfcraft_engine::DocId>,
    pub bytes: Option<Arc<Vec<u8>>>,
    pub page_count: usize,
    pub page_sizes: Vec<(f64, f64)>,
    pub page_labels: Vec<String>,
    pub selected: bool,
    pub is_tab: bool,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum BatchPrintStep {
    #[default]
    SelectFiles,
    Settings,
}

#[derive(Default)]
pub struct BatchPrintDraft {
    pub open: bool,
    pub session_id: u64,
    next_item_id: u64,
    pub folder_scan_id: u64,
    /// Folder scans still out; a result whose id is not here (list cleared, dialog moved on) is dropped.
    pending_folder_scans: HashSet<u64>,
    pub scanning_folder: bool,
    pub step: BatchPrintStep,
    pub items: Vec<BatchPrintItem>,
    pub preview_cache: HashMap<usize, egui::TextureHandle>,
    pub preview_ready: HashMap<usize, (bool, egui::ColorImage)>,
    /// Sheets (and grayscale) whose preview could not be rendered, so they are not asked again
    /// every frame; cleared with the other previews when the selection or settings change.
    pub preview_failed: HashSet<(usize, bool)>,
    /// `.pdf` files from picked folders that could not be read, shown in the selection step.
    pub skipped_files: Vec<String>,
    pub last_grayscale: bool,
    pub preview_sheet: usize,
    pub settings_initialized: bool,
}

impl BatchPrintDraft {
    /// Allocate a fresh monotonic item ID (never reset across sessions).
    pub fn allocate_item_id(&mut self) -> u64 {
        self.next_item_id = self.next_item_id.wrapping_add(1).max(1);
        self.next_item_id
    }

    /// Clear cached preview textures and pending rendered images.
    pub fn clear_previews(&mut self) {
        self.preview_cache.clear();
        self.preview_ready.clear();
        self.preview_failed.clear();
    }

    /// Reset the dialog draft for a fresh session while keeping `next_item_id` monotonic.
    pub fn clear(&mut self) {
        self.step = BatchPrintStep::SelectFiles;
        self.items.clear();
        self.skipped_files.clear();
        self.clear_previews();
        self.preview_sheet = 0;
        self.settings_initialized = false;
        self.cancel_folder_scans();
    }

    /// Drop every folder scan still running so its results never reach the list.
    pub fn cancel_folder_scans(&mut self) {
        self.pending_folder_scans.clear();
        self.scanning_folder = false;
    }

    /// Note a folder scan that was just submitted under `scan_id`.
    pub(crate) fn begin_folder_scan(&mut self, scan_id: u64) {
        self.pending_folder_scans.insert(scan_id);
        self.scanning_folder = true;
    }

    /// Take a finished folder scan: its PDFs join the list only while the scan is still wanted
    /// and the user is still choosing documents, so a cleared list stays cleared and nothing
    /// reaches the print job without being seen in the selection step.
    /// Answers the names of the files the scan had to skip, when its result was taken.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn finish_folder_scan(&mut self, scan_id: u64, scan: FolderScan) -> Vec<String> {
        let wanted = self.pending_folder_scans.remove(&scan_id);
        self.scanning_folder = !self.pending_folder_scans.is_empty();
        if !wanted || self.step != BatchPrintStep::SelectFiles {
            return Vec::new();
        }
        self.append_scanned_pdfs(scan.pdfs);
        for name in &scan.skipped {
            if !self.skipped_files.contains(name) {
                self.skipped_files.push(name.clone());
            }
        }
        scan.skipped
    }

    pub fn select_all(&mut self, select: bool) {
        for item in &mut self.items {
            item.selected = select;
        }
    }

    pub fn select_only_open(&mut self) {
        for item in &mut self.items {
            item.selected = item.is_tab;
        }
    }

    /// Read and inspect all readable `.pdf` files in `dir` without touching app state. Each file
    /// is read only for as long as it is inspected: the list keeps its path, page sizes and
    /// labels, and printing and previews read the file again on demand, so a folder of many or
    /// large PDFs never sits in memory as a whole.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn scan_folder_pdfs(dir: &Path) -> FolderScan {
        let Ok(entries) = std::fs::read_dir(dir) else { return FolderScan::default() };
        let mut pdf_files: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")))
            .collect();
        pdf_files.sort();

        let mut scan = FolderScan { pdfs: Vec::with_capacity(pdf_files.len()), skipped: Vec::new() };
        for path in pdf_files {
            let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
            let info = std::fs::read(&path).ok().and_then(|bytes| pdfcraft_render::inspect(Arc::new(bytes), None).ok());
            let Some(info) = info.filter(|info| !info.pages.is_empty()) else {
                scan.skipped.push(name);
                continue;
            };
            let page_sizes = info.pages.iter().map(|p| (f64::from(p.width), f64::from(p.height))).collect();
            let page_labels = info.pages.iter().map(|p| p.label.clone()).collect();
            scan.pdfs.push(ScannedPdf { name, path, page_sizes, page_labels });
        }
        scan
    }

    /// Append pre-scanned folder PDFs, skipping paths already present in the list.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn append_scanned_pdfs(&mut self, scanned: Vec<ScannedPdf>) {
        for pdf in scanned {
            if self.items.iter().any(|i| i.path.as_deref() == Some(pdf.path.as_path())) {
                continue;
            }
            let id = self.allocate_item_id();
            let page_count = pdf.page_sizes.len();
            self.items.push(BatchPrintItem {
                id,
                name: pdf.name,
                path: Some(pdf.path),
                doc_id: None,
                // Read from `path` when printed or previewed (see `scan_folder_pdfs`).
                bytes: None,
                page_count,
                page_sizes: pdf.page_sizes,
                page_labels: pdf.page_labels,
                selected: true,
                is_tab: false,
            });
        }
    }

    /// Scan `dir` synchronously and add its PDFs (used by tests).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn add_folder_pdfs(&mut self, dir: &Path) {
        let scan = Self::scan_folder_pdfs(dir);
        self.append_scanned_pdfs(scan.pdfs);
        self.skipped_files.extend(scan.skipped);
    }
}

impl PdfCraftApp {
    /// Open the Batch Print dialog.
    pub fn open_batch_print(&mut self, ctx: &egui::Context) {
        if !self.commit_form_typing(ctx) {
            return;
        }
        self.batch_print.session_id = self.batch_print.session_id.wrapping_add(1);
        self.batch_print.clear();
        self.batch_print.open = true;
        self.batch_print_add_open_documents();
    }

    /// Add all open documents to batch print draft.
    pub fn batch_print_add_open_documents(&mut self) {
        let mut to_add = Vec::new();
        for view in &self.views {
            if let Some(doc) = self.session.get(view.id)
                && !self.batch_print.items.iter().any(|i| i.doc_id == Some(doc.id))
            {
                let page_sizes: Vec<(f64, f64)> = doc.info.pages.iter().map(|p| (f64::from(p.width), f64::from(p.height))).collect();
                let page_labels: Vec<String> = doc.info.pages.iter().map(|p| p.label.clone()).collect();
                let page_count = doc.info.pages.len();
                to_add.push((doc.name.clone(), doc.path.as_ref().map(PathBuf::from), doc.id, doc.bytes.clone(), page_count, page_sizes, page_labels));
            }
        }
        for (name, path, doc_id, bytes, page_count, page_sizes, page_labels) in to_add {
            let id = self.batch_print.allocate_item_id();
            self.batch_print.items.push(BatchPrintItem {
                id,
                name,
                path,
                doc_id: Some(doc_id),
                bytes: Some(bytes),
                page_count,
                page_sizes,
                page_labels,
                selected: true,
                is_tab: true,
            });
        }
    }

    /// Prepare print draft for batch print settings, reading printers and papers in the background.
    pub fn prepare_batch_print_settings(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        let printers = if self.printer_source.is_some() {
            let _ = self.list_printers();
            self.print_tasks.listed.clone()
        } else {
            self.sync_listed()
        };
        #[cfg(target_arch = "wasm32")]
        let printers = self.sync_listed();

        if !self.batch_print.settings_initialized {
            let mut keep = std::mem::take(&mut self.print_draft);
            if keep.handling == Handling::Label {
                keep.set_handling(Handling::Size);
            }
            let default = print_ui::default_printer(&keep, &printers);
            let picked = keep.printer_picked && print_ui::offered(keep.printer.as_deref(), &printers);
            let printer = if picked { keep.printer.clone() } else { default };
            let changed = printer != keep.printer;
            let fresh = PrintDraft::default();
            self.print_draft = PrintDraft {
                copies: fresh.copies,
                range: fresh.range,
                subset: fresh.subset,
                reverse: fresh.reverse,
                handling: fresh.handling,
                per_sheet: fresh.per_sheet,
                custom_grid: fresh.custom_grid,
                cols: fresh.cols,
                rows: fresh.rows,
                order: fresh.order,
                border: fresh.border,
                auto_rotate: fresh.auto_rotate,
                booklet_subset: fresh.booklet_subset,
                poster_scale: fresh.poster_scale,
                overlap: fresh.overlap,
                cut_marks: fresh.cut_marks,
                label_flip: fresh.label_flip,
                orientation: fresh.orientation,
                crops: Vec::new(),
                crop_pages: None,
                printer_picked: picked,
                units: self.units,
                printer: printer.clone(),
                current_page: 0,
                sheet: 0,
                selected: Vec::new(),
                which: Which::All,
                area: None,
                custom_new: None,
                ..keep
            };
            if changed {
                self.print_draft.apply_setup();
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(p) = printer {
                self.read_papers_in_background(p);
            }
            self.batch_print.settings_initialized = true;
        } else {
            let current = self.print_draft.printer.clone();
            if !print_ui::offered(current.as_deref(), &printers) {
                let default = print_ui::default_printer(&self.print_draft, &printers);
                self.print_draft.printer = default.clone();
                self.print_draft.apply_setup();
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(p) = default {
                    self.read_papers_in_background(p);
                }
            }
        }
    }

    /// Ask for a folder of PDFs to include in batch printing, scanning it off the UI thread.
    pub fn batch_print_pick_folder(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let title = tl!("Choose a folder of PDFs to print");
            let session_id = self.batch_print.session_id;
            self.pick_first(craft::host::PickRequest::folder("batch_print.folder").title(title), None, move |app, _, dir| {
                if app.batch_print.open && app.batch_print.session_id == session_id {
                    app.batch_print.folder_scan_id = app.batch_print.folder_scan_id.wrapping_add(1);
                    let scan_id = app.batch_print.folder_scan_id;
                    app.batch_print.begin_folder_scan(scan_id);
                    app.print_tasks.batch_folders.submit(scan_id, Priority::VISIBLE, move |_| {
                        let scanned = pdfcraft_engine::guard(|| BatchPrintDraft::scan_folder_pdfs(&dir)).unwrap_or_default();
                        (session_id, scanned)
                    });
                }
            });
        }
    }

    /// Collect finished background folder scans and preview renders for the active session.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn poll_batch_print(&mut self) {
        while let Some(done) = self.print_tasks.batch_folders.try_recv() {
            let scan_id = done.key;
            let (session_id, scan) = done.result;
            if self.batch_print.open && self.batch_print.session_id == session_id {
                let skipped = self.batch_print.finish_folder_scan(scan_id, scan);
                if !skipped.is_empty() {
                    self.notify_fmt(
                        "Skipped {n} files that could not be read as PDFs: {names}",
                        &[("n", &skipped.len().to_string()), ("names", &skipped_names(&skipped))],
                    );
                }
            }
        }
        while let Some(done) = self.print_tasks.batch_previews.try_recv() {
            let (session_id, sheet_idx, gray) = done.key;
            if self.batch_print.open && self.batch_print.session_id == session_id && self.print_draft.grayscale == gray {
                match done.result {
                    Some(img) => {
                        self.batch_print.preview_ready.insert(sheet_idx, (gray, img));
                    }
                    // Remember it, so the same render is not asked for again every frame.
                    None => {
                        self.batch_print.preview_failed.insert((sheet_idx, gray));
                    }
                }
            }
        }
    }

    /// Lay out and spool one document `doc_id` as part of the active batch print job.
    fn print_batch_doc(&mut self, ctx: &egui::Context, doc_id: pdfcraft_engine::DocId, name: &str, printer: &str, target: (u64, u64)) -> bool {
        if self.session.get(doc_id).is_some_and(|d| d.allows_printing()) {
            let before = self.session.get(doc_id).map(|d| d.edit_generation());
            self.run_document_actions(ctx, doc_id, pdfcraft_engine::js::DocumentScriptEvent::WillPrint);
            if self.session.get(doc_id).map(|d| d.edit_generation()) != before && self.print_draft.handling == Handling::Label {
                self.print_draft.crop_pages = None;
                self.read_label_crops(doc_id);
            }
        }
        if self.print_draft.handling == Handling::Label {
            self.print_draft.crop_pages = None;
            self.read_label_crops(doc_id);
        }
        let Some(doc) = self.session.get(doc_id) else {
            return false;
        };
        let labels: Vec<String> = doc.info.pages.iter().map(|p| p.label.clone()).collect();
        let Ok(settings) = self.print_draft.settings(doc.info.pages.len(), &labels) else {
            return false;
        };
        let Ok(bytes) = self.session.print_pdf(doc_id, &settings) else {
            return false;
        };
        let mut job = self.print_draft.job(name);
        let sizes: Vec<(f64, f64)> = doc.info.pages.iter().map(|p| (f64::from(p.width), f64::from(p.height))).collect();
        if let Ok(sheets) = print::layout(&sizes, &settings) {
            print::add_cups_orientation(&mut job.options, &sheets);
        }
        self.send_to_printer(printer.to_string(), bytes, job, Some(target)).is_ok()
    }

    /// Queue one folder file of the batch: its settings and job come from what the scan read,
    /// and the file is read, opened and imposed on the print job's own thread, so a long batch
    /// or a slow drive never freezes the dialog. A failure there arrives as that job's error.
    #[cfg(not(target_arch = "wasm32"))]
    fn print_batch_file(&mut self, item: &BatchPrintItem, printer: &str, target: (u64, u64)) -> bool {
        let Some(path) = item.path.clone() else { return false };
        let Ok(settings) = self.print_draft.settings(item.page_count, &item.page_labels) else {
            return false;
        };
        let mut job = self.print_draft.job(&item.name);
        if let Ok(sheets) = print::layout(&item.page_sizes, &settings) {
            print::add_cups_orientation(&mut job.options, &sheets);
        }
        let name = item.name.clone();
        let held = item.bytes.clone();
        let prepare = move || {
            let bytes = match held {
                Some(bytes) => bytes,
                None => Arc::new(std::fs::read(&path).map_err(|e| format!("{name}: {e}"))?),
            };
            let mut session = pdfcraft_engine::Session::new();
            let id = session.open(&name, Some(path.to_string_lossy().to_string()), bytes, None).map_err(|e| format!("{name}: {e}"))?;
            session.print_pdf(id, &settings).map_err(|e| format!("{name}: {e}"))
        };
        self.send_prepared_to_printer(printer.to_string(), job, Some(target), prepare).is_ok()
    }

    /// Whether the background two-sided read for `printer` is still due: a source exists, the
    /// printer is one `poll_two_sided` asks about, and no answer has arrived yet.
    pub(crate) fn batch_two_sided_pending(&self, printer: &str) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.two_sided_source.is_some()
                && !self.print_draft.two_sided.contains_key(printer)
                && self.print_tasks.listed.iter().any(|p| p.name == printer)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = printer;
            false
        }
    }

    /// Print each selected document with the current print settings.
    pub fn print_batch_now(&mut self, ctx: &egui::Context) -> bool {
        if !self.commit_form_typing(ctx) {
            return false;
        }

        let selected: Vec<BatchPrintItem> = self.batch_print.items.iter().filter(|i| i.selected).cloned().collect();
        if selected.is_empty() {
            return false;
        }

        let Some(printer) = self.print_draft.printer.clone() else {
            self.notify_tr("Batch printing requires a physical or system printer (Save as PDF not supported for batch)");
            return false;
        };

        if self.print_draft.papers_loading() {
            self.notify_tr("Waiting for printer paper setup to finish");
            return false;
        }

        // Two-sided support is read off the UI thread (`poll_two_sided` runs while this dialog is
        // open); a slow or network driver must not freeze the dialog, so wait for that answer
        // rather than asking the driver here.
        if self.batch_two_sided_pending(&printer) {
            self.notify_tr("Checking whether the printer can print two-sided");
            return false;
        }

        let session_id = self.batch_print.session_id;
        let mut queued_count = 0usize;
        let mut failed_count = 0usize;

        for item in &selected {
            let target = (session_id, item.id);
            let mut succeeded = false;

            if let Some(doc_id) = item.doc_id {
                let doc_name = self.session.get(doc_id).map(|d| d.name.clone());
                if let Some(name) = doc_name {
                    succeeded = self.print_batch_doc(ctx, doc_id, &name, &printer, target);
                }
            } else {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    succeeded = self.print_batch_file(item, &printer, target);
                }
            }

            if succeeded {
                queued_count += 1;
            } else {
                failed_count += 1;
            }
        }

        if queued_count > 0 {
            self.print_draft.remember_setup();
            self.notify_fmt("Sending {n} documents to the printer", &[("n", &queued_count.to_string())]);
        }
        if failed_count > 0 {
            self.notify_fmt("{n} documents could not be printed", &[("n", &failed_count.to_string())]);
        }

        failed_count == 0 && queued_count > 0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct BatchPrintFormState;

/// Renders the Batch Print window/dialog.
pub(crate) fn show(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    if !app.batch_print.open {
        return;
    }
    match app.batch_print.step {
        BatchPrintStep::SelectFiles => show_file_selection(app, ui),
        BatchPrintStep::Settings => show_print_settings(app, ui),
    }
}

fn show_file_selection(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    let selected_count = app.batch_print.items.iter().filter(|i| i.selected).count();
    let total_count = app.batch_print.items.len();
    let total_selected_pages: usize = app.batch_print.items.iter().filter(|i| i.selected).map(|i| i.page_count).sum();

    let mut open = true;
    let mut pick_folder = false;
    let mut add_open_docs = false;
    let mut form_state = BatchPrintFormState;

    let shown = FormDialog::new(tl!("Batch Print"), Bind::bound(&mut form_state))
        .opened(Bind::bound(&mut open))
        .ok_label(tl!("Print settings"))
        .ok_enabled(selected_count > 0)
        .accept_stays_open(true)
        .show(ui, |ui, _, _| {
            let d = &mut app.batch_print;
            let mut remove_idx = None;

            ui.horizontal(|ui| {
                #[cfg(not(target_arch = "wasm32"))]
                if Button::new(tl!("Add folder…")).show(ui).clicked() {
                    pick_folder = true;
                }
                if Button::new(tl!("All open documents")).show(ui).clicked() {
                    add_open_docs = true;
                }
                ui.separator();
                if Button::new(tl!("Select all")).show(ui).clicked() {
                    d.select_all(true);
                }
                if Button::new(tl!("Deselect all")).show(ui).clicked() {
                    d.select_all(false);
                }
                if Button::new(tl!("Clear list")).show(ui).clicked() {
                    d.cancel_folder_scans();
                    d.clear_previews();
                    d.items.clear();
                    d.skipped_files.clear();
                }
            });

            if d.scanning_folder {
                ui.add_space(4.0);
                Text::new(tl!("Scanning folder…")).shade(Shade::Muted).show(ui);
            }
            if !d.skipped_files.is_empty() {
                ui.add_space(4.0);
                let text = crate::i18n::fmt(
                    tl!("Skipped {n} files that could not be read as PDFs: {names}"),
                    &[("n", &d.skipped_files.len().to_string()), ("names", &skipped_names(&d.skipped_files))],
                );
                Text::new(text).shade(Shade::Muted).show(ui);
            }

            ui.add_space(8.0);

            let max_h = 320.0;
            egui::ScrollArea::vertical().max_height(max_h).min_scrolled_height(200.0).auto_shrink([false, false]).show(ui, |ui| {
                if d.items.is_empty() {
                    ui.add_space(40.0);
                    ui.vertical_centered(|ui| {
                        Text::new(tl!("No documents in batch print list.")).show(ui);
                        Text::new(tl!("Click 'All open documents' or 'Add folder…' to populate files.")).shade(Shade::Muted).show(ui);
                    });
                    return;
                }

                for (idx, item) in d.items.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        Checkbox::new(Bind::bound(&mut item.selected)).label(item.name.clone()).show(ui);
                        let (badge_text, badge_tone) = if item.is_tab { (tl!("Tab"), Tone::Good) } else { (tl!("File"), Tone::Info) };
                        Badge::new(badge_text).variant(Variant::look(Emphasis::Soft, badge_tone)).show(ui);

                        if item.page_count > 0 {
                            let p_text = crate::i18n::fmt(tl!("({n} p.)"), &[("n", &item.page_count.to_string())]);
                            Text::new(p_text).shade(Shade::Muted).show(ui);
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let remove_label = crate::i18n::fmt(tl!("Remove {name}"), &[("name", &item.name)]);
                            if IconButton::new(IconId::new("close")).label(remove_label).show(ui).clicked() {
                                remove_idx = Some(idx);
                            }
                        });
                    });
                    ui.separator();
                }
            });

            if let Some(idx) = remove_idx {
                d.items.remove(idx);
                d.clear_previews();
            }

            ui.add_space(8.0);
            let summary = if total_selected_pages > 0 {
                crate::i18n::fmt(
                    tl!("Selected: {selected} / {total} documents ({pages} pages)"),
                    &[("selected", &selected_count.to_string()), ("total", &total_count.to_string()), ("pages", &total_selected_pages.to_string())],
                )
            } else {
                crate::i18n::fmt(
                    tl!("Selected: {selected} / {total} documents"),
                    &[("selected", &selected_count.to_string()), ("total", &total_count.to_string())],
                )
            };
            Text::new(summary).show(ui);
            true
        });

    if pick_folder {
        app.batch_print_pick_folder();
    }
    if add_open_docs {
        app.batch_print_add_open_documents();
    }

    if shown.closed.is_some() || !open {
        app.batch_print.clear();
        app.batch_print.open = false;
        return;
    }

    if shown.accepted.is_some() || shown.picked == Some(0) {
        // A scan still running would add files the user never reviewed here.
        app.batch_print.cancel_folder_scans();
        app.batch_print.clear_previews();
        app.batch_print.step = BatchPrintStep::Settings;
        app.prepare_batch_print_settings();
    }
}

fn show_print_settings(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();

    if app.print_draft.handling == Handling::Label {
        let label_crop_ids: Vec<pdfcraft_engine::DocId> = app.batch_print.items.iter().filter(|i| i.selected).filter_map(|i| i.doc_id).collect();
        for id in label_crop_ids {
            app.read_label_crops(id);
        }
    }

    let is_grayscale = app.print_draft.grayscale;
    if app.batch_print.last_grayscale != is_grayscale {
        app.batch_print.clear_previews();
        app.batch_print.last_grayscale = is_grayscale;
    }

    let mut all_sizes: Vec<(f64, f64)> = Vec::new();
    let mut selected_count = 0usize;
    for item in app.batch_print.items.iter().filter(|i| i.selected) {
        selected_count += 1;
        all_sizes.extend_from_slice(&item.page_sizes);
    }
    let total_pages = all_sizes.len();

    let mut open = true;
    let mut form_state = BatchPrintFormState;
    let printers = app.print_tasks.listed.clone();

    let back_btn = FooterButton::new(tl!("Back to documents"), DialogRole::Other);

    let checking_two_sided = app.print_draft.printer.as_deref().is_some_and(|p| app.batch_two_sided_pending(p));
    let can_print = selected_count > 0 && app.print_draft.printer.is_some() && !app.print_draft.papers_loading() && !checking_two_sided;
    let total_sheets = batch_sheet_count(&app.print_draft, &app.batch_print.items);
    // Only "Fit to printable area" prints one page per sheet; other handlings impose pages, and
    // the preview shows the source pages, so it says so instead of claiming to show sheets.
    let one_page_per_sheet = app.print_draft.handling == Handling::Size;
    let shown = FormDialog::new(tl!("Batch Print - Settings"), Bind::bound(&mut form_state))
        .opened(Bind::bound(&mut open))
        .ok_label(tl!("Print"))
        .ok_enabled(can_print)
        .accept_stays_open(true)
        .extra_buttons(vec![back_btn])
        .show(ui, |ui, _, _| {
            let summary_text = crate::i18n::fmt(
                tl!("Batch Print: {documents} documents · {pages} total pages · {sheets} sheets"),
                &[("documents", &selected_count.to_string()), ("pages", &total_pages.to_string()), ("sheets", &total_sheets.to_string())],
            );
            Text::new(summary_text).role(TypeRole::Heading).show(ui);
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                // Left side: settings
                ui.vertical(|ui| {
                    ui.set_width(320.0);

                    let entries: Vec<Entry<String>> = printers.iter().map(|p| Entry::new(p.name.clone(), p.label.clone())).collect();
                    let mut current_printer = app.print_draft.printer.clone().unwrap_or_default();
                    let _ = ComboBox::new(tl!("Printer"), Bind::bound(&mut current_printer), &entries).show(ui);
                    if !current_printer.is_empty() && app.print_draft.printer.as_deref() != Some(&current_printer) {
                        app.print_draft.printer = Some(current_printer.clone());
                        app.print_draft.printer_picked = true;
                        app.print_draft.driver_settings = None;
                        app.print_draft.driver_settings_error = None;
                        app.print_draft.driver_error = None;
                        // As the Print dialog does: drop the old printer's forms, then what this
                        // printer was last printed with (#2001).
                        app.print_draft.change_printer_papers();
                        app.print_draft.apply_setup();
                        #[cfg(not(target_arch = "wasm32"))]
                        app.read_papers_in_background(current_printer);
                    }
                    if printers.is_empty() {
                        Text::new(tl!("No printers found.")).shade(Shade::Muted).show(ui);
                    }
                    if checking_two_sided {
                        Text::new(tl!("Checking whether the printer can print two-sided…")).shade(Shade::Muted).show(ui);
                    }

                    ui.add_space(6.0);

                    Field::new(tl!("Copies")).show(ui, |ui, _| {
                        ui.add(egui::DragValue::new(&mut app.print_draft.copies).range(1..=999));
                    });

                    Checkbox::new(Bind::bound(&mut app.print_draft.grayscale)).label(tl!("Grayscale (black and white)")).show(ui);
                    Checkbox::new(Bind::bound(&mut app.print_draft.collate)).label(tl!("Collate")).show(ui);

                    ui.add_space(6.0);
                    let handling_entries = vec![
                        Entry::new("size".to_string(), tl!("Fit to printable area")),
                        Entry::new("poster".to_string(), tl!("Poster")),
                        Entry::new("multiple".to_string(), tl!("Multiple pages per sheet")),
                        Entry::new("booklet".to_string(), tl!("Booklet")),
                    ];
                    let mut current_handling = match app.print_draft.handling {
                        Handling::Size => "size",
                        Handling::Poster => "poster",
                        Handling::Multiple => "multiple",
                        Handling::Booklet => "booklet",
                        Handling::Label => "label",
                    }
                    .to_string();
                    let shown_handling =
                        Segmented::new(tl!("Page Sizing & Handling"), Bind::bound(&mut current_handling), &handling_entries).show(ui);
                    if let Some(picked) = shown_handling.value() {
                        match picked.as_str() {
                            "size" => app.print_draft.handling = Handling::Size,
                            "poster" => app.print_draft.handling = Handling::Poster,
                            "multiple" => app.print_draft.handling = Handling::Multiple,
                            "booklet" => app.print_draft.handling = Handling::Booklet,
                            _ => {}
                        }
                    }
                });

                ui.separator();

                // Right side: preview
                ui.vertical(|ui| {
                    ui.set_min_width(260.0);
                    let session_id = app.batch_print.session_id;
                    let sheet_idx = app.batch_print.preview_sheet.min(total_pages.saturating_sub(1));
                    ui.horizontal(|ui| {
                        let (previous, next, counter) = if one_page_per_sheet {
                            (tl!("Previous sheet"), tl!("Next sheet"), tl!("Sheet {s} / {n}"))
                        } else {
                            (tl!("Previous page"), tl!("Next page"), tl!("Page {s} / {n}"))
                        };
                        if IconButton::new(IconId::new("chevron_left")).label(previous).enabled(sheet_idx > 0).show(ui).clicked() {
                            app.batch_print.preview_sheet = sheet_idx.saturating_sub(1);
                        }
                        let sheet_text = crate::i18n::fmt(counter, &[("s", &(sheet_idx + 1).to_string()), ("n", &total_pages.max(1).to_string())]);
                        Text::new(sheet_text).show(ui);
                        if IconButton::new(IconId::new("chevron_right")).label(next).enabled(sheet_idx + 1 < total_pages).show(ui).clicked() {
                            app.batch_print.preview_sheet = sheet_idx.saturating_add(1);
                        }
                    });

                    if !one_page_per_sheet {
                        let note = crate::i18n::fmt(
                            tl!("The preview shows each page on its own. With this handling the pages print on {sheets} sheets."),
                            &[("sheets", &total_sheets.to_string())],
                        );
                        Text::new(note).shade(Shade::Muted).show(ui);
                    }

                    ui.add_space(4.0);

                    if !all_sizes.is_empty() {
                        let p = sheet_idx;
                        let failed = app.batch_print.preview_failed.contains(&(p, is_grayscale));
                        if !failed && !app.batch_print.preview_cache.contains_key(&p) {
                            if let Some((gray, img)) = app.batch_print.preview_ready.remove(&p)
                                && gray == is_grayscale
                            {
                                insert_preview_texture(&ctx, &mut app.batch_print.preview_cache, p, img);
                            } else {
                                #[cfg(not(target_arch = "wasm32"))]
                                {
                                    let key = (session_id, p, is_grayscale);
                                    if !app.print_tasks.batch_previews.contains(&key)
                                        && let Some(src) = find_preview_source(&app.batch_print.items, &app.session, &all_sizes, p)
                                    {
                                        app.print_tasks.batch_previews.submit(key, Priority::VISIBLE, move |_| {
                                            pdfcraft_engine::guard(|| render_preview_image(src, is_grayscale)).unwrap_or(None)
                                        });
                                    }
                                }
                                #[cfg(target_arch = "wasm32")]
                                match find_page_render_source_sync(&app.batch_print.items, &app.session, p).and_then(|(bytes, doc_p)| {
                                    render_bytes_image(bytes, doc_p, all_sizes.get(p).copied().unwrap_or((595.0, 842.0)), is_grayscale)
                                }) {
                                    Some(img) => insert_preview_texture(&ctx, &mut app.batch_print.preview_cache, p, img),
                                    None => {
                                        app.batch_print.preview_failed.insert((p, is_grayscale));
                                    }
                                }
                            }
                        }

                        if let Some(texture) = app.batch_print.preview_cache.get(&p) {
                            let size = texture.size_vec2();
                            let max_preview = egui::vec2(240.0, 320.0);
                            let aspect = size.x / size.y.max(1.0);
                            let preview_size = if aspect > max_preview.x / max_preview.y {
                                egui::vec2(max_preview.x, max_preview.x / aspect)
                            } else {
                                egui::vec2(max_preview.y * aspect, max_preview.y)
                            };
                            ui.image((texture.id(), preview_size));
                        } else if failed {
                            Text::new(tl!("No preview for this page: it could not be read.")).shade(Shade::Muted).show(ui);
                        } else {
                            Text::new(tl!("Rendering preview…")).shade(Shade::Muted).show(ui);
                        }
                    }
                });
            });

            true
        });

    if shown.picked == Some(2) {
        // "Back to documents" (`extra_buttons[0]`: 0 is OK, 1 is Cancel) was clicked.
        app.batch_print.clear_previews();
        app.batch_print.step = BatchPrintStep::SelectFiles;
        return;
    }

    if shown.accepted.is_some() || shown.picked == Some(0) {
        if app.print_batch_now(&ctx) {
            app.batch_print.clear();
            app.batch_print.open = false;
        }
        return;
    }

    if shown.closed.is_some() || !open {
        app.batch_print.clear();
        app.batch_print.open = false;
    }
}

/// The first few skipped file names, for a notice that stays one line.
fn skipped_names(names: &[String]) -> String {
    const SHOWN: usize = 5;
    let mut text = names.iter().take(SHOWN).cloned().collect::<Vec<_>>().join(", ");
    if names.len() > SHOWN {
        text.push_str(", …");
    }
    text
}

/// How many sheets the selected documents print on with the draft's handling: each document
/// is its own job, so their sheets add up. A document whose layout fails counts its pages.
fn batch_sheet_count(draft: &PrintDraft, items: &[BatchPrintItem]) -> usize {
    items
        .iter()
        .filter(|i| i.selected)
        .map(|item| {
            draft
                .settings(item.page_count, &item.page_labels)
                .ok()
                .and_then(|settings| print::layout(&item.page_sizes, &settings).ok())
                .map_or(item.page_sizes.len(), |sheets| sheets.len())
        })
        .fold(0usize, usize::saturating_add)
}

fn insert_preview_texture(ctx: &egui::Context, cache: &mut HashMap<usize, egui::TextureHandle>, page: usize, img: egui::ColorImage) {
    const MAX_PREVIEW_CACHE: usize = 6;
    if cache.len() >= MAX_PREVIEW_CACHE
        && let Some(&farthest) = cache.keys().max_by_key(|&&k| (k as isize - page as isize).abs())
    {
        cache.remove(&farthest);
    }
    let handle = ctx.load_texture(format!("batch-sheet-{page}"), img, egui::TextureOptions::LINEAR);
    cache.insert(page, handle);
}

fn render_bytes_image(bytes: Arc<Vec<u8>>, doc_page: usize, size: (f64, f64), grayscale: bool) -> Option<egui::ColorImage> {
    let (w, h) = size;
    let scale = (800.0_f32 / (w.max(h) as f32)).clamp(0.2, 3.0);
    let config = pdfcraft_render::RenderConfig { system_fonts: true, ..Default::default() };
    let mut r = pdfcraft_render::PageRenderer::new(bytes, config);
    let out = r.render(pdfcraft_render::RenderRequest {
        page: doc_page,
        kind: pdfcraft_render::RequestKind::Pixels,
        tile: None,
        scale,
        tag: 0,
        preview: true,
    });
    if out.error.is_some() || out.width == 0 || out.height == 0 {
        return None;
    }
    let img = egui::ColorImage::from_rgba_unmultiplied([out.width as usize, out.height as usize], &out.rgba);
    Some(if grayscale { crate::canvas::grayscale(img) } else { img })
}

#[cfg(not(target_arch = "wasm32"))]
fn find_preview_source(
    items: &[BatchPrintItem],
    session: &pdfcraft_engine::Session,
    all_sizes: &[(f64, f64)],
    global_idx: usize,
) -> Option<PreviewSource> {
    let mut page_idx = global_idx;
    for item in items.iter().filter(|i| i.selected) {
        if page_idx < item.page_sizes.len() {
            let bytes = item.bytes.clone().or_else(|| item.doc_id.and_then(|id| session.get(id)).map(|d| d.bytes.clone()));
            let size = all_sizes.get(global_idx).copied().unwrap_or((595.0, 842.0));
            return Some(PreviewSource { bytes, path: item.path.clone(), page: page_idx, size });
        }
        page_idx -= item.page_sizes.len();
    }
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn render_preview_image(src: PreviewSource, grayscale: bool) -> Option<egui::ColorImage> {
    let bytes = match src.bytes {
        Some(b) => b,
        None => std::fs::read(src.path?).ok().map(Arc::new)?,
    };
    render_bytes_image(bytes, src.page, src.size, grayscale)
}

#[cfg(target_arch = "wasm32")]
fn find_page_render_source_sync(items: &[BatchPrintItem], session: &pdfcraft_engine::Session, mut page_idx: usize) -> Option<(Arc<Vec<u8>>, usize)> {
    for item in items.iter().filter(|i| i.selected) {
        if page_idx < item.page_sizes.len() {
            let bytes = item.bytes.clone().or_else(|| item.doc_id.and_then(|id| session.get(id)).map(|d| d.bytes.clone()));
            return bytes.map(|b| (b, page_idx));
        }
        page_idx -= item.page_sizes.len();
    }
    None
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use craft::host::ManualJobs;
    use pdfcraft_engine::print::spool;

    use super::*;
    use crate::workflows::print_ui::PrintTasks;

    fn sample_item(draft: &mut BatchPrintDraft, name: &str, pages: usize, is_tab: bool) -> BatchPrintItem {
        let id = draft.allocate_item_id();
        BatchPrintItem {
            id,
            name: name.to_string(),
            path: None,
            doc_id: None,
            bytes: None,
            page_count: pages,
            page_sizes: vec![(595.0, 842.0); pages],
            page_labels: (1..=pages).map(|n| n.to_string()).collect(),
            selected: true,
            is_tab,
        }
    }

    #[test]
    fn batch_print_draft_selection_and_clearing() {
        let mut draft = BatchPrintDraft::default();
        let first = sample_item(&mut draft, "doc1.pdf", 5, true);
        let second = sample_item(&mut draft, "doc2.pdf", 10, false);
        let second_id = second.id;
        assert_ne!(first.id, second_id);
        draft.items.push(first);
        draft.items.push(second);

        assert_eq!(draft.items.len(), 2);
        assert_eq!(draft.items.iter().filter(|i| i.selected).map(|i| i.page_count).sum::<usize>(), 15);

        draft.select_all(false);
        assert!(!draft.items[0].selected);
        assert!(!draft.items[1].selected);

        draft.select_only_open();
        assert!(draft.items[0].selected);
        assert!(!draft.items[1].selected);

        draft.settings_initialized = true;
        draft.preview_sheet = 3;
        draft.scanning_folder = true;
        draft.clear();
        assert!(draft.items.is_empty());
        assert!(!draft.settings_initialized);
        assert!(!draft.scanning_folder);
        assert_eq!(draft.preview_sheet, 0);
        // Item IDs stay monotonic across clear() so a later session cannot collide with an earlier one.
        let third_id = draft.allocate_item_id();
        assert!(third_id > second_id);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn scan_folder_pdfs_reads_valid_pdfs_sorted_and_skips_non_pdfs() {
        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = TempDir(std::env::temp_dir().join(format!("pdfcraft-batch-print-test-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        std::fs::create_dir_all(&dir.0).unwrap();

        let valid = include_bytes!("../../tests/data/form.pdf");
        std::fs::write(dir.0.join("b.pdf"), valid).unwrap();
        std::fs::write(dir.0.join("a.PDF"), valid).unwrap();
        std::fs::write(dir.0.join("notes.txt"), b"not a pdf").unwrap();
        std::fs::write(dir.0.join("corrupt.pdf"), b"%PDF-broken").unwrap();

        let mut draft = BatchPrintDraft::default();
        draft.add_folder_pdfs(&dir.0);
        let names: Vec<&str> = draft.items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"a.PDF") && names.contains(&"b.pdf"));
        assert!(draft.items.iter().all(|i| i.selected && !i.is_tab && i.page_count > 0));
        // A scanned folder keeps paths, not file contents: printing and previews read on demand.
        assert!(draft.items.iter().all(|i| i.bytes.is_none() && i.path.is_some()));
        // The unreadable PDF is named, not silently dropped; a non-PDF file is not a skip.
        assert_eq!(draft.skipped_files, vec!["corrupt.pdf".to_string()]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn scanned(name: &str) -> FolderScan {
        let pdf =
            ScannedPdf { name: name.to_string(), path: PathBuf::from(name), page_sizes: vec![(595.0, 842.0)], page_labels: vec!["1".to_string()] };
        FolderScan { pdfs: vec![pdf], skipped: Vec::new() }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn folder_scan_results_are_dropped_after_clear_list_or_leaving_selection() {
        let mut draft = BatchPrintDraft::default();

        // Clear list while a scan is out: its result must not bring the files back.
        draft.begin_folder_scan(1);
        draft.cancel_folder_scans();
        assert!(!draft.scanning_folder);
        draft.finish_folder_scan(1, scanned("cleared.pdf"));
        assert!(draft.items.is_empty(), "a cancelled scan leaves the cleared list empty");

        // Two scans out: the first to finish keeps the indicator on until the last one does.
        draft.begin_folder_scan(2);
        draft.begin_folder_scan(3);
        draft.finish_folder_scan(2, scanned("a.pdf"));
        assert!(draft.scanning_folder, "another scan is still running");
        assert_eq!(draft.items.len(), 1);
        draft.finish_folder_scan(3, scanned("b.pdf"));
        assert!(!draft.scanning_folder);
        assert_eq!(draft.items.len(), 2);

        // A scan that finishes after the user moved on to settings never joins the print job.
        draft.begin_folder_scan(4);
        draft.step = BatchPrintStep::Settings;
        draft.finish_folder_scan(4, scanned("late.pdf"));
        assert_eq!(draft.items.len(), 2, "an unreviewed file is not added in the settings step");
        assert!(!draft.scanning_folder);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn batch_print_reads_two_sided_support_off_the_ui_thread() {
        let jobs = Arc::new(ManualJobs::new());
        let mut app = PdfCraftApp::for_unit_tests();
        let ctx = egui::Context::default();
        app.set_option(&ctx, "language", "en").unwrap();
        app.print_tasks = PrintTasks::new(jobs.clone(), craft::host::Wake::none());
        app.printer_source =
            Some(Arc::new(|| vec![spool::Printer { name: "Network".into(), default: true, two_sided: None, description: String::new() }]));
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = asked.clone();
        app.two_sided_source = Some(Arc::new(move |_| {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(true)
        }));
        let spooled = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let sent = spooled.clone();
        app.spooler = Some(Arc::new(move |_pdf, _job| {
            sent.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(String::new())
        }));

        let pdf = include_bytes!("../../tests/data/form.pdf").to_vec();
        app.open_bytes(&ctx, "one.pdf", None, pdf).unwrap();
        app.open_batch_print(&ctx);
        app.prepare_batch_print_settings();
        jobs.run_all();
        app.poll_print();
        app.print_draft.printer = Some("Network".into());
        app.print_draft.papers_loading = None;
        app.print_draft.two_sided.remove("Network");

        // The answer has not arrived: printing waits instead of asking the driver on this thread.
        assert!(!app.print_batch_now(&ctx));
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 0, "no driver query on the UI thread");
        assert_eq!(spooled.load(std::sync::atomic::Ordering::SeqCst), 0);

        // The background read answers; then the batch goes out.
        app.poll_print();
        jobs.run_all();
        app.poll_print();
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(app.print_batch_now(&ctx));
        jobs.run_all();
        app.poll_print();
        assert_eq!(spooled.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_failed_preview_render_is_not_asked_for_again() {
        let jobs = Arc::new(ManualJobs::new());
        let mut app = PdfCraftApp::for_unit_tests();
        app.print_tasks = PrintTasks::new(jobs.clone(), craft::host::Wake::none());
        app.batch_print.open = true;
        app.batch_print.session_id = 7;
        let key = (7, 0, app.print_draft.grayscale);
        app.print_tasks.batch_previews.submit(key, Priority::VISIBLE, |_| None);
        jobs.run_all();
        app.poll_batch_print();
        assert!(app.batch_print.preview_failed.contains(&(0, key.2)), "the failure is remembered");
        // A changed selection or setting clears previews, and with them the failure, to try again.
        app.batch_print.clear_previews();
        assert!(app.batch_print.preview_failed.is_empty());
    }

    #[test]
    fn sheet_count_follows_the_handling() {
        let mut draft = BatchPrintDraft::default();
        let item = sample_item(&mut draft, "five.pdf", 5, false);
        let items = vec![item];
        let mut print = PrintDraft::default();
        print.set_handling(Handling::Size);
        let one_per_sheet = batch_sheet_count(&print, &items);
        print.set_handling(Handling::Multiple);
        let imposed = batch_sheet_count(&print, &items);
        assert!(imposed < one_per_sheet, "several pages share a sheet: {imposed} vs {one_per_sheet}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn batch_print_reads_folder_files_on_the_print_job_thread() {
        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = TempDir(std::env::temp_dir().join(format!("pdfcraft-batch-print-bg-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        std::fs::create_dir_all(&dir.0).unwrap();
        std::fs::write(dir.0.join("doc.pdf"), include_bytes!("../../tests/data/form.pdf")).unwrap();

        let jobs = Arc::new(ManualJobs::new());
        let mut app = PdfCraftApp::for_unit_tests();
        let ctx = egui::Context::default();
        app.set_option(&ctx, "language", "en").unwrap();
        app.print_tasks = PrintTasks::new(jobs.clone(), craft::host::Wake::none());
        let spooled = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let sent = spooled.clone();
        app.spooler = Some(Arc::new(move |_pdf, _job| {
            sent.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(String::new())
        }));
        app.batch_print.open = true;
        app.batch_print.add_folder_pdfs(&dir.0);
        assert_eq!(app.batch_print.items.len(), 1);
        app.print_draft.printer = Some("Office".into());
        app.print_draft.papers_loading = None;

        assert!(app.print_batch_now(&ctx));
        jobs.run_all();
        app.poll_print();
        assert_eq!(spooled.load(std::sync::atomic::Ordering::SeqCst), 1, "the folder file is printed from its path");

        // Queued without touching the file: removing it before the job runs makes the job fail,
        // which only happens if the read is the job's, not the dialog's.
        app.batch_print.select_all(true);
        assert!(app.print_batch_now(&ctx));
        std::fs::remove_file(dir.0.join("doc.pdf")).unwrap();
        jobs.run_all();
        app.poll_print();
        assert_eq!(spooled.load(std::sync::atomic::Ordering::SeqCst), 1, "the missing file is not spooled");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn completion_only_deselects_matching_session_and_item_id() {
        let jobs = Arc::new(ManualJobs::new());
        let mut app = PdfCraftApp::for_unit_tests();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.print_tasks = PrintTasks::new(jobs.clone(), craft::host::Wake::none());
        app.spooler = Some(Arc::new(|_pdf, _job| Ok(String::new())));

        app.batch_print.open = true;
        app.batch_print.session_id = 1;
        let first = sample_item(&mut app.batch_print, "first.pdf", 1, true);
        let second = sample_item(&mut app.batch_print, "second.pdf", 1, true);
        let second_id = second.id;
        app.batch_print.items.push(first);
        app.batch_print.items.push(second);

        // Removing row 0 shifts `second` to index 0; completing `second_id` must still target `second`
        // and stale session jobs must not affect a newer session.
        app.batch_print.items.remove(0);
        let job = app.print_draft.job("second.pdf");
        app.send_to_printer("Office".into(), Vec::new(), job.clone(), Some((99, second_id))).unwrap();
        jobs.run_all();
        app.poll_print();
        assert!(app.batch_print.items[0].selected, "stale session completion leaves the active session untouched");

        app.send_to_printer("Office".into(), Vec::new(), job, Some((1, second_id))).unwrap();
        jobs.run_all();
        app.poll_print();
        assert!(!app.batch_print.items[0].selected, "matching session + item id deselects the printed item");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn batch_print_booklet_preserves_short_edge_duplex_when_driver_support_unknown() {
        let jobs = Arc::new(ManualJobs::new());
        let mut app = PdfCraftApp::for_unit_tests();
        let ctx = egui::Context::default();
        app.set_option(&ctx, "language", "en").unwrap();
        app.print_tasks = PrintTasks::new(jobs.clone(), craft::host::Wake::none());
        app.printer_source =
            Some(Arc::new(|| vec![spool::Printer { name: "Network".into(), default: true, two_sided: None, description: String::new() }]));

        let spooled: Arc<std::sync::Mutex<Vec<spool::Job>>> = Arc::default();
        let log = spooled.clone();
        app.spooler = Some(Arc::new(move |_pdf, job| {
            log.lock().unwrap().push(job.clone());
            Ok(String::new())
        }));

        let pdf = include_bytes!("../../tests/data/form.pdf").to_vec();
        app.open_bytes(&ctx, "one.pdf", None, pdf).unwrap();
        app.open_batch_print(&ctx);
        app.prepare_batch_print_settings();
        jobs.run_all();
        app.poll_print();

        app.print_draft.printer = Some("Network".into());
        app.print_draft.papers_loading = None;
        app.print_draft.handling = Handling::Booklet;

        assert!(app.print_batch_now(&ctx));
        jobs.run_all();
        app.poll_print();

        let jobs_sent = spooled.lock().unwrap();
        assert_eq!(jobs_sent.len(), 1);
        assert_eq!(jobs_sent[0].duplex, Some(spool::Duplex::ShortEdge));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn batch_print_dialog_ui_flow_scans_folder_renders_preview_and_spools() {
        use craft::host::{Host, Picked, ScriptedFiles};
        use egui_kittest::{Harness, kittest::Queryable};

        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = TempDir(std::env::temp_dir().join(format!("pdfcraft-ui-batch-print-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        std::fs::create_dir_all(&dir.0).unwrap();
        std::fs::write(dir.0.join("folder-doc.pdf"), include_bytes!("../../tests/data/form.pdf")).unwrap();

        let jobs = Arc::new(ManualJobs::new());
        let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![dir.0.clone()])]));
        let host = Arc::new(Host::builder(crate::APP_INFO).jobs(jobs.clone()).files(files).build());

        let spooled: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let log = spooled.clone();

        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
            PdfCraftApp::install_runtime(&cc.egui_ctx);
            let mut app = PdfCraftApp::for_unit_tests_on(host);
            app.set_option(&cc.egui_ctx, "language", "en").unwrap();
            app.printer_source =
                Some(Arc::new(|| vec![spool::Printer { name: "Office".into(), default: true, two_sided: None, description: String::new() }]));
            app.printer_papers_source = Some(Arc::new(|_| Vec::new()));
            app.default_paper_source = Some(Arc::new(|_| None));
            app.spooler = Some(Arc::new(move |_pdf, job| {
                log.lock().unwrap().push(job.title.clone());
                Ok(String::new())
            }));
            app.open_bytes(&cc.egui_ctx, "open-tab.pdf", None, include_bytes!("../../tests/data/form.pdf").to_vec()).unwrap();
            app
        });
        h.run_steps(4);

        let ctx = h.ctx.clone();
        h.state_mut().open_batch_print(&ctx);
        h.run_steps(3);
        assert!(h.state().batch_print.open);
        assert_eq!(h.state().batch_print.items.len(), 1);

        h.get_by_label("Add folder…").click();
        h.run_steps(3);
        jobs.run_all();
        h.run_steps(3);
        assert_eq!(h.state().batch_print.items.len(), 2, "folder PDF added off the UI thread");

        h.get_by_label("Print settings").click();
        for _ in 0..8 {
            h.run_steps(2);
            jobs.run_all();
        }
        h.run_steps(3);
        assert!(!h.state().batch_print.preview_cache.is_empty(), "sheet preview rendered off the UI thread");

        // Going back to document selection and returning to settings preserves the flow.
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Back to documents").click();
        h.run_steps(2);
        assert_eq!(h.state().batch_print.step as u8, BatchPrintStep::SelectFiles as u8);
        h.get_by_label("Print settings").click();
        for _ in 0..8 {
            h.run_steps(2);
            jobs.run_all();
        }
        h.run_steps(3);

        h.get_by_role_and_label(egui::accesskit::Role::Button, "Print").click();
        h.run_steps(3);
        jobs.run_all();
        h.run_steps(3);

        assert!(!h.state().batch_print.open);
        let titles = spooled.lock().unwrap();
        assert_eq!(titles.len(), 2);
        assert!(titles.contains(&"open-tab.pdf".to_string()));
        assert!(titles.contains(&"folder-doc.pdf".to_string()));
    }
}
