//! Header and footer ▸ Add to files… and Add Header and Footer ▸ Apply to Multiple Files…:
//! applies one header/footer configuration to several PDFs in a single run. Safe by default
//! (writes copies with a suffix or into a chosen folder), with explicit opt-in overwrite.
//! Per-file failures are skipped and reported at the end while valid files succeed.

use std::collections::HashSet;
#[cfg(not(target_arch = "wasm32"))]
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicU64, Ordering};

use craft::host::{PickRequest, WriteIntent};
use craft::pages::{PageRange, PageScope, Subset};
use craft::theme::variant::Tone;
use craft::ui::contract::{Bind, Show as _};
use craft::ui::dialog::dialog_id;
use craft::ui::display::{Shade, Text};
use craft::ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, Param, ParamDialog, ParamKind};
use pdfcraft_engine::{
    DocId, EditError, HEADER_FOOTER_MAX_BYTES, HEADER_FOOTER_MAX_FILES, HeaderFooter, HeaderFooterBatchError, Session, check_header_footer_batch,
};
use pdfcraft_render::OpenError;

use super::marks_ui::{
    DATE_FORMATS, MarginUnits, MarksDraft, PAGE_FORMATS, fill_header_footer_fields, header_footer_rows, read_header_footer_fields,
};
use crate::PdfCraftApp;

/// The dialog's key.
const KEY: &str = "edit.header_footer_files";
/// The batch-results dialog's key when multiple files fail.
const RESULTS_KEY: &str = "edit.header_footer_files.results";
/// Characters a copy prefix or suffix can't hold on any desktop system.
const NOT_IN_NAMES: &[char] = &['/', '\\', ':', '*', '?', '"', '<', '>', '|'];
#[cfg(not(target_arch = "wasm32"))]
const MAX_SYMLINK_HOPS: usize = 40;
#[cfg(not(target_arch = "wasm32"))]
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// What the dialog's fields ask for.
struct Request {
    files: Vec<PathBuf>,
    settings: HeaderFooter,
    range: PageRange,
    range_error: Option<String>,
    /// Whether the outputs go in a folder picked after OK, instead of beside each original.
    to_folder: bool,
    /// Whether to add `prefix` and `suffix` to each output file name, instead of keeping the original name.
    use_affix: bool,
    prefix: String,
    suffix: String,
    overwrite: bool,
    replace_existing: bool,
}

fn fill_batch_range_fields(fields: &mut DialogFields, range: &PageRange) {
    let scope = match range.scope {
        PageScope::Range => "range",
        _ => "all",
    };
    let subset = match range.subset {
        Subset::Odd => "odd",
        Subset::Even => "even",
        Subset::All => "all",
    };
    fields.set("hf_files.range_scope", FieldValue::Text(scope.into()));
    fields.set("hf_files.range_from", FieldValue::Text(range.from.max(1).to_string()));
    fields.set("hf_files.range_to", FieldValue::Text(range.to.map_or_else(String::new, |n| n.to_string())));
    fields.set("hf_files.range_subset", FieldValue::Text(subset.into()));
}

fn parse_batch_range(fields: &DialogFields) -> (PageRange, Option<String>) {
    let subset = match fields.text("hf_files.range_subset") {
        Some("odd") => Subset::Odd,
        Some("even") => Subset::Even,
        _ => Subset::All,
    };
    if fields.text("hf_files.range_scope") != Some("range") {
        return (PageRange { scope: PageScope::All, from: 1, to: None, subset }, None);
    }
    let from_raw = fields.text("hf_files.range_from").unwrap_or("").trim();
    let to_raw = fields.text("hf_files.range_to").unwrap_or("").trim();
    let from = match from_raw.parse::<usize>() {
        Ok(n) if n >= 1 => n,
        _ => {
            return (
                PageRange { scope: PageScope::Range, from: 1, to: None, subset },
                Some(tl!("Enter a starting page number of 1 or higher.").to_owned()),
            );
        }
    };
    let to = if to_raw.is_empty() {
        None
    } else {
        match to_raw.parse::<usize>() {
            Ok(n) if n >= from => Some(n),
            Ok(_) => {
                return (
                    PageRange { scope: PageScope::Range, from, to: None, subset },
                    Some(tl!("The ending page must be greater than or equal to the starting page.").to_owned()),
                );
            }
            Err(_) => {
                return (
                    PageRange { scope: PageScope::Range, from, to: None, subset },
                    Some(tl!("Enter a valid ending page number, or leave it blank for the last page.").to_owned()),
                );
            }
        }
    };
    (PageRange { scope: PageScope::Range, from, to, subset }, None)
}

impl Request {
    fn read(fields: &DialogFields, units: &MarginUnits) -> Self {
        let files = fields
            .list("files")
            .map(|items| items.iter().filter_map(|item| if let FieldValue::Text(path) = item { Some(PathBuf::from(path)) } else { None }).collect())
            .unwrap_or_default();
        let mut draft = MarksDraft::default();
        read_header_footer_fields(&mut draft, fields, units);
        let (range, range_error) = parse_batch_range(fields);
        let to_folder = fields.text("place") == Some("folder");
        let use_affix = fields.text("naming") != Some("keep");
        let prefix = fields.text("hf_files.prefix").unwrap_or_default().to_owned();
        let suffix = fields.text("hf_files.suffix").unwrap_or_default().to_owned();
        let overwrite = fields.bool("hf_files.overwrite").unwrap_or(false);
        let replace_existing = fields.bool("hf_files.replace").unwrap_or(false);
        Request { files, settings: draft.hf, range, range_error, to_folder, use_affix, prefix, suffix, overwrite, replace_existing }
    }

    /// Why Apply can't run yet, if it can't.
    fn refusal(&self) -> Option<String> {
        if self.files.is_empty() {
            return Some(tl!("Add the files to apply the header and footer to.").to_owned());
        }
        if let Some(error) = &self.range_error {
            return Some(error.clone());
        }
        if let Err(error) = check_header_footer_batch(&self.settings, self.files.len()) {
            return Some(batch_problem(&error));
        }
        if self.use_affix {
            if self.prefix.contains(NOT_IN_NAMES) || self.prefix.chars().any(char::is_control) {
                return Some(tl!("The prefix can't contain / \\ : * ? \" < > |").to_owned());
            }
            if self.suffix.contains(NOT_IN_NAMES) || self.suffix.chars().any(char::is_control) {
                return Some(tl!("The suffix can't contain / \\ : * ? \" < > |").to_owned());
            }
        }
        if !self.overwrite && !self.to_folder && (!self.use_affix || (self.prefix.is_empty() && self.suffix.is_empty())) {
            return Some(tl!("Copies in the same folder need a prefix or suffix, or enable Overwrite existing files.").to_owned());
        }
        None
    }
}

fn too_many() -> String {
    crate::i18n::fmt(tl!("A run updates at most {n} files."), &[("n", &HEADER_FOOTER_MAX_FILES.to_string())])
}

/// What is wrong with a header/footer batch request, in the UI language.
fn batch_problem(error: &HeaderFooterBatchError) -> String {
    match error {
        HeaderFooterBatchError::Count => too_many(),
        HeaderFooterBatchError::EmptyText => tl!("Enter text in at least one header or footer box.").to_owned(),
        HeaderFooterBatchError::Undrawable(ch) => crate::i18n::fmt(tl!("The chosen font can't draw '{ch}'."), &[("ch", &ch.to_string())]),
    }
}

/// One-line summary of the configured header/footer boxes for focused mode.
fn settings_summary(settings: &HeaderFooter) -> String {
    const LABELS: [&str; 6] = ["Top left", "Top center", "Top right", "Bottom left", "Bottom center", "Bottom right"];
    let parts: Vec<String> = settings
        .text
        .iter()
        .enumerate()
        .filter(|(_, text)| !text.trim().is_empty())
        .map(|(idx, text)| format!("{}: {}", tl!(LABELS[idx]), text.trim()))
        .collect();
    if parts.is_empty() { tl!("No header or footer text configured.").to_owned() } else { parts.join(" · ") }
}

/// The dialog over the values: in focused mode (from Add Header and Footer ▸ Apply to Multiple
/// Files…), the header/footer settings are carried from the draft and summarized; in standalone
/// mode (from Header and footer ▸ Add to files…), the full header/footer fields are shown too.
fn dialog(fields: &mut DialogFields, open: Vec<PathBuf>, units: MarginUnits, focused: bool) -> ParamDialog<'_> {
    let request = Request::read(fields, &units);
    let refusal = request.refusal();
    let summary = focused.then(|| settings_summary(&request.settings));
    let overwrite = request.overwrite;

    let mut params = Vec::new();
    if !focused {
        params.extend(header_footer_rows(units, None));
        let scopes = vec![("all".to_owned(), tl!("All pages").into()), ("range".to_owned(), tl!("Pages from").into())];
        let subsets = vec![
            ("all".to_owned(), tl!("All pages in range").into()),
            ("odd".to_owned(), tl!("Odd pages only").into()),
            ("even".to_owned(), tl!("Even pages only").into()),
        ];
        params.push(Param::new("hf_files.range_scope", tl!("Pages"), ParamKind::choice(scopes, Some("all".into()))));
        params.push(Param::new("hf_files.range_from", tl!("From"), ParamKind::text("1")).enabled_when("hf_files.range_scope", "range"));
        params.push(
            Param::new("hf_files.range_to", tl!("To (blank = last)"), ParamKind::text(""))
                .enabled_when("hf_files.range_scope", "range")
                .beside_previous(),
        );
        params.push(Param::new("hf_files.range_subset", tl!("Subset"), ParamKind::choice(subsets, Some("all".into()))));
    }
    params.push(Param::files("files", tl!("Files")).open_files(open));
    let places = vec![("same".to_owned(), tl!("Same folder as each original").into()), ("folder".to_owned(), tl!("In a folder I choose").into())];
    let naming = vec![("affix".to_owned(), tl!("Add prefix or suffix").into()), ("keep".to_owned(), tl!("Keep original file names").into())];
    params.push(Param::new("place", tl!("Save output"), ParamKind::choice(places, Some("same".into()))));
    params.push(Param::new("naming", tl!("File naming"), ParamKind::choice(naming, Some("affix".into()))));
    params.push(Param::new("hf_files.prefix", tl!("Prefix"), ParamKind::text("")).enabled_when("naming", "affix"));
    params.push(Param::new("hf_files.suffix", tl!("Suffix"), ParamKind::text("_HeaderFooter")).enabled_when("naming", "affix").beside_previous());
    params.push(Param::new("hf_files.overwrite", tl!("Overwrite existing files"), ParamKind::bool(false)));
    params.push(Param::new("hf_files.replace", tl!("Replace existing headers and footers"), ParamKind::bool(false)));

    let shown = refusal.clone();
    let title = if focused { tl!("Apply Header & Footer to Multiple Files") } else { tl!("Add Header & Footer to Files") };
    let mut dialog = ParamDialog::new(KEY, title, params)
        .values(Bind::bound(fields))
        .ok_label(tl!("Apply").into())
        .ok_enabled(refusal.is_none())
        .extra_buttons(if focused {
            Vec::new()
        } else {
            vec![("insert.page".to_string(), tl!("Insert Page Number").into()), ("insert.date".to_string(), tl!("Insert Date").into())]
        })
        .below(move |ui, _| {
            if let Some(line) = &summary {
                Text::new(line.clone()).shade(Shade::Muted).show(ui);
            }
            if let Some(line) = &shown {
                Text::new(line.clone()).tone(Tone::Bad).show(ui);
            }
            if overwrite {
                Text::new(tl!("Existing files with matching names will be overwritten. Unsaved open tabs will be skipped."))
                    .tone(Tone::Warn)
                    .show(ui);
            } else {
                Text::new(tl!("Copies are written; existing files are not overwritten.")).show(ui);
            }
        });
    if let Some(reason) = refusal {
        dialog = dialog.ok_reason(reason.into());
    }
    dialog
}

/// The size of `path`, when it is a file on a disk this process can see.
fn size_on_disk(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().filter(std::fs::Metadata::is_file).map(|meta| meta.len())
}

/// The run's bytes after `read` and `len` more, if they stay within `max_bytes`.
fn within(read: u64, len: u64, max_bytes: u64) -> Option<u64> {
    read.checked_add(len).filter(|total| *total <= max_bytes)
}

fn name_of(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// Where each output goes: `<prefix><stem><suffix>.pdf` when `use_affix`, or the original
/// filename unchanged when keeping original names, in `folder` or beside each original.
fn targets(files: &[PathBuf], use_affix: bool, prefix: &str, suffix: &str, folder: Option<&Path>) -> Vec<PathBuf> {
    files
        .iter()
        .map(|source| {
            let dir = folder.map_or_else(|| source.parent().map(Path::to_path_buf).unwrap_or_default(), Path::to_path_buf);
            if use_affix {
                let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                dir.join(format!("{prefix}{stem}{suffix}.pdf"))
            } else if let Some(name) = source.file_name() {
                dir.join(name)
            } else {
                let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                dir.join(format!("{stem}.pdf"))
            }
        })
        .collect()
}

/// Resolves symlink chains even when the final target does not yet exist (dangling symlinks).
#[cfg(not(target_arch = "wasm32"))]
fn resolve_symlinks(path: &Path) -> PathBuf {
    let mut current = path.to_path_buf();
    for _ in 0..MAX_SYMLINK_HOPS {
        if let Ok(canon) = std::fs::canonicalize(&current) {
            return canon;
        }
        match std::fs::read_link(&current) {
            Ok(link) => {
                current = if link.is_absolute() {
                    link
                } else if let Some(parent) = current.parent() {
                    parent.join(link)
                } else {
                    link
                };
            }
            Err(_) => break,
        }
    }
    if let (Some(parent), Some(name)) = (current.parent(), current.file_name())
        && let Ok(p) = std::fs::canonicalize(parent)
    {
        return p.join(name);
    }
    current
}

/// Returns whether the volume holding `path` is case-insensitive on macOS by checking if a
/// case-toggled spelling of an existing ancestor canonicalizes to the same path.
#[cfg(target_os = "macos")]
fn macos_path_is_case_insensitive(path: &Path) -> bool {
    let mut cur = Some(path);
    while let Some(dir) = cur {
        if let (Ok(canon), Some(parent), Some(name)) = (std::fs::canonicalize(dir), dir.parent(), dir.file_name().and_then(|n| n.to_str())) {
            if let Some((idx, ch)) = name.char_indices().find(|(_, c)| c.is_ascii_alphabetic()) {
                let flipped = if ch.is_ascii_lowercase() { ch.to_ascii_uppercase() } else { ch.to_ascii_lowercase() };
                let mut alt = String::with_capacity(name.len());
                alt.push_str(&name[..idx]);
                alt.push(flipped);
                alt.push_str(&name[idx + ch.len_utf8()..]);
                return std::fs::canonicalize(parent.join(alt)).ok().as_ref() == Some(&canon);
            }
        }
        cur = dir.parent();
    }
    true
}

/// A path as compared for "the same file": resolves filesystem aliases (including dangling
/// symlinks and relative vs absolute spellings) when the path or its parent exists on disk,
/// falls back to lexical normalization for in-memory or non-existent paths, and case-folds on
/// Windows and case-insensitive macOS volumes.
fn same_key(path: &Path) -> String {
    #[cfg(not(target_arch = "wasm32"))]
    let resolved = resolve_symlinks(path);
    #[cfg(target_arch = "wasm32")]
    let resolved = path.to_path_buf();

    #[cfg(windows)]
    let raw = resolved.to_string_lossy().replace('\\', "/");
    #[cfg(not(windows))]
    let raw = resolved.to_string_lossy();
    let raw = raw.strip_prefix("//?/").unwrap_or(&raw);
    let mut parts: Vec<String> = Vec::new();
    for segment in raw.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if matches!(parts.last(), Some(prev) if prev != "..") {
                    parts.pop();
                } else {
                    parts.push("..".into());
                }
            }
            other => parts.push(other.to_owned()),
        }
    }
    let normalized = parts.join("/");
    #[cfg(windows)]
    {
        normalized.to_lowercase()
    }
    #[cfg(target_os = "macos")]
    {
        if macos_path_is_case_insensitive(&resolved) { normalized.to_lowercase() } else { normalized }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        normalized
    }
}

/// Refuses duplicate target paths within a single run (even when `overwrite` is enabled) and
/// refuses any output that would overwrite a different entry's input.
fn refuse_target_collisions(sources: &[PathBuf], targets: &[PathBuf]) -> Result<(), String> {
    let mut taken = HashSet::new();
    for target in targets {
        if !taken.insert(same_key(target)) {
            let name = name_of(target);
            return Err(crate::i18n::fmt(tl!("two output files would be named {name}"), &[("name", &name)]));
        }
    }
    let source_keys: Vec<String> = sources.iter().map(|s| same_key(s)).collect();
    for (i, target) in targets.iter().enumerate() {
        let key = same_key(target);
        if source_keys.iter().enumerate().any(|(j, src)| j != i && *src == key) {
            let name = name_of(target);
            return Err(crate::i18n::fmt(tl!("{name} is also an input file in this run"), &[("name", &name)]));
        }
    }
    Ok(())
}

/// Summary of one batch run.
struct BatchOutcome {
    succeeded: usize,
    failed: Vec<(PathBuf, String)>,
}

impl PdfCraftApp {
    /// Header and footer ▸ Add to files… (standalone mode; works even with no document open).
    pub(crate) fn open_header_footer_files(&mut self, ctx: &egui::Context) {
        self.open_header_footer_files_inner(ctx, false);
    }

    /// Add Header and Footer ▸ Apply to Multiple Files… (focused mode; carries the current draft
    /// and pre-populates the active document's file if it is on disk).
    pub(crate) fn open_header_footer_files_from_draft(&mut self, ctx: &egui::Context) {
        self.open_header_footer_files_inner(ctx, true);
    }

    fn open_header_footer_files_inner(&mut self, ctx: &egui::Context, focused: bool) {
        if cfg!(target_arch = "wasm32") {
            self.notify(tl!("Applying headers and footers to multiple files is only available in the desktop app."));
            return;
        }
        let units = MarginUnits::of(self.units);
        let mut fields = DialogFields::new();
        fill_header_footer_fields(&mut fields, &self.marks_draft, &units, false);
        fill_batch_range_fields(&mut fields, &self.marks_draft.range);
        fields.set("hf_files.focused", FieldValue::Bool(focused));
        fields.set("place", FieldValue::Text("same".into()));
        fields.set("naming", FieldValue::Text("affix".into()));
        fields.set("hf_files.prefix", FieldValue::Text(String::new()));
        fields.set("hf_files.suffix", FieldValue::Text("_HeaderFooter".into()));
        fields.set("hf_files.overwrite", FieldValue::Bool(false));
        fields.set("hf_files.replace", FieldValue::Bool(false));
        if focused && let Some(path) = self.active_ids().and_then(|(_, id)| self.session.get(id)).and_then(|d| d.path.as_ref()) {
            fields.set("files", FieldValue::List(vec![FieldValue::Text(path.clone())]));
        }
        self.open_header_footer_files_with_fields(ctx, fields, focused);
    }

    fn open_header_footer_files_with_fields(&mut self, ctx: &egui::Context, fields: DialogFields, focused: bool) {
        let units = MarginUnits::of(self.units);
        let open: Vec<PathBuf> = self.session.docs().iter().filter_map(|d| d.path.as_ref().map(PathBuf::from)).collect();
        let dialog = HostedParamDialog::new(ctx, KEY, fields, move |fields| dialog(fields, open.clone(), units, focused));
        crate::dialogs::host::open(self, dialog);
    }

    /// Opens a scrollable summary dialog listing every failed file and its reason when more than
    /// one file failed in a batch run.
    fn open_header_footer_results(&mut self, ctx: &egui::Context, succeeded: usize, total: usize, failed: Vec<(PathBuf, String)>) {
        let summary = if succeeded == 0 {
            crate::i18n::fmt(tl!("Couldn't add header & footer to any of the {total} files:"), &[("total", &total.to_string())])
        } else {
            crate::i18n::fmt(
                tl!("Added header & footer to {ok} of {total} files. Skipped {skipped}:"),
                &[("ok", &succeeded.to_string()), ("total", &total.to_string()), ("skipped", &failed.len().to_string())],
            )
        };
        let lines: Vec<String> = failed.into_iter().map(|(path, reason)| format!("{}: {reason}", name_of(&path))).collect();
        let dialog = HostedParamDialog::new(ctx, RESULTS_KEY, DialogFields::new(), move |fields| {
            let summary = summary.clone();
            let lines = lines.clone();
            ParamDialog::new(RESULTS_KEY, tl!("Header & Footer Batch Results"), Vec::new())
                .values(Bind::bound(fields))
                .ok_label(tl!("Close").into())
                .below(move |ui, _| {
                    Text::new(summary.clone()).show(ui);
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        for line in &lines {
                            Text::new(line.clone()).tone(Tone::Bad).show(ui);
                        }
                    });
                })
        });
        crate::dialogs::host::open(self, dialog);
    }

    /// One pass of the open multi-file header & footer dialog: handles colour picker and token
    /// insertion buttons while open, and runs the batch once Apply is clicked.
    pub(crate) fn header_footer_files_pass(&mut self, ctx: &egui::Context) {
        let _ = self.dialogs.take_by_id::<HostedParamDialog>(dialog_id(RESULTS_KEY));
        let id = dialog_id(KEY);
        if let Some(answer) = self.dialogs.take_by_id::<HostedParamDialog>(id) {
            let Some(result) = answer.ok() else { return };
            let units = MarginUnits::of(self.units);
            read_header_footer_fields(&mut self.marks_draft, &result.fields, &units);
            let request = Request::read(&result.fields, &units);
            self.marks_draft.range = request.range;
            if let Some(reason) = request.refusal() {
                self.notify(reason);
                return;
            }
            if request.to_folder {
                let saved_fields = result.fields.clone();
                let focused = saved_fields.bool("hf_files.focused").unwrap_or(false);
                let pick = PickRequest::folder(KEY).title(tl!("Choose a folder for the output files"));
                self.pick_file(pick, None, move |app, ctx, picked| {
                    if let Some(dir) = picked.first_path() {
                        app.run_header_footer_files(ctx, &request, Some(&dir));
                    } else {
                        app.open_header_footer_files_with_fields(ctx, saved_fields, focused);
                    }
                });
            } else {
                self.run_header_footer_files(ctx, &request, None);
            }
            return;
        }
        if !self.dialogs.stack().contains(id) {
            return;
        }
        let (fields, colour, action) = {
            let Some(dialog) = self.dialogs.get_mut_by_id::<HostedParamDialog>(id) else {
                return;
            };
            (dialog.fields().clone(), dialog.pick_color(), dialog.take_action())
        };
        if let Some(request) = colour {
            let key = request.key.clone();
            self.open_colour_picker(crate::colour_picker::PickerHost::App, request, move |app: &mut PdfCraftApp, _: &egui::Context, colour| {
                if let Some(dialog) = app.dialogs.get_mut_by_id::<HostedParamDialog>(dialog_id(KEY)) {
                    dialog.answer_color(key, colour);
                }
            });
        }
        if let Some(action) = action {
            let (formats, key): (&[&str], _) = if action == "insert.page" { (&PAGE_FORMATS, "page_format") } else { (&DATE_FORMATS, "date_format") };
            let format = fields.text(key).and_then(|k| k.parse::<usize>().ok()).and_then(|k| formats.get(k));
            let focused = fields.int("hf.focused").map_or(0, |k| k.clamp(0, 5));
            if let Some(format) = format {
                let box_key = format!("hf.text.{focused}");
                let text = format!("{}{format}", fields.text(&box_key).unwrap_or_default());
                if let Some(dialog) = self.dialogs.get_mut_by_id::<HostedParamDialog>(id) {
                    dialog.set_field(box_key, FieldValue::Text(text));
                }
            }
        }
    }

    /// Runs the batch and posts the user-facing notification.
    fn run_header_footer_files(&mut self, ctx: &egui::Context, request: &Request, folder: Option<&Path>) {
        let targets = targets(&request.files, request.use_affix, &request.prefix, &request.suffix, folder);
        if let Err(reason) = refuse_target_collisions(&request.files, &targets) {
            self.notify(crate::i18n::fmt(tl!("Nothing was updated: {reason}"), &[("reason", &reason)]));
            return;
        }
        let outcome = self.apply_header_footer_batch(ctx, request, &targets, HEADER_FOOTER_MAX_BYTES);
        let total = request.files.len();
        if outcome.failed.is_empty() {
            if outcome.succeeded == 1 {
                self.notify(tl!("Added header & footer to 1 file.").to_owned());
            } else {
                let n = outcome.succeeded.to_string();
                self.notify_fmt("Added header & footer to {n} files.", &[("n", &n)]);
            }
        } else if outcome.failed.len() == 1 {
            let (_, first) = &outcome.failed[0];
            if outcome.succeeded == 0 {
                self.notify_fmt("Couldn't add header & footer to any files: {reason}", &[("reason", first)]);
            } else {
                let ok = outcome.succeeded.to_string();
                let tot = total.to_string();
                self.notify_fmt(
                    "Added header & footer to {ok} of {total} files; skipped 1: {reason}",
                    &[("ok", &ok), ("total", &tot), ("reason", first)],
                );
            }
        } else {
            let skipped = outcome.failed.len().to_string();
            let tot = total.to_string();
            if outcome.succeeded == 0 {
                self.notify_fmt("Couldn't add header & footer to any of the {total} files.", &[("total", &tot)]);
            } else {
                let ok = outcome.succeeded.to_string();
                self.notify_fmt(
                    "Added header & footer to {ok} of {total} files; skipped {skipped}.",
                    &[("ok", &ok), ("total", &tot), ("skipped", &skipped)],
                );
            }
            self.open_header_footer_results(ctx, outcome.succeeded, total, outcome.failed);
        }
    }

    /// Applies `request` to each `(source, target)` pair independently, skipping failed files and
    /// refreshing clean open tabs when overwritten.
    fn apply_header_footer_batch(&mut self, ctx: &egui::Context, request: &Request, targets: &[PathBuf], max_bytes: u64) -> BatchOutcome {
        let mut succeeded = 0usize;
        let mut failed = Vec::new();
        let mut budget = BatchBudget { read: 0, written: 0, max_bytes };

        for (source, target) in request.files.iter().zip(targets) {
            match self.apply_one_header_footer_file(ctx, source, target, request, &mut budget) {
                Ok(()) => succeeded += 1,
                Err(reason) => failed.push((source.clone(), reason)),
            }
        }
        BatchOutcome { succeeded, failed }
    }

    /// Finds an open tab matching `target`, returning `(id, has_unsaved_work)`.
    fn open_tab_for(&self, target: &Path) -> Option<(DocId, bool)> {
        let want = same_key(target);
        self.session.docs().iter().find(|doc| doc.path.as_deref().is_some_and(|p| same_key(Path::new(p)) == want)).map(|doc| {
            let unsaved = doc.dirty || self.views.iter().enumerate().any(|(i, v)| v.id == doc.id && self.has_unsaved_work(i));
            (doc.id, unsaved)
        })
    }

    /// Writes `bytes` to `target`. When `overwrite` is false and `target` lives in a real
    /// directory on disk, publishes atomically without clobbering any file created concurrently
    /// while still enforcing [`crate::agent_scope`].
    fn write_header_footer_output(&self, target: &Path, bytes: &[u8], overwrite: bool) -> Result<(), String> {
        let target_name = name_of(target);
        if !overwrite {
            if self.host.files().exists(target) {
                return Err(crate::i18n::fmt(tl!("{name} already exists"), &[("name", &target_name)]));
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(parent) = target.parent().filter(|p| p.is_dir()) {
                crate::agent_scope::check(target, crate::agent_scope::FileUse::Write)
                    .map_err(|e| crate::i18n::fmt(tl!("couldn't write {name}: {e}"), &[("name", &target_name), ("e", &e)]))?;
                return write_noclobber_disk(parent, target, bytes, &target_name);
            }
            self.host
                .files()
                .write(target, bytes, WriteIntent::SaveAs)
                .map(|_| ())
                .map_err(|e| crate::i18n::fmt(tl!("couldn't write {name}: {e}"), &[("name", &target_name), ("e", &e.to_string())]))
        } else {
            let intent = if self.host.files().exists(target) { WriteIntent::Save } else { WriteIntent::SaveAs };
            self.host
                .files()
                .write(target, bytes, intent)
                .map(|_| ())
                .map_err(|e| crate::i18n::fmt(tl!("couldn't write {name}: {e}"), &[("name", &target_name), ("e", &e.to_string())]))
        }
    }

    /// Processes a single `(source, target)` file in a private `Session`.
    fn apply_one_header_footer_file(
        &mut self,
        ctx: &egui::Context,
        source: &Path,
        target: &Path,
        request: &Request,
        budget: &mut BatchBudget,
    ) -> Result<(), String> {
        let source_name = name_of(source);
        let target_name = name_of(target);

        if !request.overwrite && self.host.files().exists(target) {
            return Err(crate::i18n::fmt(tl!("{name} already exists"), &[("name", &target_name)]));
        }
        if let Some((_, true)) = self.open_tab_for(source) {
            return Err(crate::i18n::fmt(tl!("{name} has unsaved changes in an open tab"), &[("name", &source_name)]));
        }
        let open_tab = self.open_tab_for(target);
        if let Some((_, true)) = open_tab {
            return Err(crate::i18n::fmt(tl!("{name} has unsaved changes in an open tab"), &[("name", &target_name)]));
        }

        let too_big = |file_name: &str| {
            let mb = (budget.max_bytes / (1024 * 1024)).to_string();
            crate::i18n::fmt(tl!("the files come to more than {n} MB at {name}"), &[("n", &mb), ("name", file_name)])
        };
        if size_on_disk(source).is_some_and(|len| within(budget.read, len, budget.max_bytes).is_none()) {
            return Err(too_big(&source_name));
        }
        let bytes = self
            .host
            .files()
            .read(source)
            .map_err(|e| crate::i18n::fmt(tl!("couldn't read {name}: {e}"), &[("name", &source_name), ("e", &e.to_string())]))?;
        budget.read =
            u64::try_from(bytes.len()).ok().and_then(|len| within(budget.read, len, budget.max_bytes)).ok_or_else(|| too_big(&source_name))?;

        let mut session = Session::new();
        session.set_javascript(self.session.javascript());
        let id = session.open(source_name.clone(), None, Arc::new(bytes), None).map_err(|e| match e {
            OpenError::NeedsPassword | OpenError::WrongPassword => crate::i18n::fmt(tl!("{name} is password-protected"), &[("name", &source_name)]),
            other => crate::i18n::fmt(tl!("couldn't open {name}: {e}"), &[("name", &source_name), ("e", &other.to_string())]),
        })?;
        if session.get(id).is_some_and(pdfcraft_engine::Document::is_signed) {
            return Err(crate::i18n::fmt(tl!("{name} is signed, and updating it would break the signature"), &[("name", &source_name)]));
        }
        let page_count = session.get(id).map_or(0, |d| d.info.pages.len());
        if page_count == 0 {
            return Err(crate::i18n::fmt(tl!("{name} has no pages"), &[("name", &source_name)]));
        }
        let pages = request.range.pages(page_count, 0, &[]);
        if pages.is_empty() {
            return Err(crate::i18n::fmt(tl!("{name} has no pages in the chosen page range"), &[("name", &source_name)]));
        }
        let failed = |e: EditError| crate::i18n::fmt(tl!("couldn't update {name}: {e}"), &[("name", &source_name), ("e", &e.to_string())]);
        session.add_header_footer(id, pages, request.settings.clone(), request.replace_existing).map_err(failed)?;
        let out_bytes = session.save_full_bytes(id).map_err(failed)?;
        session.check_save(id, &out_bytes).map_err(failed)?;

        let next_written =
            u64::try_from(out_bytes.len()).ok().and_then(|len| within(budget.written, len, budget.max_bytes)).ok_or_else(|| too_big(&target_name))?;
        self.write_header_footer_output(target, &out_bytes, request.overwrite)?;
        budget.written = next_written;

        if let Some((open_id, false)) = open_tab {
            self.reload_doc_bytes(ctx, open_id, target, out_bytes);
        }
        Ok(())
    }
}

struct BatchBudget {
    read: u64,
    written: u64,
    max_bytes: u64,
}

/// Atomically publishes `bytes` to `target` without overwriting an existing file.
#[cfg(not(target_arch = "wasm32"))]
fn write_noclobber_disk(parent: &Path, target: &Path, bytes: &[u8], target_name: &str) -> Result<(), String> {
    let pid = std::process::id();
    let mut tmp_path = None;
    let mut tmp_file = None;
    for _ in 0..64 {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".pdfcraft-hf-{pid}-{seq}.tmp"));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Ok(file) => {
                tmp_path = Some(candidate);
                tmp_file = Some(file);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(crate::i18n::fmt(tl!("couldn't write {name}: {e}"), &[("name", target_name), ("e", &e.to_string())])),
        }
    }
    let (Some(tmp_path), Some(mut tmp_file)) = (tmp_path, tmp_file) else {
        return Err(crate::i18n::fmt(tl!("couldn't write {name}: couldn't create temporary file"), &[("name", target_name)]));
    };
    if let Err(e) = tmp_file.write_all(bytes).and_then(|()| tmp_file.sync_all()) {
        drop(tmp_file);
        let _ = std::fs::remove_file(&tmp_path);
        return Err(crate::i18n::fmt(tl!("couldn't write {name}: {e}"), &[("name", target_name), ("e", &e.to_string())]));
    }
    drop(tmp_file);

    let link_result = std::fs::hard_link(&tmp_path, target);
    let _ = std::fs::remove_file(&tmp_path);
    match link_result {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(crate::i18n::fmt(tl!("{name} already exists"), &[("name", target_name)])),
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
            // Filesystems without hard links (e.g. FAT32/exFAT): fall back to create_new directly.
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(target).map_err(|err| {
                if err.kind() == std::io::ErrorKind::AlreadyExists {
                    crate::i18n::fmt(tl!("{name} already exists"), &[("name", target_name)])
                } else {
                    crate::i18n::fmt(tl!("couldn't write {name}: {e}"), &[("name", target_name), ("e", &err.to_string())])
                }
            })?;
            if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                drop(file);
                let _ = std::fs::remove_file(target);
                return Err(crate::i18n::fmt(tl!("couldn't write {name}: {e}"), &[("name", target_name), ("e", &err.to_string())]));
            }
            Ok(())
        }
        Err(e) => Err(crate::i18n::fmt(tl!("couldn't write {name}: {e}"), &[("name", target_name), ("e", &e.to_string())])),
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use craft::host::{Host, ScriptedFiles};

    use super::*;

    fn settings_with_footer(text: &str) -> HeaderFooter {
        let mut settings = HeaderFooter::default();
        settings.text[4] = text.to_owned();
        settings
    }

    fn request(files: Vec<PathBuf>) -> Request {
        Request {
            files,
            settings: settings_with_footer("ACME Corp — 555-0100"),
            range: PageRange::default(),
            range_error: None,
            to_folder: false,
            use_affix: true,
            prefix: String::new(),
            suffix: "_HeaderFooter".into(),
            overwrite: false,
            replace_existing: false,
        }
    }

    fn app(files: ScriptedFiles) -> PdfCraftApp {
        PdfCraftApp::for_unit_tests_on(Arc::new(Host::builder(crate::APP_INFO).files(Arc::new(files)).build()))
    }

    fn sample_pdf() -> Vec<u8> {
        b"%PDF-1.7\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R >> endobj\n\
trailer << /Root 1 0 R >>\n\
%%EOF"
            .to_vec()
    }

    #[test]
    fn file_count_cap_is_refused_before_reading() {
        let files = |n| (0..n).map(|i| PathBuf::from(format!("{i}.pdf"))).collect();
        assert_eq!(request(files(HEADER_FOOTER_MAX_FILES)).refusal(), None);
        assert_eq!(request(files(HEADER_FOOTER_MAX_FILES + 1)).refusal(), Some(too_many()));
    }

    #[test]
    fn same_folder_without_affix_requires_overwrite() {
        let mut req = request(vec![PathBuf::from("a.pdf")]);
        req.use_affix = false;
        assert!(req.refusal().is_some(), "same folder + keep original name must be refused without overwrite");

        req.overwrite = true;
        assert_eq!(req.refusal(), None, "same folder + keep original name is allowed when overwrite is opted in");
    }

    #[test]
    fn duplicate_target_paths_are_refused_even_with_overwrite() {
        let a = PathBuf::from("dir1/doc.pdf");
        let b = PathBuf::from("dir2/doc.pdf");
        let scripted = ScriptedFiles::new().with_file(&a, sample_pdf()).with_file(&b, sample_pdf());
        let mut app = app(scripted);
        let ctx = egui::Context::default();

        let mut req = request(vec![a, b]);
        req.use_affix = false;
        req.overwrite = true;
        app.run_header_footer_files(&ctx, &req, Some(Path::new("out")));
        assert!(!app.host.files().exists(&PathBuf::from("out/doc.pdf")), "colliding outputs must write nothing");
    }

    #[test]
    fn cross_entry_output_input_collision_is_refused() {
        let a = PathBuf::from("dir/a.pdf");
        let b = PathBuf::from("dir/a_HeaderFooter.pdf");
        let out = targets(&[a.clone(), b.clone()], true, "", "_HeaderFooter", None);
        let err = refuse_target_collisions(&[a, b], &out).expect_err("output colliding with another entry's input must be refused");
        assert!(err.contains("a_HeaderFooter.pdf"), "{err}");
    }

    #[test]
    fn page_range_filters_pages_and_skips_files_with_no_matching_pages() {
        let p = PathBuf::from("batch/one.pdf");
        let scripted = ScriptedFiles::new().with_file(&p, sample_pdf());
        let mut app = app(scripted);
        let ctx = egui::Context::default();

        let mut req = request(vec![p.clone()]);
        req.range = PageRange { scope: craft::pages::PageScope::Range, from: 2, to: Some(5), subset: craft::pages::Subset::All };
        let out = targets(&req.files, req.use_affix, &req.prefix, &req.suffix, None);

        let outcome = app.apply_header_footer_batch(&ctx, &req, &out, HEADER_FOOTER_MAX_BYTES);
        assert_eq!(outcome.succeeded, 0);
        assert_eq!(outcome.failed.len(), 1);
        assert!(outcome.failed[0].1.contains("no pages in the chosen page range"), "{}", outcome.failed[0].1);
        assert!(!app.host.files().exists(&PathBuf::from("batch/one_HeaderFooter.pdf")));
    }

    #[test]
    fn byte_cap_skips_files_exceeding_limit() {
        let p = PathBuf::from("batch/doc.pdf");
        let bytes = sample_pdf();
        let tiny_cap = (bytes.len() as u64).saturating_sub(1);
        let scripted = ScriptedFiles::new().with_file(&p, bytes);
        let mut app = app(scripted);
        let ctx = egui::Context::default();

        let req = request(vec![p]);
        let out = targets(&req.files, req.use_affix, &req.prefix, &req.suffix, None);
        let outcome = app.apply_header_footer_batch(&ctx, &req, &out, tiny_cap);
        assert_eq!(outcome.succeeded, 0);
        assert_eq!(outcome.failed.len(), 1);
        assert!(!app.host.files().exists(&PathBuf::from("batch/doc_HeaderFooter.pdf")));
    }

    #[test]
    fn targets_apply_prefix_suffix_and_folder() {
        let files = vec![PathBuf::from("in/a.pdf")];
        assert_eq!(targets(&files, true, "pre_", "_suf", None), vec![PathBuf::from("in/pre_a_suf.pdf")]);
        assert_eq!(targets(&files, false, "pre_", "_suf", Some(Path::new("out"))), vec![PathBuf::from("out/a.pdf")]);
    }

    #[test]
    fn skip_and_report_succeeds_on_valid_file_when_another_is_corrupt() {
        let good = PathBuf::from("batch/good.pdf");
        let bad = PathBuf::from("batch/bad.pdf");
        let scripted = ScriptedFiles::new().with_file(&good, sample_pdf()).with_file(&bad, b"not a pdf".to_vec());
        let mut app = app(scripted);
        let req = request(vec![bad.clone(), good.clone()]);
        let out = targets(&req.files, req.use_affix, &req.prefix, &req.suffix, None);
        let ctx = egui::Context::default();

        let outcome = app.apply_header_footer_batch(&ctx, &req, &out, HEADER_FOOTER_MAX_BYTES);
        assert_eq!(outcome.succeeded, 1);
        assert_eq!(outcome.failed.len(), 1);
        assert_eq!(outcome.failed[0].0, bad);
        assert!(app.host.files().exists(&PathBuf::from("batch/good_HeaderFooter.pdf")));
        assert!(!app.host.files().exists(&PathBuf::from("batch/bad_HeaderFooter.pdf")));
    }

    #[test]
    fn overwrite_skips_dirty_open_tab_and_refreshes_clean_open_tab() {
        let clean_path = PathBuf::from("open/clean.pdf");
        let dirty_path = PathBuf::from("open/dirty.pdf");
        let scripted = ScriptedFiles::new().with_file(&clean_path, sample_pdf()).with_file(&dirty_path, sample_pdf());
        let mut app = app(scripted);
        let ctx = egui::Context::default();

        let clean_id = app.session.open("clean.pdf", Some(clean_path.to_string_lossy().into_owned()), Arc::new(sample_pdf()), None).unwrap();
        // Give the clean tab a saved edit so it has undo history prior to the batch overwrite.
        app.session.apply(clean_id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
        let saved_clean = app.session.save_full_bytes(clean_id).unwrap();
        app.session.mark_saved(clean_id, saved_clean, None).unwrap();
        assert!(app.session.get(clean_id).unwrap().can_undo().is_some(), "clean tab starts with prior undo history");

        let dirty_id = app.session.open("dirty.pdf", Some(dirty_path.to_string_lossy().into_owned()), Arc::new(sample_pdf()), None).unwrap();
        app.session.add_header_footer(dirty_id, vec![0], settings_with_footer("Unsaved edit"), false).unwrap();

        let mut req = request(vec![clean_path.clone(), dirty_path.clone()]);
        req.use_affix = false;
        req.overwrite = true;
        let out = targets(&req.files, req.use_affix, &req.prefix, &req.suffix, None);

        let outcome = app.apply_header_footer_batch(&ctx, &req, &out, HEADER_FOOTER_MAX_BYTES);
        assert_eq!(outcome.succeeded, 1);
        assert_eq!(outcome.failed.len(), 1);
        assert_eq!(outcome.failed[0].0, dirty_path);
        assert!(outcome.failed[0].1.contains("unsaved changes"), "{}", outcome.failed[0].1);

        let reloaded = app.session.get(clean_id).unwrap();
        assert!(reloaded.can_undo().is_none(), "reloaded tab must clear stale undo history");
        let marks = reloaded.header_footers();
        assert_eq!(marks.len(), 1, "clean open tab should be refreshed with new footer");
        assert_eq!(marks[0].settings.text[4], "ACME Corp — 555-0100");
    }

    #[test]
    fn keep_original_name_preserves_uppercase_extension() {
        let files = vec![PathBuf::from("in/Report.PDF")];
        assert_eq!(targets(&files, false, "", "", Some(Path::new("out"))), vec![PathBuf::from("out/Report.PDF")]);
    }

    #[test]
    fn copy_mode_skips_dirty_open_source_tab() {
        let dirty_path = PathBuf::from("open/dirty.pdf");
        let scripted = ScriptedFiles::new().with_file(&dirty_path, sample_pdf());
        let mut app = app(scripted);
        let ctx = egui::Context::default();

        let dirty_id = app.session.open("dirty.pdf", Some(dirty_path.to_string_lossy().into_owned()), Arc::new(sample_pdf()), None).unwrap();
        app.session.add_header_footer(dirty_id, vec![0], settings_with_footer("Unsaved edit"), false).unwrap();

        let req = request(vec![dirty_path.clone()]);
        let out = targets(&req.files, req.use_affix, &req.prefix, &req.suffix, None);
        let outcome = app.apply_header_footer_batch(&ctx, &req, &out, HEADER_FOOTER_MAX_BYTES);
        assert_eq!(outcome.succeeded, 0);
        assert_eq!(outcome.failed.len(), 1);
        assert!(outcome.failed[0].1.contains("unsaved changes"), "{}", outcome.failed[0].1);
        assert!(!app.host.files().exists(&out[0]), "copy must not be written from stale disk bytes");
    }

    #[test]
    fn output_byte_cap_rejects_oversized_output() {
        let p = PathBuf::from("batch/doc.pdf");
        let input = sample_pdf();
        // Large enough to read the tiny input PDF, too small for the expanded output PDF.
        let cap = (input.len() as u64) + 16;
        let scripted = ScriptedFiles::new().with_file(&p, input);
        let mut app = app(scripted);
        let ctx = egui::Context::default();

        let req = request(vec![p]);
        let out = targets(&req.files, req.use_affix, &req.prefix, &req.suffix, None);
        let outcome = app.apply_header_footer_batch(&ctx, &req, &out, cap);
        assert_eq!(outcome.succeeded, 0);
        assert_eq!(outcome.failed.len(), 1);
        assert!(!app.host.files().exists(&out[0]), "oversized output must not be written");
    }

    #[test]
    fn batch_range_fields_round_trip_and_reject_invalid_bounds() {
        let mut fields = DialogFields::new();
        let wanted = PageRange { scope: PageScope::Range, from: 2, to: Some(5), subset: Subset::Odd };
        fill_batch_range_fields(&mut fields, &wanted);
        let (parsed, err) = parse_batch_range(&fields);
        assert_eq!(err, None);
        assert_eq!(parsed, wanted);

        fields.set("hf_files.range_to", FieldValue::Text("1".into()));
        assert!(parse_batch_range(&fields).1.is_some(), "to < from must be rejected");

        fields.set("hf_files.range_from", FieldValue::Text("0".into()));
        assert!(parse_batch_range(&fields).1.is_some(), "from == 0 must be rejected");
    }

    #[test]
    fn noclobber_disk_write_refuses_existing_target() {
        let dir = std::env::temp_dir().join(format!("pdfcraft-hf-noclobber-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("out.pdf");

        write_noclobber_disk(&dir, &target, b"first", "out.pdf").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"first");

        let err = write_noclobber_disk(&dir, &target, b"second", "out.pdf").unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        assert_eq!(std::fs::read(&target).unwrap(), b"first", "existing file must not be overwritten");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
