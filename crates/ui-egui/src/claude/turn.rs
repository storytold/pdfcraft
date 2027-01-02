//! A turn from the send to its last event: starting it, stopping it, and taking what it reports.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::TryRecvError;

use super::Active;
use super::context::{self, Chip};
use super::draft::Picture;
use super::pages::PageRef;
use super::panel::doc_key;
use super::run::{Activity, TurnEvent, TurnRequest};
use super::store::{Point, STOPPED, Turn};
use crate::PdfCraftApp;
use crate::i18n::fmt;

/// What Claude is doing, from what it did last. It names only pages an event named.
pub fn status_line(activity: &[Activity]) -> String {
    match activity.last() {
        Some(Activity::ReadPage(_)) => {
            let last = activity.iter().rev().map_while(|a| if let Activity::ReadPage(page) = a { Some(*page) } else { None });
            let mut pages: Vec<usize> = last.collect();
            pages.sort_unstable();
            pages.dedup();
            pages_line(&pages)
        }
        Some(Activity::Search) => tl!("Searching the document").to_string(),
        _ => tl!("Working on it").to_string(),
    }
}

/// `pages` is sorted, without repeats, and not empty.
fn pages_line(pages: &[usize]) -> String {
    let (first, last) = (pages[0], pages[pages.len() - 1]);
    if pages.len() == 1 {
        return fmt(tl!("Reading page {page}"), &[("page", &first.to_string())]);
    }
    if last - first + 1 == pages.len() {
        return fmt(tl!("Reading pages {first} to {last}"), &[("first", &first.to_string()), ("last", &last.to_string())]);
    }
    if pages.len() > 4 {
        return fmt(tl!("Reading {count} pages"), &[("count", &pages.len().to_string())]);
    }
    let list: Vec<String> = pages[..pages.len() - 1].iter().map(usize::to_string).collect();
    fmt(tl!("Reading pages {pages} and {last}"), &[("pages", &list.join(", ")), ("last", &last.to_string())])
}

impl PdfCraftApp {
    /// Stops the running turn: its process is killed and the question is left with what had come back.
    pub fn claude_stop(&mut self) {
        let Some((tab, _)) = self.claude.running else { return };
        self.claude.stop_running();
        if let Some(turn) = self.claude.chats.tabs.get_mut(tab).and_then(|t| t.turns.last_mut()) {
            turn.live = false;
            turn.error = Some(STOPPED.to_owned());
        }
        self.claude_save();
    }

    /// Sends the question and the pending chips of the active chat.
    pub fn claude_send(&mut self) {
        let c = &mut self.claude;
        let active = c.chats.active;
        let pending = &c.chats.tabs[active].pending;
        // The context alone is a question; so is the text alone.
        if c.running.is_some() || (c.input.trim().is_empty() && pending.is_empty()) || !pending.iter().all(Chip::ready) {
            return;
        }
        c.send_when_ready = false;
        let question = std::mem::take(&mut c.input).trim().to_owned();
        let images = std::mem::take(&mut c.pasted).in_text(&question);
        let chips = std::mem::take(&mut c.chats.tabs[active].pending);
        self.claude_start(chips, question, images);
    }

    /// Sends turn `turn` of the active chat again. It replaces a last turn that failed or was cut off; otherwise the new
    /// one is added at the end.
    pub fn claude_ask_again(&mut self, turn: usize) {
        if self.claude.running.is_some() {
            return;
        }
        let turns = &mut self.claude.chats.tabs[self.claude.chats.active].turns;
        let Some(Turn { chips, question, images, error, .. }) = turns.get(turn).cloned() else { return };
        if error.is_some() && turn + 1 == turns.len() {
            turns.pop();
        }
        self.claude_start(chips, question, images);
    }

    /// Starts a turn of the active chat.
    pub(super) fn claude_start(&mut self, chips: Vec<Chip>, question: String, images: Vec<Picture>) {
        let wake = self.wake.clone();
        let c = &mut self.claude;
        let active = c.chats.active;
        let (model, effort) = (c.chats.model(), c.chats.effort());
        let tab = &mut c.chats.tabs[active];
        if tab.title.is_empty() {
            tab.title = if question.is_empty() { chips.first().map(Chip::label).unwrap_or_default() } else { question.chars().take(40).collect() };
        }
        // A new session knows nothing of what the chat shows, so it is told.
        let recap = tab.side.as_ref().map(|s| s.recap.clone()).unwrap_or_default() + &context::recap(&tab.turns);
        let prompt = context::build_prompt(&chips, &context::with_pictures(&question, &images));
        let anew = context::after_recap(&recap, &prompt);
        let from = tab.from.clone();
        let session = from.as_ref().map(|p| p.session.clone()).or_else(|| tab.session.clone());
        let request = TurnRequest {
            prompt: if session.is_some() { prompt } else { anew.clone() },
            session,
            fork: from.is_some(),
            at: from.and_then(|p| p.message),
            add_dirs: context::dirs_for(&chips, &c.root),
            mcp_config: mcp_config(&c.root, &chips),
            model,
            effort,
            cancel: Arc::default(),
        };
        tab.turns.push(Turn { chips, question, images, live: true, ..Default::default() });
        c.running = Some((active, (c.runner)(request.clone(), wake)));
        c.active = Some(Active { request, anew, message: None, session_seen: false, retried: false });
        c.undo = None;
        c.editing = None;
        c.bar = None;
        c.activity.clear();
        self.claude_save();
    }

    /// Takes what the running turn and the cache threads have reported.
    pub fn claude_poll(&mut self) {
        let mut events = Vec::new();
        let mut stopped = false;
        if let Some((_, rx)) = &self.claude.running {
            loop {
                match rx.try_recv() {
                    Ok(e) => events.push(e),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        stopped = true;
                        break;
                    }
                }
            }
        }
        if let Some((tab, _)) = self.claude.running {
            let mut finished = false;
            let mut retry = None;
            for e in events {
                let tab = &mut self.claude.chats.tabs[tab];
                match e {
                    TurnEvent::Session(id) => {
                        tab.session = Some(id);
                        tab.from = None;
                        if let Some(a) = self.claude.active.as_mut() {
                            a.session_seen = true;
                        }
                    }
                    TurnEvent::Activity(done) => self.claude.activity.extend(done),
                    TurnEvent::Message(id) => {
                        if let Some(a) = self.claude.active.as_mut() {
                            a.message = Some(id);
                        }
                    }
                    TurnEvent::Delta(t) => {
                        self.claude.activity.clear();
                        if let Some(turn) = tab.turns.last_mut() {
                            turn.answer.push_str(&t);
                        }
                    }
                    TurnEvent::Done(result) => {
                        // `--resume` found no such conversation: ask once more as a new one.
                        if result.is_err()
                            && let Some(a) = self.claude.active.as_mut()
                            && !a.session_seen
                            && !a.retried
                            && a.request.session.is_some()
                        {
                            a.retried = true;
                            (a.request.session, a.request.fork, a.request.at) = (None, false, None);
                            a.request.prompt.clone_from(&a.anew);
                            a.request.cancel = Arc::default();
                            (tab.session, tab.from) = (None, None);
                            self.claude.activity.clear();
                            if let Some(turn) = tab.turns.last_mut() {
                                turn.answer.clear();
                            }
                            retry = Some(a.request.clone());
                            break;
                        }
                        finished = true;
                        if let Some(turn) = tab.turns.last_mut() {
                            match result {
                                Ok(text) if text.trim().is_empty() && turn.answer.trim().is_empty() => {
                                    turn.error = Some(tl!("Claude returned no answer").to_string());
                                }
                                Ok(text) => {
                                    turn.answer = text;
                                    turn.error = None;
                                    let message = self.claude.active.as_mut().and_then(|a| a.message.take());
                                    turn.point = tab.session.clone().zip(message).map(|(session, m)| Point { session, message: Some(m) });
                                }
                                Err(e) => {
                                    turn.answer.clear();
                                    turn.error = Some(e);
                                }
                            }
                        }
                    }
                }
            }
            if let Some(request) = retry {
                let wake = self.wake.clone();
                self.claude.running = Some((tab, (self.claude.runner)(request, wake)));
                return self.claude_poll_caches();
            }
            if stopped && !finished {
                finished = true;
                if let Some(turn) = self.claude.chats.tabs[tab].turns.last_mut() {
                    turn.answer.clear();
                    turn.error = Some(tl!("Claude stopped without an answer").to_string());
                }
            }
            if finished {
                self.claude.running = None;
                self.claude.active = None;
                if let Some(turn) = self.claude.chats.tabs[tab].turns.last_mut() {
                    turn.live = false;
                }
                self.claude_save();
            }
        }
        self.claude_poll_caches();
    }

    /// Where a page reference in the answer of turn `turn` goes: the view and the page, counted from 0. `None` when that
    /// is not certain: the document is closed, the page is past its end, or the chat is about more than one document.
    pub fn claude_ref_target(&self, turn: usize, r: &PageRef) -> Option<(usize, usize)> {
        let docs = |view: &crate::DocView| self.session.get(view.id);
        let index = if let Some(file) = &r.file {
            let mut named = self.views.iter().enumerate().filter(|(_, v)| docs(v).is_some_and(|d| d.name == *file));
            let (index, _) = named.next()?;
            // Two open files of one name: either could be meant.
            named.next().is_none().then_some(index)?
        } else {
            let turns = &self.claude.chats.tabs[self.claude.chats.active].turns;
            let chips = turns.get(..=turn)?.iter().rev().map(|t| &t.chips).find(|chips| chips.iter().any(|c| doc_of(c).is_some()))?;
            let mut about: Vec<(Option<&Path>, &str)> = chips.iter().filter_map(doc_of).collect();
            about.sort_unstable();
            about.dedup();
            let [(path, name)] = about[..] else { return None };
            self.claude_view_of(path, name)?
        };
        let pages = docs(&self.views[index])?.info.pages.len();
        (1..=pages).contains(&r.page).then(|| (index, r.page - 1))
    }

    /// The view of the document at `path`, or of the unsaved one called `name`.
    pub(super) fn claude_view_of(&self, path: Option<&Path>, name: &str) -> Option<usize> {
        self.views.iter().position(|v| {
            self.session.get(v.id).is_some_and(|d| match path {
                Some(p) => d.path.as_deref().map(Path::new) == Some(p),
                None => d.path.is_none() && d.name == name,
            })
        })
    }

    fn claude_poll_caches(&mut self) {
        let mut done = Vec::new();
        for (key, rx) in &self.claude.caching {
            match rx.try_recv() {
                Ok(dir) => done.push((key.clone(), dir)),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => done.push((key.clone(), None)),
            }
        }
        for (key, dir) in done {
            self.claude.caching.remove(&key);
            let mut failed = false;
            for tab in &mut self.claude.chats.tabs {
                tab.pending.retain_mut(|chip| match chip {
                    Chip::ThisDoc { doc_path, name, cache } if cache.is_none() && doc_key(doc_path.as_deref(), name) == key => match &dir {
                        Some(d) => {
                            *cache = Some(d.clone());
                            true
                        }
                        None => {
                            failed = true;
                            false
                        }
                    },
                    _ => true,
                });
            }
            if failed {
                self.claude.send_when_ready = false;
                self.notify(tl!("Couldn't read the text of the document for Claude").to_string());
            }
            self.claude_save();
        }
        // A question that was waiting for the text of its document.
        let c = &self.claude;
        if c.send_when_ready && c.running.is_none() && c.chats.tabs[c.chats.active].pending.iter().all(Chip::ready) {
            self.claude_send();
        }
    }
}

/// The document a chip is from, or names: its path, or its name while it is unsaved.
pub(super) fn doc_of(chip: &Chip) -> Option<(Option<&Path>, &str)> {
    match chip {
        Chip::ThisDoc { doc_path, name, .. }
        | Chip::ThisPage { doc_path, name, .. }
        | Chip::Text { doc_path, name, .. }
        | Chip::Area { doc_path, name, .. } => Some((doc_path.as_deref(), if doc_path.is_some() { "" } else { name })),
        Chip::File { path } => path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")).then_some((Some(path), "")),
        Chip::Said { .. } => None,
    }
}

/// The deepest folder that holds every one of `docs`.
pub(crate) fn common_dir(docs: &[PathBuf]) -> Option<PathBuf> {
    let mut dirs = docs.iter().filter_map(|d| d.parent());
    let mut common: PathBuf = dirs.next()?.to_path_buf();
    for dir in dirs {
        while !dir.starts_with(&common) {
            if !common.pop() {
                return None;
            }
        }
    }
    // Documents with nothing in common would grant the whole disk.
    common.parent().is_some().then_some(common)
}

/// Writes `<root>/mcp.json` for `pdfcraft-cli mcp`, reading the folder the chips' documents are in. `None` when no
/// chip has a saved document or `pdfcraft-cli` is not on `PATH`.
pub fn mcp_config(root: &Path, chips: &[Chip]) -> Option<PathBuf> {
    let docs: Vec<PathBuf> = chips.iter().filter_map(|c| c.doc_path().map(Path::to_path_buf)).collect();
    let read_root = common_dir(&docs)?;
    let cli = std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join("pdfcraft-cli")).find(|p| p.is_file())?;
    // The tools Claude may call are all reads; the write root is an empty folder of its own.
    let scratch = root.join("scratch");
    std::fs::create_dir_all(&scratch).ok()?;
    let config = serde_json::json!({ "mcpServers": { "pdfcraft": {
        "command": cli,
        "args": ["mcp", "--automation-read-root", read_root, "--automation-write-root", scratch],
    } } });
    let path = root.join("mcp.json");
    std::fs::write(&path, serde_json::to_vec_pretty(&config).ok()?).ok()?;
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_deepest_common_folder_of_documents() {
        assert_eq!(common_dir(&["/a/b/x.pdf".into(), "/a/c/y.pdf".into()]), Some(PathBuf::from("/a")));
        assert_eq!(common_dir(&["/a/b/x.pdf".into()]), Some(PathBuf::from("/a/b")));
        assert_eq!(common_dir(&[]), None);
        assert_eq!(common_dir(&["/a/x.pdf".into(), "/b/y.pdf".into()]), None, "the root is not a folder to read");
    }

    #[test]
    fn the_status_names_the_pages_just_read() {
        use Activity::{Other, ReadPage as P, Search};
        for (activity, line) in [
            (&[][..], "Working on it"),
            (&[Other], "Working on it"),
            (&[P(3)], "Reading page 3"),
            (&[P(3), P(3)], "Reading page 3"),
            (&[P(4), P(2), P(3)], "Reading pages 2 to 4"),
            (&[P(9), P(2), P(5)], "Reading pages 2, 5 and 9"),
            (&[P(2), P(7)], "Reading pages 2 and 7"),
            (&[P(1), P(3), P(5), P(7), P(9)], "Reading 5 pages"),
            (&[P(1), Search], "Searching the document"),
            (&[P(1), Search, P(8)], "Reading page 8"),
            (&[P(1), Other], "Working on it"),
        ] {
            assert_eq!(status_line(activity), line);
        }
    }
}
