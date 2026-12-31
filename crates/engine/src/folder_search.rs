//! Search the text of every PDF in a folder, one file at a time (Edit ▸ Search a folder…). Nothing
//! is written. A file that can't be searched is named with its reason, never passed over.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use pdfcraft_render::{OpenError, PageText, RenderConfig, RenderPool, RenderRequest, RenderedPage, RequestKind, Retiring, Xfa, inspect};

/// Files and folders looked at, at most, as in a batch job.
pub const MAX_ENTRIES: usize = 10_000;
/// Folder levels followed down, at most, as in a batch job.
pub const MAX_DEPTH: usize = 64;
/// The largest file read, as for a tool's input.
pub const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// Matches kept unless the caller asks otherwise.
pub const DEFAULT_LIMIT: usize = 1_000;
/// The longest query taken.
pub const MAX_QUERY_CHARS: usize = 1_000;
/// Files that may run out of time before the search stops: each can leave a stuck thread behind.
pub const MAX_SLOW_FILES: usize = 3;
/// Threads earlier searches left running, at most, before a new search is refused.
pub const MAX_LEFT_RUNNING: usize = 3 * MAX_SLOW_FILES;
/// How long a file may take to load and open, and one page to read.
pub const TIME_LIMIT: Duration = Duration::from_secs(20);

/// A whole file's reading budget across all its pages. The per-page watchdog bounds one slow page;
/// this bounds a file of many pages that are each slow but under the page limit.
pub const FILE_TIME_LIMIT: Duration = Duration::from_secs(600);
/// Maximum total time for one folder search, including directory enumeration and all PDFs.
pub const SEARCH_TIME_LIMIT: Duration = Duration::from_secs(1_800);
/// Pages asked for at once.
const PAGE_BATCH: usize = 16;
/// Glyphs of context on each side of a match.
const CONTEXT: usize = 36;

/// Threads a search let go of. They can't be killed, so each counts until it exits.
/// A stuck reader can retain an entire PDF (up to 512 MiB); the count cap is not a byte cap.
/// Several outstanding searches can therefore retain multiple GiB until their workers exit.
static LEFT_RUNNING: Mutex<Vec<Retiring>> = Mutex::new(Vec::new());

/// What to look for, and where.
#[derive(Clone, Debug)]
pub struct Options {
    pub folder: PathBuf,
    pub query: String,
    pub subfolders: bool,
    pub case_sensitive: bool,
    pub whole_words: bool,
    /// Stop after this many matches.
    pub limit: usize,
    /// How long a file may take to load and open.
    pub open_limit: Duration,
    /// How long one page may take to read.
    pub page_limit: Duration,
    /// How long a whole file may take to read, across all its pages.
    pub file_limit: Duration,
    /// Whole search budget, covering directory enumeration, every file and every page.
    pub search_limit: Duration,
}

impl Options {
    pub fn new(folder: impl Into<PathBuf>, query: impl Into<String>) -> Self {
        Self {
            folder: folder.into(),
            query: query.into(),
            subfolders: true,
            case_sensitive: false,
            whole_words: false,
            limit: DEFAULT_LIMIT,
            open_limit: TIME_LIMIT,
            page_limit: TIME_LIMIT,
            file_limit: FILE_TIME_LIMIT,
            search_limit: SEARCH_TIME_LIMIT,
        }
    }
}

/// One match, with the text around it on its page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    /// 0-based.
    pub page: usize,
    /// First glyph of the match, as returned by the document text matcher.
    pub start: usize,
    pub before: String,
    pub text: String,
    pub after: String,
}

/// The matches in one file, in page order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileMatches {
    pub path: PathBuf,
    pub matches: Vec<Match>,
}

/// Why a file was not searched, or not all of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Skip {
    /// Links are not followed, so a search stays inside its folder and can't go round in circles.
    LinkOrSpecialFile,
    TooLarge,
    Unreadable(String),
    Damaged(String),
    /// Encrypted, even with no password to open it: its text may not be for copying.
    Secured,
    /// A dynamic XFA form still showing its placeholder pages. Its visible text is laid out from
    /// the XFA template when the form is opened, which folder search does not do, so its raw pages
    /// hold only placeholder text the user never sees. Skipped rather than returning it.
    DynamicXfa,
    /// Ran out of time; any matches before that are kept.
    TooSlow,
    /// These many pages could not be read.
    PagesUnread(usize),
    /// Text extraction reached a renderer limit on these pages; unread pages are counted separately.
    PagesTruncated {
        truncated: usize,
        unread: usize,
    },
}

impl Skip {
    /// A stable name for tools.
    pub fn name(&self) -> &'static str {
        match self {
            Self::LinkOrSpecialFile => "link_or_special_file",
            Self::TooLarge => "too_large",
            Self::Unreadable(_) => "unreadable",
            Self::Damaged(_) => "damaged",
            Self::Secured => "secured",
            Self::DynamicXfa => "dynamic_xfa",
            Self::TooSlow => "too_slow",
            Self::PagesUnread(_) => "pages_unread",
            Self::PagesTruncated { .. } => "pages_truncated",
        }
    }
}

/// A file, or a folder that could not be listed, and why it was left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    pub path: PathBuf,
    pub reason: Skip,
}

/// Why a search ended before the last file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    Cancelled,
    MatchLimit,
    TooManySlowFiles,
    /// Overall deadline expired. Previously found results are preserved.
    TimeLimit,
}

/// What a search has found so far, as it happens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The folder has been listed: this many PDFs to search.
    Found(usize),
    /// File `index` of those is being read.
    Reading {
        index: usize,
        path: PathBuf,
    },
    Matches(FileMatches),
    Skipped(Skipped),
}

/// How a search ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// PDFs found in the folder.
    pub found: usize,
    /// Those read to the end.
    pub searched: usize,
    pub files_with_matches: usize,
    pub matches: usize,
    /// The folder held more than [`MAX_ENTRIES`] or went deeper than [`MAX_DEPTH`].
    pub folder_cut_short: bool,
    pub stopped: Option<Stop>,
}

/// Whether `metadata`, read without following links, is a link: a symlink, or a junction on
/// Windows. A reparse point that is not a link — Windows Data Deduplication, a OneDrive
/// files-on-demand placeholder — is not one, so its file is still read. `is_symlink` checks the
/// reparse tag's name-surrogate bit on Windows, so it matches symlinks and junctions only.
pub fn linked(metadata: &std::fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

/// Search every PDF in `options.folder`. `events` hears each result as it is found, and `cancel`
/// ends the search at the next folder entry or page, or during a file's load. An `Err` means nothing
/// was searched.
pub fn search(options: &Options, cancel: &AtomicBool, mut events: impl FnMut(Event)) -> Result<Summary, String> {
    crate::guard(|| search_inner(options, cancel, &mut events, &LEFT_RUNNING))?
}

fn search_inner(options: &Options, cancel: &AtomicBool, events: &mut impl FnMut(Event), left: &Mutex<Vec<Retiring>>) -> Result<Summary, String> {
    let query = options.query.trim();
    if query.is_empty() {
        return Err("the search text is empty".into());
    }
    if query.chars().count() > MAX_QUERY_CHARS {
        return Err(format!("the search text is longer than {MAX_QUERY_CHARS} characters"));
    }
    if running(left) >= MAX_LEFT_RUNNING {
        return Err("files from earlier searches are still being read; wait for them to finish, or restart PdfCraft".into());
    }
    let deadline = Instant::now().checked_add(options.search_limit);
    // Both root metadata lookup and directory enumeration can block on a disconnected share.
    // Keep them inside the same worker, after the deadline has been established.
    let walk = match list_folder(&options.folder, options.subfolders, cancel, deadline, left)? {
        Ok(walk) => walk,
        Err(stopped) => return Ok(Summary { stopped: Some(stopped), ..Summary::default() }),
    };
    let mut summary = Summary { found: walk.pdfs.len(), folder_cut_short: walk.cut_short, ..Summary::default() };
    events(Event::Found(summary.found));
    for skipped in walk.skipped {
        events(Event::Skipped(skipped));
    }
    if cancel.load(Ordering::Relaxed) {
        summary.stopped = Some(Stop::Cancelled);
        return Ok(summary);
    }
    let mut slow = 0usize;
    for (index, path) in walk.pdfs.into_iter().enumerate() {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            summary.stopped = Some(Stop::TimeLimit);
            break;
        }
        // A previous slow worker must not let this search create unbounded new workers.
        if running(left) >= MAX_LEFT_RUNNING {
            summary.stopped = Some(Stop::TooManySlowFiles);
            break;
        }
        if summary.matches >= options.limit {
            summary.stopped = Some(Stop::MatchLimit);
            break;
        }
        if cancel.load(Ordering::Relaxed) {
            summary.stopped = Some(Stop::Cancelled);
            break;
        }
        events(Event::Reading { index, path: path.clone() });
        let read = search_file(&path, options, options.limit.saturating_sub(summary.matches), cancel, left, deadline);
        if !read.matches.is_empty() {
            summary.matches = summary.matches.saturating_add(read.matches.len());
            summary.files_with_matches = summary.files_with_matches.saturating_add(1);
            events(Event::Matches(FileMatches { path: path.clone(), matches: read.matches }));
        }
        if read.cancelled {
            summary.stopped = Some(Stop::Cancelled);
            break;
        }
        match read.skip {
            Some(reason) => {
                slow = slow.saturating_add(usize::from(reason == Skip::TooSlow));
                events(Event::Skipped(Skipped { path, reason }));
            }
            None if read.at_limit => {}
            None => summary.searched = summary.searched.saturating_add(1),
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            summary.stopped = Some(Stop::TimeLimit);
            break;
        }
        if read.at_limit {
            summary.stopped = Some(Stop::MatchLimit);
            break;
        }
        if slow >= MAX_SLOW_FILES {
            summary.stopped = Some(Stop::TooManySlowFiles);
            break;
        }
    }
    Ok(summary)
}

/// Validate the root and list its contents without allowing blocked filesystem calls to hold
/// the caller. The metadata lookup and read_dir may both block on disconnected shares.
fn list_folder(
    folder: &Path,
    subfolders: bool,
    cancel: &AtomicBool,
    deadline: Option<Instant>,
    left: &Mutex<Vec<Retiring>>,
) -> Result<Result<Walk, Stop>, String> {
    list_folder_with(folder, subfolders, cancel, deadline, left, Path::symlink_metadata)
}

/// A testable metadata provider makes a blocked initial root lookup reproducible without a
/// network share. A filesystem call cannot always be interrupted; its detached worker remains
/// under the same cap as PDF workers until it exits.
fn list_folder_with<F>(
    folder: &Path,
    subfolders: bool,
    cancel: &AtomicBool,
    deadline: Option<Instant>,
    left: &Mutex<Vec<Retiring>>,
    metadata: F,
) -> Result<Result<Walk, Stop>, String>
where
    F: FnOnce(&Path) -> std::io::Result<std::fs::Metadata> + Send + 'static,
{
    if cancel.load(Ordering::Relaxed) {
        return Ok(Err(Stop::Cancelled));
    }
    if deadline.is_some_and(|d| Instant::now() >= d) {
        return Ok(Err(Stop::TimeLimit));
    }
    let path = folder.to_path_buf();
    let stopping = Arc::new(AtomicBool::new(false));
    let worker_stop = stopping.clone();
    let (send, recv) = mpsc::sync_channel(1);
    let thread = std::thread::Builder::new()
        .name("folder-search-list".into())
        .spawn(move || {
            let result = (|| {
                let root = metadata(&path).map_err(|error| format!("{}: {error}", path.display()))?;
                if linked(&root) {
                    return Err(format!("{} is a link, which is not followed", path.display()));
                }
                if !root.is_dir() {
                    return Err(format!("{} is not a folder", path.display()));
                }
                if worker_stop.load(Ordering::Relaxed) {
                    return Ok(Walk::default());
                }
                let mut walk = Walk::default();
                walk.folder(&path, subfolders, 0, &worker_stop);
                Ok(walk)
            })();
            let _ = send.send(result);
        })
        .map_err(|e| format!("could not start folder listing: {e}"))?;
    loop {
        let stop = if cancel.load(Ordering::Relaxed) {
            Some(Stop::Cancelled)
        } else if deadline.is_some_and(|d| Instant::now() >= d) {
            Some(Stop::TimeLimit)
        } else {
            None
        };
        if let Some(stop) = stop {
            stopping.store(true, Ordering::Relaxed);
            let_go(left, thread.into());
            return Ok(Err(stop));
        }
        match recv.recv_timeout(Duration::from_millis(20)) {
            Ok(result) => return result.map(Ok),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("folder listing stopped unexpectedly".into()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

#[derive(Default)]
struct Walk {
    pdfs: Vec<PathBuf>,
    skipped: Vec<Skipped>,
    seen: usize,
    cut_short: bool,
}

impl Walk {
    fn folder(&mut self, folder: &Path, subfolders: bool, depth: usize, cancel: &AtomicBool) {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let entries = match std::fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(error) => return self.skip(folder, Skip::Unreadable(error.to_string())),
        };
        // Bound the list before sorting it; never collect an unbounded folder listing.
        let mut paths = Vec::new();
        for entry in entries {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            if self.seen >= MAX_ENTRIES {
                self.cut_short = true;
                break;
            }
            self.seen += 1;
            match entry {
                Ok(entry) => paths.push(entry.path()),
                Err(error) => self.skip(folder, Skip::Unreadable(error.to_string())),
            }
        }
        paths.sort();
        for path in paths {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let metadata = match path.symlink_metadata() {
                Ok(metadata) => metadata,
                Err(error) => {
                    self.skip(&path, Skip::Unreadable(error.to_string()));
                    continue;
                }
            };
            if linked(&metadata) || (!metadata.is_file() && !metadata.is_dir()) {
                self.skip(&path, Skip::LinkOrSpecialFile);
            } else if metadata.is_file() {
                if path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("pdf")) {
                    self.pdfs.push(path);
                }
            } else if subfolders && depth >= MAX_DEPTH {
                self.cut_short = true;
            } else if subfolders {
                self.folder(&path, subfolders, depth + 1, cancel);
            }
        }
    }

    fn skip(&mut self, path: &Path, reason: Skip) {
        self.skipped.push(Skipped { path: path.to_path_buf(), reason });
    }
}

#[derive(Default)]
struct FileRead {
    matches: Vec<Match>,
    skip: Option<Skip>,
    cancelled: bool,
    /// The match limit ended the file with some of it unread.
    at_limit: bool,
}

fn search_file(path: &Path, options: &Options, room: usize, cancel: &AtomicBool, left: &Mutex<Vec<Retiring>>, deadline: Option<Instant>) -> FileRead {
    let mut read = FileRead::default();
    // A whole-search deadline also bounds opening a slow or disconnected file.
    let open_limit = deadline.map_or(options.open_limit, |d| options.open_limit.min(d.saturating_duration_since(Instant::now())));
    let root = options.folder.clone();
    let (bytes, pages) = match open_with(path, open_limit, cancel, left, move |path| match check_file(&root, path) {
        Ok(()) => load(path),
        Err(skip) => Opened::Skip(skip),
    }) {
        Opened::File(bytes, pages) => (bytes, pages),
        Opened::Skip(skip) => {
            read.skip = Some(skip);
            return read;
        }
        Opened::Cancelled => {
            read.cancelled = true;
            return read;
        }
    };
    read_pages(bytes, pages, options, room, cancel, left, deadline)
}

/// How many of the threads let go of are still running.
fn running(left: &Mutex<Vec<Retiring>>) -> usize {
    let mut left = left.lock().unwrap_or_else(PoisonError::into_inner);
    left.retain_mut(|threads| threads.running() > 0);
    left.iter_mut().map(Retiring::running).sum()
}

fn let_go(left: &Mutex<Vec<Retiring>>, threads: Retiring) {
    left.lock().unwrap_or_else(PoisonError::into_inner).push(threads);
}

fn read_pages(
    bytes: Arc<Vec<u8>>,
    pages: usize,
    options: &Options,
    room: usize,
    cancel: &AtomicBool,
    left: &Mutex<Vec<Retiring>>,
    deadline: Option<Instant>,
) -> FileRead {
    // The pool, not a bare renderer: its watchdog stops a page that would otherwise never end.
    // No replacement: its retry would run beside the stuck thread, with a time limit of its own.
    let mut pool = RenderPool::new(bytes, 1, RenderConfig::default()).without_replacements();
    pool.set_stuck_after(options.page_limit);
    let read = read_queued(&mut pool, pages, options, room, cancel, deadline, RenderPool::try_recv);
    // With every page answered its worker is idle; otherwise it may be on a page that never ends.
    if read.cancelled || read.at_limit || read.skip == Some(Skip::TooSlow) {
        let_go(left, pool.retire());
    }
    read
}

fn read_queued(
    pool: &mut RenderPool,
    pages: usize,
    options: &Options,
    room: usize,
    cancel: &AtomicBool,
    search_deadline: Option<Instant>,
    mut receive: impl FnMut(&RenderPool) -> Option<RenderedPage>,
) -> FileRead {
    let mut read = FileRead::default();
    // The validated, trimmed query is already stored in the search options.
    let query = options.query.trim();
    let mut unread = 0usize;
    let mut truncated = 0usize;
    let mut first = 0;
    let deadline = Instant::now().checked_add(options.file_limit);
    'pages: while first < pages {
        let end = first.saturating_add(PAGE_BATCH).min(pages);
        pool.set_queue(
            (first..end).map(|page| RenderRequest { page, kind: RequestKind::Text, tile: None, scale: 1.0, tag: 0, preview: false }).collect(),
        );
        for _ in first..end {
            if read.matches.len() >= room {
                read.at_limit = true;
                break 'pages;
            }
            let page = loop {
                if cancel.load(Ordering::Relaxed) {
                    read.cancelled = true;
                    return read;
                }
                // A file of many pages each slow but under the page limit, or one page slow but
                // under it, can't hold the search (or an uncancellable tool call) indefinitely:
                // the whole-file budget is checked here, while waiting for a page, not only once
                // it arrives. Matches found so far stay in `read`, and the TooSlow return routes
                // through read_pages' retirement path.
                if deadline.is_some_and(|d| Instant::now() >= d) || search_deadline.is_some_and(|d| Instant::now() >= d) {
                    read.skip = Some(Skip::TooSlow);
                    return read;
                }
                if let Some(page) = receive(pool) {
                    break page;
                }
                std::thread::sleep(Duration::from_millis(1));
            };
            match (page.error, page.text) {
                (Some(_), _) if pool.timed_out() => {
                    read.skip = Some(Skip::TooSlow);
                    return read;
                }
                // A successful text request still may be partial, or fail to supply text at all.
                (Some(_), _) | (None, None) => unread = unread.saturating_add(1),
                (None, Some(text)) => {
                    truncated = truncated.saturating_add(usize::from(text.truncated));
                    if collect(&text, page.request.page, query, options, room, &mut read.matches) {
                        read.at_limit = true;
                        break 'pages;
                    }
                }
            }
        }
        first = end;
    }
    read.skip = if truncated > 0 { Some(Skip::PagesTruncated { truncated, unread }) } else { (unread > 0).then_some(Skip::PagesUnread(unread)) };
    read
}

/// Recheck the root, intermediate directories and leaf before opening an enumerated file.
/// This detects replacements that have already happened, not an atomic defence against a
/// concurrent filesystem mutation between the metadata lookup and the open.
fn check_file(root: &Path, path: &Path) -> Result<(), Skip> {
    let relative = path.strip_prefix(root).map_err(|_| Skip::LinkOrSpecialFile)?;
    let mut at = root.to_path_buf();
    let mut parts = relative.components().peekable();
    let root_meta = at.symlink_metadata().map_err(|error| Skip::Unreadable(error.to_string()))?;
    if linked(&root_meta) || !root_meta.is_dir() {
        return Err(Skip::LinkOrSpecialFile);
    }
    while let Some(part) = parts.next() {
        let std::path::Component::Normal(name) = part else { return Err(Skip::LinkOrSpecialFile) };
        at.push(name);
        let metadata = at.symlink_metadata().map_err(|error| Skip::Unreadable(error.to_string()))?;
        let expected_kind = if parts.peek().is_some() { metadata.is_dir() } else { metadata.is_file() };
        if linked(&metadata) || !expected_kind {
            return Err(Skip::LinkOrSpecialFile);
        }
    }
    if relative.as_os_str().is_empty() {
        return Err(Skip::LinkOrSpecialFile);
    }
    Ok(())
}

fn read_bytes(path: &Path) -> Result<Vec<u8>, Skip> {
    let unreadable = |error: std::io::Error| Skip::Unreadable(error.to_string());
    let file = std::fs::File::open(path).map_err(unreadable)?;
    let metadata = file.metadata().map_err(unreadable)?;
    if !metadata.is_file() {
        return Err(Skip::LinkOrSpecialFile);
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err(Skip::TooLarge);
    }
    let mut bytes = Vec::new();
    // It may have grown since: never read past the limit.
    file.take(MAX_FILE_BYTES.saturating_add(1)).read_to_end(&mut bytes).map_err(unreadable)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(Skip::TooLarge);
    }
    Ok(bytes)
}

enum Opened {
    File(Arc<Vec<u8>>, usize),
    Skip(Skip),
    Cancelled,
}

/// Load the file on a thread of its own: a read lasts as long as its disk or share takes, and the
/// render pool's watchdog doesn't cover parsing.
#[cfg(test)]
fn open(path: &Path, limit: Duration, cancel: &AtomicBool, left: &Mutex<Vec<Retiring>>) -> Opened {
    open_with(path, limit, cancel, left, load)
}

fn open_with(
    path: &Path,
    limit: Duration,
    cancel: &AtomicBool,
    left: &Mutex<Vec<Retiring>>,
    loader: impl FnOnce(&Path) -> Opened + Send + 'static,
) -> Opened {
    let (sender, receiver) = mpsc::channel();
    let path = path.to_path_buf();
    let spawned = std::thread::Builder::new().name("folder-search-open".into()).spawn(move || {
        let _ = sender.send(loader(&path));
    });
    let thread = match spawned {
        Ok(thread) => thread,
        Err(error) => return Opened::Skip(Skip::Unreadable(error.to_string())),
    };
    let started = Instant::now();
    let gave_up = loop {
        if cancel.load(Ordering::Relaxed) {
            break Opened::Cancelled;
        }
        if started.elapsed() >= limit {
            break Opened::Skip(Skip::TooSlow);
        }
        match receiver.recv_timeout(Duration::from_millis(20)) {
            Ok(opened) => return opened,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Opened::Skip(Skip::Damaged("the reader stopped unexpectedly".into())),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    };
    let_go(left, thread.into());
    gave_up
}

fn load(path: &Path) -> Opened {
    let bytes = match read_bytes(path) {
        Ok(bytes) => Arc::new(bytes),
        Err(skip) => return Opened::Skip(skip),
    };
    match inspect(bytes.clone(), None) {
        Ok(info) if info.encrypted => Opened::Skip(Skip::Secured),
        // A dynamic XFA form shows placeholder pages until its template is laid out at open, which
        // folder search does not do; its raw pages hold only placeholder text the user never sees.
        // The inspector's verdict is the one normal open uses, so a config-declared static form
        // (no fields but `dynamicRender` forbidden) keeps its visible pages and stays searchable.
        Ok(info) if info.xfa == Some(Xfa::Dynamic) => Opened::Skip(Skip::DynamicXfa),
        Ok(info) => Opened::File(bytes, info.pages.len()),
        Err(OpenError::NeedsPassword | OpenError::WrongPassword) => Opened::Skip(Skip::Secured),
        Err(error) => Opened::Skip(Skip::Damaged(error.to_string())),
    }
}

/// Add the page's matches, up to `room` in all. Returns whether any had to be left out.
fn collect(text: &PageText, page: usize, query: &str, options: &Options, room: usize, matches: &mut Vec<Match>) -> bool {
    let glyphs = text.glyphs.len();
    let left = room.saturating_sub(matches.len());
    // One more than there is room for proves that some were left out.
    let found = text.find_opts_limited(query, options.case_sensitive, options.whole_words, left.saturating_add(1));
    let more = found.len() > left;
    for range in found.into_iter().take(left) {
        let (start, end) = (range.start.min(glyphs), range.end.min(glyphs));
        matches.push(Match {
            page,
            start,
            before: excerpt(text, start.saturating_sub(CONTEXT)..start),
            text: excerpt(text, start..end),
            after: excerpt(text, end..end.saturating_add(CONTEXT).min(glyphs)),
        });
    }
    more
}

fn excerpt(text: &PageText, range: std::ops::Range<usize>) -> String {
    text.text_of(range).split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests;
