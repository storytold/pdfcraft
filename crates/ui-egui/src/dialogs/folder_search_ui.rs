//! Native folder-wide text search, using the current dialog host and its job queue.
//! Based on the reviewed folder search from #5684 / #7846. The chosen folder is read-only.

use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

use craft::host::queue::{Cancel, JobQueue, Priority, QueueOptions};
use craft::host::{PickRequest, Wake};
use craft::ui::buttons::Button;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _, clicked};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::Text;
use craft::ui::layout_components::Row;
use craft::ui::patterns::form_dialogs::FormDialog;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::text::TextField;
use pdfcraft_engine::folder_search::{self, Event, FileMatches, Options, Skip, Skipped, Stop, Summary};

use crate::{PdfCraftApp, i18n::fmt};

const MAX_SKIPPED_SHOWN: usize = 200;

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

    fn draw(&mut self, ui: &mut egui::Ui, max_height: f32) -> Option<FolderHit> {
        if crate::agent_scope::confined() {
            Text::new(tl!("Use the folder_search tool for agent searches.").to_string()).show(ui);
            return None;
        }
        while self.queue.try_recv().is_some() {}
        self.progress.poll();
        let Self { fields, folder, progress, queue, wake, serial, selected } = self;
        let mut open = None;
        Text::new(tl!("Folder").to_string()).show(ui);
        Text::new(folder.display().to_string()).show(ui);
        let field = TextField::search(tl!("Search").to_string(), Bind::bound(&mut fields.query)).show(ui);
        let enter = field.response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        Checkbox::new(Bind::bound(&mut fields.subfolders)).label(tl!("Include subfolders").to_string()).show(ui);
        Checkbox::new(Bind::bound(&mut fields.whole_words)).label(tl!("Whole words only").to_string()).show(ui);
        Checkbox::new(Bind::bound(&mut fields.case_sensitive)).label(tl!("Case-sensitive").to_string()).show(ui);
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
        egui::ScrollArea::vertical().max_height(max_height).show(ui, |ui| {
            for (file_index, file) in progress.files.iter().enumerate() {
                let name = file.path.display().to_string();
                Text::new(name.clone()).show(ui);
                for (match_index, hit) in file.matches.iter().enumerate() {
                    let page = fmt(tl!("Page {label}"), &[("label", &hit.page.saturating_add(1).to_string())]);
                    let label = format!("{name}, {page}: …{} {} {}…", hit.before, hit.text, hit.after);
                    ui.push_id((file_index, match_index), |ui| {
                        let label =
                            if *selected == Some((file_index, match_index)) { fmt(tl!("Selected: {result}"), &[("result", &label)]) } else { label };
                        if clicked(&Button::new(label).show(ui))
                            && let Some(options) = &progress.searched_options
                        {
                            *selected = Some((file_index, match_index));
                            open = Some(FolderHit {
                                path: file.path.clone(),
                                page: hit.page,
                                start: hit.start,
                                query: options.query.clone(),
                                case_sensitive: options.case_sensitive,
                                whole_words: options.whole_words,
                                text: hit.text.clone(),
                                deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
                            });
                        }
                    });
                }
            }
            if !progress.skipped.is_empty() {
                Text::new(fmt(tl!("Not searched: {n}"), &[("n", &progress.skipped.len().to_string())])).show(ui);
                for file in progress.skipped.iter().take(MAX_SKIPPED_SHOWN) {
                    Text::new(file.path.display().to_string()).show(ui);
                    Text::new(reason(&file.reason)).show(ui);
                }
                if progress.skipped.len() > MAX_SKIPPED_SHOWN {
                    Text::new(tl!("The rest are left out of this list.").to_string()).show(ui);
                }
            }
        });
        open
    }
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
        let form = FormDialog::new(tl!("Search a folder").to_string(), Bind::bound(&mut dummy)).shaped(|d| d.roomy(true).buttons([close]));
        let out = form.show(ui, |ui, _, _| {
            let height = (ui.ctx().content_rect().height() - 320.0).clamp(100.0, 360.0);
            selected = search.draw(ui, height);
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
    let height = (ui.available_height() - 230.0).max(64.0);
    let hit = search.lock().unwrap_or_else(std::sync::PoisonError::into_inner).draw(ui, height);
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
