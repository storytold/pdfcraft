//! Bates numbering ▸ Add to files…: numbers several files as one run, in list order, each file
//! starting after the last number of the one before. It writes numbered copies and never changes
//! the originals. Nothing is written unless every file can be numbered, and no copy replaces a
//! file. The numbering rules are the engine's ([`pdfcraft_engine::BatesFormat`]).
//!
//! Under the form, the dialog shows the plan: each file's page count and labels, counted one file
//! a pass as files are added. A refused run keeps the dialog open with its files and settings and
//! lists every problem it found; a finished run lists each copy it wrote.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use craft::host::{Files, Host, PickRequest, WriteIntent};
use craft::theme::variant::Tone;
use craft::ui::contract::{Bind, Show as _};
use craft::ui::dialog::dialog_id;
use craft::ui::display::{Shade, Text};
use craft::ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, HostedReport, Param, ParamDialog, ParamKind, ReportNote};
use pdfcraft_engine::{BATES_MAX_BYTES, BATES_MAX_FILES, BatesError, BatesFormat, BatesSpan, DocId, EditError, Session};
use pdfcraft_render::OpenError;

use crate::PdfCraftApp;

/// The dialog's key.
const KEY: &str = "edit.bates_files";
/// The key of the report a finished run opens (the framework's one report id).
const REPORT_KEY: &str = "report";
/// The header and footer boxes, in [`BatesFormat::position`] order.
const POSITIONS: [&str; 6] = ["Top left", "Top center", "Top right", "Bottom left", "Bottom center", "Bottom right"];
/// Characters a copy name's start or ending can't hold on any desktop system.
const NOT_IN_NAMES: &[char] = &['/', '\\', ':', '*', '?', '"', '<', '>', '|'];
/// The most files the plan lists one by one; a longer list ends with how many more there are.
const PLAN_ROWS: usize = 12;

/// What the plan knows of a file: its page count, or why it can't be numbered.
type Count = Result<usize, String>;
/// The plan's counts so far, by path. The dialog fills it, one file a pass.
type Counts = Arc<Mutex<HashMap<PathBuf, Count>>>;

/// What the dialog's fields ask for.
#[derive(PartialEq)]
struct Request {
    files: Vec<PathBuf>,
    format: BatesFormat,
    /// Text put in front of each copy's name.
    name_start: String,
    ending: String,
    /// Whether the copies go in a folder picked after OK, instead of beside each original.
    to_folder: bool,
}

impl Request {
    fn read(fields: &DialogFields) -> Self {
        let files = fields
            .list("files")
            .map(|items| items.iter().filter_map(|item| if let FieldValue::Text(path) = item { Some(PathBuf::from(path)) } else { None }).collect())
            .unwrap_or_default();
        let int = |key, default| fields.int(key).unwrap_or(default);
        let format = BatesFormat {
            start: u64::try_from(int("start", 1)).unwrap_or(0),
            digits: u8::try_from(int("digits", 6)).unwrap_or(0),
            prefix: fields.text("prefix").unwrap_or_default().to_owned(),
            suffix: fields.text("suffix").unwrap_or_default().to_owned(),
            position: fields.text("position").and_then(|p| p.parse().ok()).unwrap_or(5),
        };
        let name_start = fields.text("name_start").unwrap_or_default().to_owned();
        let ending = fields.text("ending").unwrap_or_default().to_owned();
        Request { files, format, name_start, ending, to_folder: fields.text("place") == Some("folder") }
    }

    /// Why OK can't run yet, if it can't.
    fn refusal(&self) -> Option<String> {
        if self.files.is_empty() {
            return Some(tl!("Add the files to number.").to_owned());
        }
        if self.files.len() > BATES_MAX_FILES {
            return Some(too_many());
        }
        if let Err(error) = self.format.check() {
            return Some(format_problem(&error));
        }
        let unfit = |part: &str| part.contains(NOT_IN_NAMES) || part.chars().any(char::is_control);
        if unfit(&self.name_start) || unfit(&self.ending) {
            return Some(tl!("The name start and ending can't contain / \\ : * ? \" < > |").to_owned());
        }
        if self.name_start.is_empty() && self.ending.is_empty() && !self.to_folder {
            return Some(tl!("Copies beside the originals need a name start or ending, so they don't replace them.").to_owned());
        }
        None
    }
}

fn too_many() -> String {
    crate::i18n::fmt(tl!("A run numbers at most {n} files."), &[("n", &BATES_MAX_FILES.to_string())])
}

/// What is wrong with a format, in the UI language.
fn format_problem(error: &BatesError) -> String {
    match error {
        BatesError::Start => tl!("The start number must be at least 1.").to_owned(),
        BatesError::Digits => tl!("The number of digits must be from 1 to 12.").to_owned(),
        BatesError::Affix => tl!("The prefix and suffix can have at most 128 characters, and no # or >>.").to_owned(),
        BatesError::Position => tl!("Choose where the number goes.").to_owned(),
        BatesError::Count => too_many(),
        BatesError::NoPages(_) | BatesError::Overflow(_) => error.to_string(),
    }
}

/// Why the run's spans can't be laid out, naming the file through `name`.
fn span_problem(error: BatesError, name: impl Fn(usize) -> String) -> String {
    match error {
        BatesError::NoPages(i) => crate::i18n::fmt(tl!("{name} has no pages"), &[("name", &name(i))]),
        BatesError::Overflow(i) => crate::i18n::fmt(tl!("the numbers run out at {name}"), &[("name", &name(i))]),
        other => format_problem(&other),
    }
}

fn pages_text(pages: usize) -> String {
    crate::i18n::trn(crate::i18n::current(), u64::try_from(pages).unwrap_or(u64::MAX), "{n} page", "{n} pages")
}

/// A refused run: what it asked for and every problem it met.
type Refused = Arc<(Request, Vec<String>)>;

/// The dialog over the values: OK waits for files and a format the Bates number can carry. Under
/// the form: the problems of the last refused run while nothing has changed since, the plan, and
/// the first copy's name.
fn dialog<'b>(fields: &'b mut DialogFields, open: Vec<PathBuf>, host: Arc<Host>, counts: Counts, refused: Refused) -> ParamDialog<'b> {
    let request = Request::read(fields);
    let problems = if refused.0 == request { refused.1.clone() } else { Vec::new() };
    let refusal = request.refusal();
    let positions = POSITIONS.iter().enumerate().map(|(i, name)| (i.to_string(), tl!(name).into())).collect();
    let places = vec![("beside".to_owned(), tl!("Beside each original").into()), ("folder".to_owned(), tl!("In a folder I choose").into())];
    let params = vec![
        Param::files("files", tl!("Files, numbered in this order")).open_files(open),
        Param::new("prefix", tl!("Prefix"), ParamKind::text("")),
        Param::new("start", tl!("Start number"), ParamKind::int(Some(1), None, 1)),
        Param::new("digits", tl!("Digits"), ParamKind::int(Some(1), Some(i64::from(pdfcraft_engine::BATES_MAX_DIGITS)), 6)),
        Param::new("suffix", tl!("Suffix"), ParamKind::text("")),
        Param::new("position", tl!("Position"), ParamKind::choice(positions, Some("5".into()))),
        Param::new("name_start", tl!("Copy name start"), ParamKind::text("")),
        Param::new("ending", tl!("Copy name ending"), ParamKind::text("_Bates")),
        Param::new("place", tl!("Save copies"), ParamKind::choice(places, Some("beside".into()))),
    ];
    let shown = refusal.clone();
    let mut dialog = ParamDialog::new(KEY, tl!("Add Bates Numbering to Files"), params)
        .values(Bind::bound(fields))
        .ok_label(tl!("Number").into())
        .ok_enabled(refusal.is_none())
        .below(move |ui, _| {
            if !problems.is_empty() {
                Text::new(tl!("Nothing was numbered. Fix these and press Number again:")).tone(Tone::Bad).show(ui);
                for problem in &problems {
                    Text::new(problem.clone()).tone(Tone::Bad).show(ui);
                }
            }
            if let Some(line) = &shown {
                Text::new(line.clone()).tone(Tone::Bad).show(ui);
            } else {
                show_plan(ui, host.files(), &counts, &request);
            }
            Text::new(tl!("Numbered copies are written; the original files are not changed.")).show(ui);
        });
    if let Some(reason) = refusal {
        dialog = dialog.ok_reason(reason.into());
    }
    dialog
}

/// The plan: each file's pages and labels, the run's total, and what the first copy is called.
/// Counts the first file not counted yet, so a long list fills in over a few passes.
fn show_plan(ui: &mut egui::Ui, files: &dyn Files, counts: &Counts, request: &Request) {
    let Ok(mut known) = counts.lock() else { return };
    if let Some(next) = request.files.iter().find(|path| !known.contains_key(*path)) {
        let count = count_pages(files, next);
        known.insert(next.clone(), count);
        if request.files.iter().any(|path| !known.contains_key(path)) {
            ui.ctx().request_repaint();
        }
    }
    let rows: Vec<Option<&Count>> = request.files.iter().map(|path| known.get(path)).collect();
    let pages: Option<Vec<usize>> = rows.iter().map(|row| row.and_then(|count| count.as_ref().ok().copied())).collect();
    let spans = pages.as_ref().map(|pages| request.format.spans(pages));
    let range = |span: &BatesSpan| format!("{} – {}", request.format.label(span.first), request.format.label(span.last));
    let shown = if request.files.len() > PLAN_ROWS { PLAN_ROWS - 1 } else { PLAN_ROWS };
    for (index, (path, row)) in request.files.iter().zip(&rows).enumerate().take(shown) {
        let name = name_of(path);
        match row {
            None => Text::new(crate::i18n::fmt(tl!("{name}: counting pages…"), &[("name", &name)])).shade(Shade::Muted).show(ui),
            Some(Err(problem)) => Text::new(problem.clone()).tone(Tone::Bad).show(ui),
            Some(Ok(count)) => {
                let labels = match &spans {
                    Some(Ok(spans)) => spans.get(index).map(range),
                    _ => None,
                };
                let line = match labels {
                    Some(labels) => {
                        crate::i18n::fmt(tl!("{name}: {pages}, {labels}"), &[("name", &name), ("pages", &pages_text(*count)), ("labels", &labels)])
                    }
                    None => crate::i18n::fmt(tl!("{name}: {pages}"), &[("name", &name), ("pages", &pages_text(*count))]),
                };
                Text::new(line).show(ui)
            }
        };
    }
    if request.files.len() > shown {
        let more = (request.files.len() - shown).to_string();
        Text::new(crate::i18n::fmt(tl!("…and {n} more files"), &[("n", &more)])).shade(Shade::Muted).show(ui);
    }
    match (&pages, &spans) {
        (Some(pages), Some(Ok(spans))) => {
            if let (Some(first), Some(last)) = (spans.first(), spans.last()) {
                let total = pages_text(pages.iter().sum());
                let labels = range(&BatesSpan { first: first.first, last: last.last });
                let n = request.files.len().to_string();
                let line = crate::i18n::fmt(tl!("In all: {n} files, {pages}, {labels}."), &[("n", &n), ("pages", &total), ("labels", &labels)]);
                Text::new(line).shade(Shade::Muted).show(ui);
            }
        }
        (Some(_), Some(Err(error))) => {
            let name = |i: usize| request.files.get(i).map(|p| name_of(p)).unwrap_or_default();
            Text::new(span_problem(error.clone(), name)).tone(Tone::Bad).show(ui);
        }
        _ => {}
    }
    if let Some(first) = request.files.first() {
        let copy = copy_name(first, &request.name_start, &request.ending);
        Text::new(crate::i18n::fmt(tl!("The first copy is named {name}."), &[("name", &copy)])).shade(Shade::Muted).show(ui);
    }
}

/// The page count of `source`, or why it can't be numbered, read as a run would read it.
fn count_pages(files: &dyn Files, source: &Path) -> Count {
    let mut session = Session::new();
    let id = open_source(files, &mut session, source, &mut 0, BATES_MAX_BYTES).map_err(|refusal| refusal.text)?;
    match session.get(id).map_or(0, |d| d.info.pages.len()) {
        0 => Err(crate::i18n::fmt(tl!("{name} has no pages"), &[("name", &name_of(source))])),
        pages => Ok(pages),
    }
}

/// A file numbered and ready to write, with its labels.
struct Numbered {
    target: PathBuf,
    bytes: Arc<Vec<u8>>,
    span: BatesSpan,
}

/// The run's files open in a session of their own, with each one's labels.
struct Opened {
    session: Session,
    ids: Vec<DocId>,
    spans: Vec<BatesSpan>,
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

/// A copy's file name: `<start><stem><ending>.pdf`.
fn copy_name(source: &Path, start: &str, ending: &str) -> String {
    let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    format!("{start}{stem}{ending}.pdf")
}

/// Where each copy goes: its [`copy_name`] beside its original, or in `folder`.
fn targets(files: &[PathBuf], start: &str, ending: &str, folder: Option<&Path>) -> Vec<PathBuf> {
    files
        .iter()
        .map(|source| {
            let dir = folder.map_or_else(|| source.parent().map(Path::to_path_buf).unwrap_or_default(), Path::to_path_buf);
            dir.join(copy_name(source, start, ending))
        })
        .collect()
}

/// A path as compared for "the same file": letter case is ignored, as on Windows and macOS.
fn same_key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

/// Why a file was not opened for the run.
struct Refusal {
    text: String,
    /// The run's sources came to more than the byte cap at this file, so every later one would too.
    over_cap: bool,
}

impl From<String> for Refusal {
    fn from(text: String) -> Self {
        Refusal { text, over_cap: false }
    }
}

/// Opens `source` in `session`, refusing a file that can't be read, needs a password or is signed
/// (numbering would break its signature), or that takes the run's bytes in `read` past `max_bytes`.
fn open_source(files: &dyn Files, session: &mut Session, source: &Path, read: &mut u64, max_bytes: u64) -> Result<DocId, Refusal> {
    let name = name_of(source);
    // The sources, their documents and the copies are all held until the copies are written.
    let too_big = || {
        let mb = (max_bytes / (1024 * 1024)).to_string();
        Refusal { text: crate::i18n::fmt(tl!("the files come to more than {n} MB at {name}"), &[("n", &mb), ("name", &name)]), over_cap: true }
    };
    // A file on this machine's disk is measured before it is read, so an oversized one is never
    // loaded. A host with no such disk (the browser) is checked on the bytes it gives.
    if size_on_disk(source).is_some_and(|len| within(*read, len, max_bytes).is_none()) {
        return Err(too_big());
    }
    let bytes = files
        .read(source)
        .map_err(|e| Refusal::from(crate::i18n::fmt(tl!("couldn't read {name}: {e}"), &[("name", &name), ("e", &e.to_string())])))?;
    *read = u64::try_from(bytes.len()).ok().and_then(|len| within(*read, len, max_bytes)).ok_or_else(too_big)?;
    let id = session.open(name.clone(), None, Arc::new(bytes), None).map_err(|e| {
        Refusal::from(match e {
            OpenError::NeedsPassword | OpenError::WrongPassword => crate::i18n::fmt(tl!("{name} is password-protected"), &[("name", &name)]),
            other => crate::i18n::fmt(tl!("couldn't open {name}: {e}"), &[("name", &name), ("e", &other.to_string())]),
        })
    })?;
    if session.get(id).is_some_and(pdfcraft_engine::Document::is_signed) {
        return Err(crate::i18n::fmt(tl!("{name} is signed, and numbering it would break the signature"), &[("name", &name)]).into());
    }
    Ok(id)
}

impl PdfCraftApp {
    /// Bates numbering ▸ Add to files…: the dialog, offering the open documents' files.
    pub(crate) fn open_bates_files(&mut self, ctx: &egui::Context) {
        self.show_bates_files(ctx, DialogFields::new(), Vec::new());
    }

    /// Opens the dialog on `fields`, listing `problems` from a refused run under the form until
    /// the files or settings change.
    fn show_bates_files(&mut self, ctx: &egui::Context, fields: DialogFields, problems: Vec<String>) {
        let refused: Refused = Arc::new((Request::read(&fields), problems));
        let open: Vec<PathBuf> = self.session.docs().iter().filter_map(|d| d.path.as_ref().map(PathBuf::from)).collect();
        let (host, counts) = (self.host.clone(), Counts::default());
        let dialog =
            HostedParamDialog::new(ctx, KEY, fields, move |fields| dialog(fields, open.clone(), host.clone(), counts.clone(), refused.clone()));
        crate::dialogs::host::open(self, dialog);
    }

    /// Takes the dialog's answer: Number writes the copies, after asking for the folder when they
    /// go in one. Also hands the report's Copy text to the clipboard.
    pub(crate) fn bates_files_pass(&mut self, ctx: &egui::Context) {
        let copied = self.dialogs.get_mut_by_id::<HostedReport>(dialog_id(REPORT_KEY)).and_then(HostedReport::take_copied);
        if let Some(text) = copied {
            self.put_text(&text);
        }
        let _ = self.dialogs.take_by_id::<HostedReport>(dialog_id(REPORT_KEY));
        let Some(answer) = self.dialogs.take_by_id::<HostedParamDialog>(dialog_id(KEY)) else { return };
        let Some(result) = answer.ok() else { return };
        let fields = result.fields;
        let request = Request::read(&fields);
        if let Some(reason) = request.refusal() {
            self.notify(reason);
            self.show_bates_files(ctx, fields, Vec::new());
            return;
        }
        if request.to_folder {
            let pick = PickRequest::folder("edit.bates_files").title(tl!("Choose a folder for the numbered copies"));
            self.pick_file(pick, None, move |app, ctx, picked| match picked.first_path() {
                Some(dir) => app.number_files(ctx, &request, fields, Some(&dir)),
                // No folder: back to the dialog as it was.
                None => app.show_bates_files(ctx, fields, Vec::new()),
            });
        } else {
            self.number_files(ctx, &request, fields, None);
        }
    }

    /// Numbers `request`'s files and writes the copies, then lists them. When any file can't be
    /// numbered, writes nothing and opens the dialog again on `fields` with every problem found.
    fn number_files(&mut self, ctx: &egui::Context, request: &Request, fields: DialogFields, folder: Option<&Path>) {
        let targets = targets(&request.files, &request.name_start, &request.ending, folder);
        let mut problems = self.refuse_targets(&request.files, &targets);
        let numbered = match self.open_all(request, BATES_MAX_BYTES) {
            Ok(opened) if problems.is_empty() => Self::number_all(request, opened, targets).map_err(|problem| vec![problem]),
            Ok(_) => Err(Vec::new()),
            Err(more) => Err(more),
        };
        let numbered = match numbered {
            Ok(numbered) => numbered,
            Err(more) => {
                problems.extend(more);
                self.refused(ctx, fields, problems);
                return;
            }
        };
        let mut notes = Vec::with_capacity(numbered.len());
        let range = |span: &BatesSpan| format!("{} – {}", request.format.label(span.first), request.format.label(span.last));
        for (done, file) in numbered.iter().enumerate() {
            if let Err(e) = self.host.files().write(&file.target, &file.bytes, WriteIntent::SaveAs) {
                let (n, total) = (done.to_string(), numbered.len().to_string());
                let args = [("n", n.as_str()), ("total", total.as_str()), ("name", &name_of(&file.target)), ("e", &e.to_string())];
                let summary = crate::i18n::fmt(tl!("Wrote {n} of {total} numbered copies; couldn't write {name}: {e}"), &args);
                notes.push(ReportNote::new(
                    Tone::Bad,
                    crate::i18n::fmt(tl!("{name}: {e}"), &[("name", &name_of(&file.target)), ("e", &e.to_string())]),
                ));
                for rest in numbered.iter().skip(done + 1) {
                    notes.push(ReportNote::new(Tone::Warn, crate::i18n::fmt(tl!("{name}: not written"), &[("name", &name_of(&rest.target))])));
                }
                self.notify(summary.clone());
                self.report_copies(summary, notes);
                return;
            }
            notes.push(ReportNote::new(
                Tone::Good,
                crate::i18n::fmt(tl!("{name}: {labels}"), &[("name", &name_of(&file.target)), ("labels", &range(&file.span))]),
            ));
        }
        let (first, last) = match (numbered.first(), numbered.last()) {
            (Some(first), Some(last)) => (first.span.first, last.span.last),
            _ => return,
        };
        let n = numbered.len().to_string();
        let next = last.checked_add(1).map_or_else(|| tl!("none").to_owned(), |next| next.to_string());
        let (first, last) = (request.format.label(first), request.format.label(last));
        let args = [("n", n.as_str()), ("first", &first), ("last", &last), ("next", &next)];
        // The next number is what a following run starts from, so the series can go on.
        self.notify_fmt("Numbered {n} files from {first} to {last}. The next start number is {next}.", &args);
        let summary = match folder {
            Some(dir) => {
                let dir = dir.display().to_string();
                let args = [("n", n.as_str()), ("folder", &dir), ("first", &first), ("last", &last), ("next", &next)];
                crate::i18n::fmt(tl!("Wrote {n} numbered copies to {folder}, {first} to {last}. The next start number is {next}."), &args)
            }
            None => {
                crate::i18n::fmt(tl!("Wrote {n} numbered copies beside the originals, {first} to {last}. The next start number is {next}."), &args)
            }
        };
        self.report_copies(summary, notes);
    }

    /// Says a run was refused, and opens the dialog again on `fields` with `problems` listed.
    fn refused(&mut self, ctx: &egui::Context, fields: DialogFields, problems: Vec<String>) {
        let first = problems.first().cloned().unwrap_or_default();
        match problems.len() {
            0 | 1 => self.notify(crate::i18n::fmt(tl!("Nothing was numbered: {reason}"), &[("reason", &first)])),
            n => {
                let more = (n - 1).to_string();
                self.notify(crate::i18n::fmt(tl!("Nothing was numbered: {reason}, and {n} more problems"), &[("reason", &first), ("n", &more)]));
            }
        }
        self.show_bates_files(ctx, fields, problems);
    }

    /// Lists a run's copies in a report, with Copy for the list.
    fn report_copies(&mut self, summary: String, notes: Vec<ReportNote>) {
        let report = HostedReport::new(tl!("Numbered Copies"), summary, Vec::new()).notes(notes);
        crate::dialogs::host::open(self, report);
    }

    /// Every copy that would land on an original, on another copy, or on a file that exists.
    fn refuse_targets(&self, files: &[PathBuf], targets: &[PathBuf]) -> Vec<String> {
        let sources: HashSet<String> = files.iter().map(|p| same_key(p)).collect();
        let mut taken = HashSet::new();
        let mut problems = Vec::new();
        for target in targets {
            let name = name_of(target);
            if sources.contains(&same_key(target)) {
                problems.push(crate::i18n::fmt(tl!("the copy {name} would replace an original"), &[("name", &name)]));
            } else if !taken.insert(same_key(target)) {
                problems.push(crate::i18n::fmt(tl!("two copies would be named {name}"), &[("name", &name)]));
            } else if self.host.files().exists(target) {
                problems.push(crate::i18n::fmt(tl!("{name} already exists"), &[("name", &name)]));
            }
        }
        problems
    }

    /// Reads and opens every file in a session of its own, so no tab opens, and lays out their
    /// labels. Gives every file that can't be numbered; stops reading once the sources come to more
    /// than `max_bytes`.
    fn open_all(&self, request: &Request, max_bytes: u64) -> Result<Opened, Vec<String>> {
        let mut session = Session::new();
        let mut ids = Vec::with_capacity(request.files.len());
        let mut problems = Vec::new();
        let mut read = 0u64;
        for source in &request.files {
            match open_source(self.host.files(), &mut session, source, &mut read, max_bytes) {
                Ok(id) => ids.push(id),
                Err(refusal) => {
                    problems.push(refusal.text);
                    // Past the byte cap every later file is too; reading them would only cost time.
                    if refusal.over_cap {
                        break;
                    }
                }
            }
        }
        if !problems.is_empty() {
            return Err(problems);
        }
        let pages: Vec<usize> = ids.iter().map(|&id| session.get(id).map_or(0, |d| d.info.pages.len())).collect();
        let name = |index: usize| request.files.get(index).map(|p| name_of(p)).unwrap_or_default();
        let spans = request.format.spans(&pages).map_err(|error| vec![span_problem(error, name)])?;
        Ok(Opened { session, ids, spans })
    }

    /// Numbers the opened files from their spans and saves each to bytes for `targets`.
    fn number_all(request: &Request, opened: Opened, targets: Vec<PathBuf>) -> Result<Vec<Numbered>, String> {
        let Opened { mut session, ids, spans } = opened;
        let mut numbered = Vec::with_capacity(ids.len());
        for (index, ((&id, span), target)) in ids.iter().zip(spans).zip(targets).enumerate() {
            let name = request.files.get(index).map(|p| name_of(p)).unwrap_or_default();
            let failed = |e: EditError| crate::i18n::fmt(tl!("couldn't number {name}: {e}"), &[("name", &name), ("e", &e.to_string())]);
            session.add_bates(id, &request.format, span.first).map_err(failed)?;
            let bytes = session.save_full_bytes(id).map_err(failed)?;
            session.check_save(id, &bytes).map_err(failed)?;
            numbered.push(Numbered { target, bytes, span });
        }
        Ok(numbered)
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use craft::host::ScriptedFiles;

    use super::*;

    /// A request for `files` that passes every other check.
    fn request(files: Vec<PathBuf>) -> Request {
        let format = BatesFormat { start: 1, digits: 6, prefix: String::new(), suffix: String::new(), position: 5 };
        Request { files, format, name_start: String::new(), ending: "_Bates".into(), to_folder: false }
    }

    /// The app over a host holding only `files` in memory.
    fn app(files: ScriptedFiles) -> PdfCraftApp {
        PdfCraftApp::for_unit_tests_on(Arc::new(Host::builder(crate::APP_INFO).files(Arc::new(files)).build()))
    }

    /// A file of `len` bytes named `name` in a folder of `test`'s own, with the folder.
    fn on_disk(test: &str, name: &str, len: usize) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("pdfcraft-bates-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, vec![0u8; len]).unwrap();
        (dir, path)
    }

    /// Opens `sources`, refusing past `max_bytes`, and gives why it stopped.
    fn refusal_for(app: &PdfCraftApp, sources: &[&Path], max_bytes: u64) -> Vec<String> {
        let request = request(sources.iter().map(|p| p.to_path_buf()).collect());
        app.open_all(&request, max_bytes).err().expect("the run is refused")
    }

    #[test]
    fn a_run_of_more_files_than_the_cap_is_refused_before_anything_is_read() {
        let files = |n| (0..n).map(|i| PathBuf::from(format!("{i}.pdf"))).collect();
        assert_eq!(request(files(BATES_MAX_FILES)).refusal(), None, "a run of exactly the cap goes ahead");
        assert_eq!(request(files(BATES_MAX_FILES + 1)).refusal(), Some(too_many()));
    }

    #[test]
    fn a_file_on_disk_past_the_byte_cap_is_refused_without_being_read() {
        let (dir, big) = on_disk("past", "big.pdf", 64);
        // The host holds no bytes for the file, so reading it would fail with a different reason.
        let reasons = refusal_for(&app(ScriptedFiles::new()), &[big.as_path()], 63);
        std::fs::remove_dir_all(dir).unwrap();
        assert!(reasons[0].contains("more than") && reasons[0].contains("big.pdf"), "{reasons:?}");
    }

    #[test]
    fn a_file_on_disk_exactly_at_the_byte_cap_is_read() {
        let (dir, full) = on_disk("at", "full.pdf", 64);
        // Not a PDF: the run gets past the cap and stops at opening it.
        let reasons = refusal_for(&app(ScriptedFiles::new().with_file(&full, [0u8; 64])), &[full.as_path()], 64);
        std::fs::remove_dir_all(dir).unwrap();
        assert!(reasons[0].contains("couldn't open full.pdf"), "{reasons:?}");
    }

    #[test]
    fn bytes_from_a_host_without_a_disk_are_held_to_the_cap_once_read() {
        let path = Path::new("not-on-disk").join("big.pdf");
        let reasons = refusal_for(&app(ScriptedFiles::new().with_file(&path, [0u8; 64])), &[path.as_path()], 63);
        assert!(reasons[0].contains("more than") && reasons[0].contains("big.pdf"), "{reasons:?}");
    }

    #[test]
    fn every_file_that_cant_be_opened_is_named_not_only_the_first() {
        let (one, two) = (Path::new("case").join("one.pdf"), Path::new("case").join("two.pdf"));
        let files = ScriptedFiles::new().with_file(&one, *b"not a pdf").with_file(&two, *b"nor this");
        let reasons = refusal_for(&app(files), &[one.as_path(), two.as_path()], BATES_MAX_BYTES);
        assert!(reasons.iter().any(|r| r.contains("one.pdf")) && reasons.iter().any(|r| r.contains("two.pdf")), "{reasons:?}");
    }

    #[test]
    fn every_copy_in_the_way_is_named_not_only_the_first() {
        let sources = vec![Path::new("case").join("a.pdf"), Path::new("case").join("b.pdf")];
        let targets = targets(&sources, "", "_Bates", None);
        let files = targets.iter().fold(ScriptedFiles::new(), |files, target| files.with_file(target, *b"keep"));
        let problems = app(files).refuse_targets(&sources, &targets);
        assert!(problems.iter().any(|p| p.contains("a_Bates.pdf")) && problems.iter().any(|p| p.contains("b_Bates.pdf")), "{problems:?}");
    }

    #[test]
    fn the_running_total_stops_at_the_cap_and_never_wraps() {
        assert_eq!(within(0, 64, 64), Some(64));
        assert_eq!(within(1, 64, 64), None);
        assert_eq!(within(u64::MAX, 1, u64::MAX), None);
    }
}
