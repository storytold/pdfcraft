//! Native folder-wide text search, using the current dialog host and its job queue.
//! Based on the reviewed folder search from #5684 / #7846. The chosen folder is read-only.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

use craft::behavior::{DisplayOrder, ItemSource, Selection, SelectionChange};
use craft::host::queue::{Cancel, JobQueue, Priority, QueueOptions};
use craft::host::{PickRequest, Wake};
use craft::ui::buttons::Button;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{
    Bind, CollectionEvent, LeadSource, LeastWidth, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Sizing, clicked,
};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::Text;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{List, ListRow};
use craft::ui::patterns::form_dialogs::FormDialog;
use craft::ui::runtime::env::Label;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::Span;
use craft::ui::text::TextField;
use pdfcraft_engine::folder_search::{self, Event, FileMatches, Options, Skip, Skipped, Stop, Summary};

use crate::{PdfCraftApp, i18n::fmt};

const MAX_SKIPPED_SHOWN: usize = 200;
/// The most rows the dialog shows at once; the rest scroll.
const DIALOG_ROWS: u16 = 7;

/// A row of the results: a file's heading, one of its matches, or a file that was not searched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ResultRow {
    File(usize),
    Match(usize, usize),
    SkippedHeading,
    Skipped(usize),
    SkippedRest,
}

/// The results in display order.
struct Rows {
    rows: Vec<ResultRow>,
    at: HashMap<ResultRow, usize>,
}

impl Rows {
    fn new(files: &[FileMatches], skipped: usize) -> Self {
        let mut rows = Vec::new();
        for (f, file) in files.iter().enumerate() {
            rows.push(ResultRow::File(f));
            rows.extend((0..file.matches.len()).map(|m| ResultRow::Match(f, m)));
        }
        if skipped > 0 {
            rows.push(ResultRow::SkippedHeading);
            rows.extend((0..skipped.min(MAX_SKIPPED_SHOWN)).map(ResultRow::Skipped));
        }
        if skipped > MAX_SKIPPED_SHOWN {
            rows.push(ResultRow::SkippedRest);
        }
        let at = rows.iter().copied().enumerate().map(|(i, row)| (row, i)).collect();
        Self { rows, at }
    }
}

impl DisplayOrder<ResultRow> for Rows {
    fn len(&self) -> usize {
        self.rows.len()
    }

    fn key(&self, at: usize) -> ResultRow {
        self.rows.get(at).copied().unwrap_or(ResultRow::SkippedRest)
    }

    fn index_of(&self, key: &ResultRow) -> Option<usize> {
        self.at.get(key).copied()
    }

    fn is_section(&self, at: usize) -> bool {
        // Skip group titles, but keep the skipped-file reasons and truncation notice reachable
        // by keyboard. Only matches are opened by the event handler.
        matches!(self.rows.get(at), Some(ResultRow::File(_) | ResultRow::SkippedHeading))
    }
}

impl ItemSource<ResultRow> for Rows {}

/// A file's name, and the subfolder of the searched `folder` it is in (empty at the top).
fn name_and_subfolder(folder: &Path, path: &Path) -> (String, String) {
    let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    let parent = path.parent().unwrap_or(Path::new(""));
    (name, parent.strip_prefix(folder).unwrap_or(parent).display().to_string())
}

/// Keep same-named files in separate subfolders distinguishable, including in spoken labels.
fn relative_file_label(folder: &Path, path: &Path) -> String {
    path.strip_prefix(folder).ok().filter(|relative| !relative.as_os_str().is_empty()).unwrap_or(path).display().to_string()
}

fn page_label(page: usize) -> String {
    fmt(tl!("Page {label}"), &[("label", &page.saturating_add(1).to_string())])
}

#[derive(Clone, PartialEq)]
struct Fields {
    query: String,
    subfolders: bool,
    case_sensitive: bool,
    whole_words: bool,
}

impl Default for Fields {
    fn default() -> Self {
        Self { query: String::new(), subfolders: true, case_sensitive: false, whole_words: false }
    }
}

enum Message {
    Event(Event),
    Done(Result<Summary, String>),
}

struct Job {
    receiver: mpsc::Receiver<Message>,
    cancel: Arc<AtomicBool>,
}

/// The scan's progress belongs to the shared search session, not to an open document.
#[derive(Default)]
struct Progress {
    job: Option<Job>,
    found: usize,
    reading: Option<(usize, String)>,
    files: Vec<FileMatches>,
    skipped: Vec<Skipped>,
    outcome: Option<Result<Summary, String>>,
    searched_options: Option<Options>,
}

impl Drop for Progress {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Progress {
    fn stop(&self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn poll(&mut self) {
        let Some(job) = self.job.take() else { return };
        loop {
            match job.receiver.try_recv() {
                Ok(Message::Event(Event::Found(n))) => self.found = n,
                Ok(Message::Event(Event::Reading { index, path })) => {
                    self.reading = Some((index, path.to_string_lossy().into_owned()));
                }
                Ok(Message::Event(Event::Matches(file))) => self.files.push(file),
                Ok(Message::Event(Event::Skipped(file))) => self.skipped.push(file),
                Ok(Message::Done(result)) => {
                    self.outcome = Some(result);
                    self.reading = None;
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.outcome = Some(Err("search stopped unexpectedly".into()));
                    self.reading = None;
                    return;
                }
            }
        }
        self.job = Some(job);
    }

    fn start(&mut self, options: Options, queue: &mut JobQueue<u64, ()>, wake: Wake, serial: u64) {
        if self.job.is_some() {
            return;
        }
        self.found = 0;
        self.reading = None;
        self.files.clear();
        self.skipped.clear();
        self.outcome = None;
        self.searched_options = Some(options.clone());
        let (sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.job = Some(Job { receiver, cancel: cancel.clone() });
        queue.submit(serial, Priority::VISIBLE, move |host_cancel: &Cancel| {
            if host_cancel.is_cancelled() {
                cancel.store(true, Ordering::Relaxed);
            }
            let result = folder_search::search(&options, &cancel, |event| {
                if host_cancel.is_cancelled() || sender.send(Message::Event(event)).is_err() {
                    cancel.store(true, Ordering::Relaxed);
                }
                wake.wake();
            });
            let _ = sender.send(Message::Done(result));
            wake.wake();
        });
    }

    fn status(&self) -> Vec<String> {
        if self.job.as_ref().is_some_and(|job| job.cancel.load(Ordering::Relaxed)) {
            return vec![tl!("Stopping…").to_string()];
        }
        if self.job.is_some() {
            return vec![match &self.reading {
                Some((index, name)) => fmt(
                    tl!("Reading file {n} of {total}: {name}"),
                    &[("n", &index.saturating_add(1).to_string()), ("total", &self.found.to_string()), ("name", name)],
                ),
                None => tl!("Listing the folder…").to_string(),
            }];
        }
        let summary = match &self.outcome {
            None => return Vec::new(),
            Some(Err(error)) => return vec![search_error(error)],
            Some(Ok(summary)) => summary,
        };
        let mut lines = vec![fmt(
            tl!("Matches: {matches}. Files with matches: {files}. PDFs read to the end: {searched} of {found}."),
            &[
                ("matches", &summary.matches.to_string()),
                ("files", &summary.files_with_matches.to_string()),
                ("searched", &summary.searched.to_string()),
                ("found", &summary.found.to_string()),
            ],
        )];
        match summary.stopped {
            Some(Stop::Cancelled) => lines.push(tl!("Stopped before the end.").to_string()),
            Some(Stop::MatchLimit) => lines.push(fmt(tl!("Stopped at {limit} matches."), &[("limit", &folder_search::DEFAULT_LIMIT.to_string())])),
            Some(Stop::TooManySlowFiles) => lines.push(tl!("Stopped: too many files took too long to read.").to_string()),
            Some(Stop::TimeLimit) => lines.push(tl!("Stopped: the folder search exceeded its time limit.").to_string()),
            None => {}
        }
        if summary.folder_cut_short {
            lines.push(tl!("This folder is too large or too deep to search all of it.").to_string());
        }
        if summary.stopped.is_none() && !summary.folder_cut_short && self.skipped.is_empty() && summary.searched == summary.found {
            if summary.matches == 0 {
                lines.push(tl!("No results found.").to_string());
            }
        } else {
            lines.push(tl!("Search incomplete.").to_string());
        }
        lines
    }
}

fn search_error(error: &str) -> String {
    // The engine and the automation tool retain stable English diagnostics. Translate the
    // well-known cases only at the dialog boundary, leaving system errors visible as details.
    if let Some(path) = error.strip_suffix(" is a link, which is not followed") {
        return fmt(tl!("{path} is a link, which is not followed"), &[("path", path)]);
    }
    if let Some(path) = error.strip_suffix(" is not a folder") {
        return fmt(tl!("{path} is not a folder"), &[("path", path)]);
    }
    if let Some(reason) = error.strip_prefix("could not start folder listing: ") {
        return fmt(tl!("Could not start folder listing: {reason}"), &[("reason", reason)]);
    }
    if error.starts_with("the search text is longer than ") {
        return tl!("Search text is too long.").to_string();
    }
    match error {
        "the search text is empty" => tl!("Search text is empty.").to_string(),
        "folder listing stopped unexpectedly" => tl!("Folder listing stopped unexpectedly.").to_string(),
        "search stopped unexpectedly" => tl!("The search stopped unexpectedly.").to_string(),
        "files from earlier searches are still being read; wait for them to finish, or restart PdfCraft" => {
            tl!("Other searches are still reading files. Wait for them to finish or restart PdfCraft.").to_string()
        }
        _ => fmt(tl!("Couldn't be read: {reason}"), &[("reason", error)]),
    }
}

fn reason(skip: &Skip) -> String {
    match skip {
        Skip::LinkOrSpecialFile => tl!("A link or special file, which isn't followed").to_string(),
        Skip::TooLarge => tl!("Larger than 512 MiB").to_string(),
        Skip::Unreadable(why) | Skip::Damaged(why) => fmt(tl!("Couldn't be read: {reason}"), &[("reason", why)]),
        Skip::Secured => tl!("Secured").to_string(),
        Skip::DynamicXfa => tl!("A dynamic XFA form, read only when opened").to_string(),
        Skip::TooSlow => tl!("Took too long to read").to_string(),
        Skip::PagesUnread(pages) => fmt(tl!("Pages that couldn't be read: {n}"), &[("n", &pages.to_string())]),
        Skip::PagesTruncated { truncated, unread } => {
            let partial = fmt(tl!("Pages only partly read: {n}"), &[("n", &truncated.to_string())]);
            if *unread == 0 { partial } else { format!("{partial}. {}", fmt(tl!("Pages that couldn't be read: {n}"), &[("n", &unread.to_string())])) }
        }
    }
}

/// A hit carries the options of the search that produced it, not the current editable fields.
#[derive(Clone)]
pub(crate) struct FolderHit {
    pub(crate) path: PathBuf,
    pub(crate) page: usize,
    pub(crate) start: usize,
    pub(crate) query: String,
    pub(crate) case_sensitive: bool,
    pub(crate) whole_words: bool,
    pub(crate) text: String,
    pub(crate) deadline: std::time::Instant,
}

/// The app and the no-document dialog share the same search, so opening a result never loses it.
pub(crate) type SharedSearch = Arc<Mutex<FolderSearch>>;

pub(crate) struct FolderSearch {
    folder: PathBuf,
    fields: Fields,
    progress: Progress,
    queue: JobQueue<u64, ()>,
    wake: Wake,
    serial: u64,
    selected: Option<(usize, usize)>,
}

impl FolderSearch {
    fn new(folder: PathBuf, fields: Fields, queue: JobQueue<u64, ()>, wake: Wake) -> Self {
        Self { folder, fields, progress: Progress::default(), queue, wake, serial: 0, selected: None }
    }

    fn draw(&mut self, ui: &mut egui::Ui, in_dialog: bool) -> Option<FolderHit> {
        if crate::agent_scope::confined() {
            Text::new(tl!("Use the folder_search tool for agent searches.").to_string()).show(ui);
            return None;
        }
        while self.queue.try_recv().is_some() {}
        self.progress.poll();
        let Self { fields, folder, progress, queue, wake, serial, selected } = self;
        Text::new(folder.display().to_string()).show(ui);
        let field = TextField::search(tl!("Search").to_string(), Bind::bound(&mut fields.query)).placeholder(tl!("Search")).show(ui);
        let enter = field.response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        Row::new().wrap(true).show(ui, |ui, _| {
            Checkbox::new(Bind::bound(&mut fields.whole_words)).label(tl!("Whole words only").to_string()).show(ui);
            Checkbox::new(Bind::bound(&mut fields.case_sensitive)).label(tl!("Case-sensitive").to_string()).show(ui);
            Checkbox::new(Bind::bound(&mut fields.subfolders)).label(tl!("Include subfolders").to_string()).show(ui);
        });
        let ready = !fields.query.trim().is_empty() && fields.query.trim().chars().count() <= folder_search::MAX_QUERY_CHARS;
        Row::new().show(ui, |ui, _| {
            if progress.job.is_some() {
                if clicked(&Button::new(tl!("Stop").to_string()).show(ui)) {
                    progress.stop();
                }
            } else if clicked(&Button::new(tl!("Search").to_string()).enabled(ready).show(ui)) || (ready && enter) {
                let mut options = Options::new(folder.clone(), fields.query.clone());
                options.subfolders = fields.subfolders;
                options.whole_words = fields.whole_words;
                options.case_sensitive = fields.case_sensitive;
                *serial = serial.wrapping_add(1);
                *selected = None;
                progress.start(options, queue, wake.clone(), *serial);
            }
        });
        if fields.query.trim().chars().count() > folder_search::MAX_QUERY_CHARS {
            Text::new(tl!("Search text is too long.").to_string()).show(ui);
        }
        for line in progress.status() {
            Text::new(line).show(ui);
        }
        let Some(options) = &progress.searched_options else { return None };
        if progress.files.is_empty() && progress.skipped.is_empty() {
            return None;
        }
        // The rows name files from the folder that was searched.
        let picked = results(ui, &options.folder, &progress.files, &progress.skipped, (*serial, *selected), in_dialog)?;
        let file = progress.files.get(picked.0)?;
        let hit = file.matches.get(picked.1)?;
        *selected = Some(picked);
        Some(FolderHit {
            path: file.path.clone(),
            page: hit.page,
            start: hit.start,
            query: options.query.clone(),
            case_sensitive: options.case_sensitive,
            whole_words: options.whole_words,
            text: hit.text.clone(),
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
        })
    }
}

/// List the matches under their files, as the document search lists them under their pages, and
/// the files that were not searched after them. Returns the match to open, by file and index.
fn results(
    ui: &mut egui::Ui,
    folder: &Path,
    files: &[FileMatches],
    skipped: &[Skipped],
    (serial, selected): (u64, Option<(usize, usize)>),
    in_dialog: bool,
) -> Option<(usize, usize)> {
    let rows = Rows::new(files, skipped.len());
    let current = selected.map(|(f, m)| Selection::single(ResultRow::Match(f, m))).unwrap_or_default();
    let list = || {
        List::<ResultRow>::new(tl!("Search results").to_string())
            // A new search starts at the top.
            .id_salt(("folder-search", serial))
            .select(SelectMode::Single)
            .selection(Bind::given(current.clone()))
    };
    let row = |key: &ResultRow| match *key {
        ResultRow::File(f) => {
            let Some(file) = files.get(f) else { return ListRow::new(Label::Empty) };
            let (name, subfolder) = name_and_subfolder(folder, &file.path);
            let row = ListRow::new(name).section_heading().trailing(file.matches.len().to_string()).tooltip(file.path.display().to_string());
            if subfolder.is_empty() { row } else { row.detail(subfolder) }
        }
        ResultRow::Match(f, m) => {
            let Some((file, hit)) = files.get(f).and_then(|file| Some((file, file.matches.get(m)?))) else { return ListRow::new(Label::Empty) };
            let page = page_label(hit.page);
            let name = relative_file_label(folder, &file.path);
            ListRow::new(page.clone())
                .lines(vec![
                    Span::new(format!("…{} ", hit.before)).muted(),
                    Span::new(hit.text.clone()).highlight().strong(),
                    Span::new(format!(" {}…", hit.after)).muted(),
                ])
                .accessible_name(format!("{name}, {page}: …{} {} {}…", hit.before, hit.text, hit.after))
                .tooltip(tl!("Go to this result").to_string())
        }
        ResultRow::SkippedHeading => ListRow::new(fmt(tl!("Not searched: {n}"), &[("n", &skipped.len().to_string())])).section_heading(),
        ResultRow::Skipped(i) => {
            let Some(file) = skipped.get(i) else { return ListRow::new(Label::Empty) };
            let name = relative_file_label(folder, &file.path);
            ListRow::new(name).detail(reason(&file.reason)).tooltip(file.path.display().to_string()).heading()
        }
        ResultRow::SkippedRest => ListRow::new(tl!("The rest are left out of this list.").to_string()).heading(),
    };
    // A dialog is as large as its content, so the list there has a height of its own; the panel
    // gives it the room that is left.
    let events = if in_dialog {
        let mut events = Vec::new();
        Stack::new().fill_width().show(ui, |ui, _| {
            events = list().sizing(Sizing::FillWidth).max_rows(DIALOG_ROWS).show_items(ui, &rows, &mut |key, _| row(key)).events;
        });
        events
    } else {
        list().natural_height(false).show_items(ui, &rows, &mut |key, _| row(key)).events
    };
    // Moving through the list with the keys must not open a file per row: Enter opens one. The
    // list has consumed the key by now, so this reads the input as it came. A screen reader's
    // click also counts as `LeadSource::Keys`, and it does open the row.
    let moving = ui.input(|i| {
        use egui::Key::{ArrowDown, ArrowUp, End, Home, PageDown, PageUp};
        i.raw
            .events
            .iter()
            .any(|event| matches!(event, egui::Event::Key { key: ArrowDown | ArrowUp | Home | End | PageDown | PageUp, pressed: true, .. }))
    });
    events.iter().rev().find_map(|event| {
        let key = match event {
            CollectionEvent::Selection { by: LeadSource::Keys, .. } if moving => return None,
            CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => *keys.last()?,
            CollectionEvent::Picked { key, .. } | CollectionEvent::Activate(key) => *key,
            _ => return None,
        };
        if let ResultRow::Match(f, m) = key { Some((f, m)) } else { None }
    })
}

struct FolderSearchDialog {
    id: DialogId,
    search: SharedSearch,
}

impl StackDialog for FolderSearchDialog {
    type Result = FolderHit;

    fn id(&self) -> DialogId {
        self.id
    }

    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<Self::Result>> {
        let mut search = self.search.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut selected = None;
        let mut dummy = false;
        let close = FooterButton::new(tl!("Close").to_string(), DialogRole::Cancel);
        let form = FormDialog::new(tl!("Search a folder").to_string(), Bind::bound(&mut dummy))
            .shaped(|d| d.roomy(true).least_width(LeastWidth::WideDialog).buttons([close]));
        let out = form.show(ui, |ui, _, _| {
            selected = search.draw(ui, true);
            true
        });
        if let Some(hit) = selected {
            return Some(DialogResult::Ok(hit));
        }
        out.closed.map(|_| {
            search.progress.stop();
            DialogResult::Cancel
        })
    }
}

/// Draw the persistent folder scope next to the active PDF.
pub(crate) fn show_panel(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    if crate::agent_scope::confined() {
        Text::new(tl!("Use the folder_search tool for agent searches.").to_string()).show(ui);
        return;
    }
    if clicked(&Button::new(tl!("Browse…").to_string()).show(ui)) {
        app.choose_folder_search_directory();
    }
    let Some(search) = app.folder_search.clone() else { return };
    let hit = search.lock().unwrap_or_else(std::sync::PoisonError::into_inner).draw(ui, false);
    if let Some(hit) = hit {
        app.open_folder_search_hit(hit);
    }
}

impl PdfCraftApp {
    /// Switch to the existing folder search, or choose its first folder.
    pub(crate) fn open_folder_search(&mut self) {
        if crate::agent_scope::confined() {
            self.notify_tr("Use the folder_search tool for agent searches.");
            return;
        }
        if self.folder_search.is_some() {
            self.show_folder_search();
        } else {
            self.choose_folder_search_directory();
        }
    }

    pub(crate) fn choose_folder_search_directory(&mut self) {
        if crate::agent_scope::confined() {
            self.notify_tr("Use the folder_search tool for agent searches.");
            return;
        }
        if self.picks_pending() {
            return;
        }
        let fields = if let Some(search) = &self.folder_search {
            search.lock().unwrap_or_else(std::sync::PoisonError::into_inner).fields.clone()
        } else {
            let mut fields = Fields::default();
            if let Some((index, _)) = self.active_ids()
                && let Some(find) = self.views[index].find.as_ref()
            {
                fields.query = find.query.clone();
                fields.case_sensitive = find.options.match_case;
                fields.whole_words = find.options.whole_word;
            }
            fields
        };
        let pick = PickRequest::folder("edit.search_folder").title(tl!("Search a folder").to_string());
        self.pick_first(pick, None, move |app, _, folder| {
            let wake = app.wake.clone();
            let queue = JobQueue::new(
                app.host.jobs_shared().clone(),
                wake.clone(),
                QueueOptions { lanes: 1, name: "folder-search", ..QueueOptions::default() },
            );
            app.stop_folder_search();
            app.pending_folder_hit = None;
            app.folder_search = Some(Arc::new(Mutex::new(FolderSearch::new(folder, fields, queue, wake))));
            app.show_folder_search();
        });
    }

    fn show_folder_search(&mut self) {
        self.folder_search_scope = true;
        if self.active_ids().is_some() {
            self.choose_right_panel(Some(crate::RightPanel::Search));
        } else if !self.dialogs.is_open::<FolderSearchDialog>()
            && let Some(search) = self.folder_search.clone()
        {
            crate::dialogs::host::open(self, FolderSearchDialog { id: dialog_id("folder-search"), search });
        }
    }

    pub(crate) fn stop_folder_search(&self) {
        if let Some(search) = &self.folder_search {
            search.lock().unwrap_or_else(std::sync::PoisonError::into_inner).progress.stop();
        }
    }

    pub(crate) fn folder_search_pass(&mut self, ctx: &egui::Context) {
        if let Some(answer) = self.dialogs.take::<FolderSearchDialog>() {
            match answer {
                DialogResult::Ok(hit) => self.open_folder_search_hit(hit),
                _ => self.stop_folder_search(),
            }
        }
        self.finish_folder_search_hit();
        if let Some(hit) = &self.pending_folder_hit {
            ctx.request_repaint_after(hit.deadline.saturating_duration_since(std::time::Instant::now()));
        }
        let visible = self.dialogs.is_open::<FolderSearchDialog>()
            || (self.folder_search_scope && self.active_ids().is_some() && self.right() == Some(crate::RightPanel::Search))
            || self.pending_folder_hit.is_some();
        if !visible {
            self.stop_folder_search();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_is_named_by_its_file_and_the_subfolder_it_is_in() {
        let folder = Path::new("/home/me/Study");
        assert_eq!(name_and_subfolder(folder, &folder.join("a.pdf")), ("a.pdf".into(), String::new()));
        let (name, subfolder) = name_and_subfolder(folder, &folder.join("Math").join("b.pdf"));
        assert_eq!((name.as_str(), subfolder.as_str()), ("b.pdf", "Math"));
    }

    #[test]
    fn skipped_files_follow_the_matches_and_a_long_list_says_it_was_cut() {
        let hit = folder_search::Match { page: 0, start: 0, before: String::new(), text: "x".into(), after: String::new() };
        let files = [FileMatches { path: "a.pdf".into(), matches: vec![hit.clone(), hit] }];
        assert_eq!(Rows::new(&files, 0).rows, [ResultRow::File(0), ResultRow::Match(0, 0), ResultRow::Match(0, 1)]);
        let cut = Rows::new(&files, MAX_SKIPPED_SHOWN + 1);
        assert_eq!(cut.rows[3], ResultRow::SkippedHeading);
        assert_eq!(cut.rows.last(), Some(&ResultRow::SkippedRest));
        assert_eq!(cut.rows.len(), 3 + 1 + MAX_SKIPPED_SHOWN + 1);
        assert!(cut.is_section(0), "file heading is not a match to open");
        assert!(!cut.is_section(1));
        assert!(!cut.is_section(2));
        assert!(cut.is_section(3), "skip the group title");
        assert!((4..cut.len()).all(|at| !cut.is_section(at)), "keep skipped-file reasons and truncation notice reachable by keyboard");
    }

    #[test]
    fn a_confined_agent_cannot_start_a_folder_picker() {
        let mut app = PdfCraftApp::for_unit_tests();
        let guard = crate::agent_scope::deny_all();
        crate::agent_scope::confine(Some(&guard), || app.open_folder_search());
        assert!(!app.picks_pending());
        assert!(app.folder_search.is_none());
    }

    #[test]
    fn native_advanced_search_is_available_without_an_open_document() {
        let app = PdfCraftApp::for_unit_tests();
        let spec = pdfcraft_engine::commands::command("edit.advanced_search").unwrap();
        assert!(app.command_enabled(spec));
        let guard = crate::agent_scope::deny_all();
        crate::agent_scope::confine(Some(&guard), || assert!(!app.command_enabled(spec)));
    }

    #[test]
    fn closing_progress_cancels_the_search() {
        let (_sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut progress = Progress::default();
        progress.job = Some(Job { receiver, cancel: cancel.clone() });
        drop(progress);
        assert!(cancel.load(Ordering::Relaxed));
    }

    #[test]
    fn results_and_failure_are_visible_as_the_worker_reports_them() {
        let (sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut progress = Progress::default();
        progress.job = Some(Job { receiver, cancel });
        sender.send(Message::Event(Event::Found(2))).unwrap();
        sender.send(Message::Event(Event::Matches(FileMatches { path: "a.pdf".into(), matches: Vec::new() }))).unwrap();
        progress.poll();
        assert_eq!(progress.found, 2);
        assert_eq!(progress.files.len(), 1);
        assert!(progress.job.is_some());
        sender.send(Message::Done(Ok(Summary { stopped: Some(Stop::Cancelled), ..Summary::default() }))).unwrap();
        progress.poll();
        assert!(progress.job.is_none());
        assert_eq!(progress.outcome, Some(Ok(Summary { stopped: Some(Stop::Cancelled), ..Summary::default() })));
    }
}
