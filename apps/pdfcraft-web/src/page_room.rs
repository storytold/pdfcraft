//! The page's own room, kept in the browser (increments 1.35–1.36): a page without a desktop host
//! holds the room's replica itself and persists it where the browser keeps files.
//!
//! The adapter already carries the pieces: `BridgeRoom` is one document's room over the page
//! bridge, `PageReplica` is the window's edit path over it, and `Store` owns the base and the
//! journal. What the page adds is durability — the page's claim to a room that outlives a reload.
//! The browser store keeps one snapshot plus the journal lines after it, so an edit appends one
//! record instead of rewriting the whole document (increment 1.36).
//!
//! - a first open (`?page-room=<id>` with `?file=<url>`) seeds the room from the fetched document;
//! - every frame that changed the room hands the sink what is due: a line per accepted change, and
//!   a new snapshot every `COMPACT_EVERY` changes or after a commit;
//! - a reload reads the snapshot and the lines back and opens the room from them with no seed, so
//!   the version and the journal continue where the closed page left them — the reconnect path;
//! - a second tab on the same `?page-room=` does not claim the write lease: it opens the same state
//!   with `PageReplica::reader`, never appends and cannot overwrite the owner's store (1.36);
//! - the owner posts each appended line on the room's `BroadcastChannel` and the reader applies it on
//!   that message, with the journal poll kept as the fallback (1.38);
//! - a reader that fell past one or more compactions reads the store's latest snapshot plus tail
//!   and the window replaces its document in place, so the browser page never reloads (1.43);
//! - the write lease is a heartbeat both halves keep asking about (1.40): the owner touches its
//!   record, a reader takes the room once the owner's tab is gone and reopens as its writer, and a
//!   tab that lost the room writes nothing and reopens as a reader;
//! - File › Save is the room's commit lock, published through the cabinet the page already has
//!   from `?cabinet=` (increment 1.34's `fetch` sink) — the `.pdf` the cabinet receives is the
//!   room's replica, not the window's build.
//!
//! Shell parameters, all optional except the first: `?page-room=<id>` (the room and its database),
//! `?file=<url>` (the document a fresh room starts from), `?name=` (the tab and commit file id),
//! `?author=` (the actor the page's own edits carry), and the cabinet's `?cabinet=`, `#ticket=`,
//! `?file-id=`, `?version=`/`#etag=` from `cabinet`. A page without `?page-room=` is the
//! single-user editor and the `?room=` client it was.

use pdfcraft_collab_adapter::commit::{Cabinet, CabinetError, CommitRequest, Committed};
use pdfcraft_collab_adapter::{AdapterError, BridgeRoom, JournalFollow, PageReplica, RelayBeat, RelayFeed, RoomLoop, Seed, SnapshotSink, Store};

#[cfg(target_arch = "wasm32")]
use std::cell::RefCell;
#[cfg(target_arch = "wasm32")]
use std::rc::Rc;

/// One page's room as the shell hands it to the window: the replica the app drives, the document
/// it holds (the room's base plus journal) and the name both carry. A reader tab also carries the
/// feed its poll fills (increment 1.37); the owner tab has none.
pub struct PageRoom {
    pub replica: PageReplica<Box<dyn Cabinet>>,
    pub bytes: Vec<u8>,
    pub name: String,
    /// The owner's journal, as the reader's poll collects it. `None` for the tab that writes.
    pub relay: Option<RelayFeed>,
}

/// Build the page's room from the state its shell kept and the cabinet that takes its commits.
/// This is the whole assembly with no browser API in it: the caller supplies the store (restored
/// from a snapshot plus its journal tail, or fresh), the seed a new room starts from, the sink
/// each change goes to, and whether this tab may write.
pub fn open(
    cabinet: Box<dyn Cabinet>,
    name: &str,
    store: Store,
    seed: Option<Seed>,
    actor: &str,
    sink: Box<dyn SnapshotSink>,
    reader: bool,
) -> Result<PageRoom, AdapterError> {
    // A room the shell read back already holds its state: the first pump must not write it again.
    let restored = seed.is_none();
    let room = RoomLoop::open_with(cabinet, name, store, seed)?;
    let mut bridge = BridgeRoom::new(room);
    // The window opens the document the room stands at, journal tail included; `PageReplica`
    // reads the same bytes, so the window's copy and the room's start together.
    let bytes = bridge.base_bytes()?;
    bridge.set_snapshot_sink(sink);
    if restored {
        bridge.adopt_persisted();
    }
    let replica = if reader { PageReplica::reader(bridge, name, actor)? } else { PageReplica::new(bridge, name, actor)? };
    Ok(PageRoom { replica, bytes, name: name.to_owned(), relay: None })
}

/// A page room whose cabinet is missing: the room edits and persists, and a Save is refused with
/// the reason instead of silently downloading what the document's owner expects committed.
struct NoCabinet;

impl Cabinet for NoCabinet {
    fn commit(&mut self, _request: &CommitRequest) -> Result<Committed, CabinetError> {
        Err(CabinetError::Unavailable("this page's room has no cabinet; open it with ?cabinet=".to_owned()))
    }
}

/// A reader's cabinet: the tab does not own the room, so a Save says why instead of racing the
/// owner's commit with a second base.
struct ReaderCabinet;

impl Cabinet for ReaderCabinet {
    fn commit(&mut self, _request: &CommitRequest) -> Result<Committed, CabinetError> {
        Err(CabinetError::Forbidden)
    }
}

/// Whether this page was opened with `?page-room=`; the shell checks before it awaits anything.
#[cfg(target_arch = "wasm32")]
pub fn requested() -> bool {
    query_param("page-room").is_some_and(|room| !room.trim().is_empty())
}

/// The browser's half of the room's durability: the adapter's compaction plan decides, this sink
/// writes what it names. `store` replaces the snapshot and drops the lines it now contains,
/// `append` adds one line and posts it on the room's channel for the reader tabs (increment 1.38).
#[cfg(target_arch = "wasm32")]
struct BrowserSink {
    store: Rc<crate::store::BrowserStore>,
    /// The room's channel; `None` when the browser has none, and the readers poll instead.
    channel: Option<Rc<web_sys::BroadcastChannel>>,
}

#[cfg(target_arch = "wasm32")]
impl SnapshotSink for BrowserSink {
    fn store(&mut self, version: u64, snapshot: &[u8]) {
        self.store.save_snapshot(version, snapshot);
    }

    fn append(&mut self, version: u64, record: &[u8]) {
        self.store.append(version, record);
        // The fast path travels beside the durable one: a message the channel drops is still in the
        // store, where the reader's poll reads it.
        if let Some(channel) = &self.channel {
            match RelayBeat::of_line(record).and_then(|beat| beat.wire()) {
                Ok(message) => {
                    if let Err(error) = channel.post_message(&wasm_bindgen::JsValue::from_str(&message)) {
                        eframe::web_sys::console::warn_1(&format!("PdfCraft: the room's beat was not posted: {error:?}").into());
                    }
                }
                Err(error) => {
                    eframe::web_sys::console::warn_1(&format!("PdfCraft: the appended line is not a beat: {error}").into());
                }
            }
        }
    }

    fn incremental(&self) -> bool {
        true
    }
}

/// Load (or seed) the room from the browser store and hand it to the window. `None` when the page
/// did not ask for one or the store cannot be read; a page that cannot seed a fresh room says why
/// in the console and stays the single-user editor.
#[cfg(target_arch = "wasm32")]
pub async fn open_from_window(wake: craft::host::Wake) -> Option<PageRoom> {
    use crate::store::BrowserStore;

    let id = query_param("page-room").filter(|room| !room.trim().is_empty())?;
    let name = query_param("name").filter(|name| !name.trim().is_empty()).unwrap_or_else(|| format!("{id}.pdf"));
    let actor = query_param("author").filter(|author| !author.trim().is_empty()).unwrap_or_else(|| "page".to_owned());
    let cabinet = crate::cabinet::from_window(wake.clone());

    let browser = match BrowserStore::open(&format!("pdfcraft-room-{id}")).await {
        Ok(store) => Rc::new(store),
        Err(error) => {
            eframe::web_sys::console::warn_1(&format!("PdfCraft: the room's browser store did not open: {error}").into());
            return None;
        }
    };
    let stored = browser.load().await.unwrap_or_else(|error| {
        eframe::web_sys::console::warn_1(&format!("PdfCraft: the room's browser store did not read: {error}").into());
        crate::store::Stored { snapshot: None, tail: Vec::new() }
    });
    let store = match stored.snapshot {
        Some(bytes) => match Store::from_snapshot_with_tail(&bytes, &stored.tail) {
            Ok(store) => store,
            Err(error) => {
                // A store this build cannot read is not a room: start again from `?file=` and
                // overwrite the value with the next frame's state.
                eframe::web_sys::console::warn_1(&format!("PdfCraft: the stored room was not readable: {error}").into());
                Store::in_memory()
            }
        },
        None => {
            if !stored.tail.is_empty() {
                eframe::web_sys::console::warn_1(
                    &format!("PdfCraft: the room's browser store holds {} journal lines without a snapshot; starting again", stored.tail.len())
                        .into(),
                );
            }
            Store::in_memory()
        }
    };

    // The write lease decides the tab's half: one tab owns the room and writes the snapshot and the
    // lines, a second tab reads the same state and never overwrites it. A browser without the
    // lease (the claim refused) also turns the tab into a reader, which is the safe side. The tab's
    // token survives a reload (the store keeps it in session storage), so the owner that reloads
    // claims its own lease and stays the writer.
    let writer = browser.claim().await.unwrap_or_else(|error| {
        eframe::web_sys::console::warn_1(&format!("PdfCraft: the room's write lease was not claimed: {error}; this tab is a reader").into());
        false
    });

    let seed = if store.base().ok().flatten().is_none() {
        let Some(url) = query_param("file") else {
            eframe::web_sys::console::warn_1(
                &format!("PdfCraft: ?page-room={id} needs ?file=<url> the first time; the room has no document yet").into(),
            );
            return None;
        };
        match crate::fetch_bytes(&url).await {
            Ok(bytes) => {
                // A reopened cabinet file names the copy the first commit replaces, the way the
                // desktop's seed does.
                let (etag, cabinet_version) =
                    cabinet.as_ref().and_then(|cabinet| cabinet.copy.clone()).map_or((None, None), |(version, etag)| (Some(etag), Some(version)));
                Some(Seed { bytes, etag, cabinet_version })
            }
            Err(error) => {
                eframe::web_sys::console::error_1(&format!("PdfCraft: the room's document did not load from {url}: {error}").into());
                return None;
            }
        }
    } else {
        None
    };

    // The room's own file id is what the cabinet names; the tab's name is the display default.
    let file = cabinet.as_ref().and_then(|cabinet| cabinet.file.clone()).unwrap_or_else(|| name.clone());
    let cabinet: Box<dyn Cabinet> =
        if writer { cabinet.map_or_else(|| Box::new(NoCabinet) as Box<dyn Cabinet>, |cabinet| cabinet.cabinet) } else { Box::new(ReaderCabinet) };
    // The room's channel (increment 1.38): the writer posts every appended line, the reader wakes
    // on it. A browser without one keeps the poll for both.
    let channel = relay_channel(&format!("pdfcraft-relay-{id}"));
    let sink: Box<dyn SnapshotSink> =
        if writer { Box::new(BrowserSink { store: Rc::clone(&browser), channel: channel.clone() }) } else { Box::new(|_: u64, _: &[u8]| {}) };
    match open(cabinet, &file, store, seed, &actor, sink, !writer) {
        Ok(mut room) => {
            // The lease is a heartbeat both halves keep (increment 1.40): the writer refreshes its
            // record, the reader watches for it to go stale and takes the room when it does.
            watch_lease(Rc::clone(&browser), writer);
            if !writer {
                eframe::web_sys::console::warn_1(&format!("PdfCraft: ?page-room={id} is open in another tab; this tab is a reader").into());
                // The reader follows the owner's journal from the version it opened at
                // (increments 1.37–1.38): the channel wakes it on each new line and the poll queues
                // anything the channel missed.
                let feed = RelayFeed::new();
                let follow = JournalFollow::after(room.replica.version());
                spawn_relay(Rc::clone(&browser), feed.clone(), follow, channel, wake);
                room.relay = Some(feed);
            }
            Some(PageRoom { name, ..room })
        }
        Err(error) => {
            eframe::web_sys::console::error_1(&format!("PdfCraft: the page's room did not open: {error}").into());
            None
        }
    }
}

/// The room's broadcast channel, when the browser has one. The channel's name carries the room id,
/// so two rooms on one origin never hear each other; `None` leaves both tabs on the poll.
#[cfg(target_arch = "wasm32")]
fn relay_channel(name: &str) -> Option<Rc<web_sys::BroadcastChannel>> {
    match web_sys::BroadcastChannel::new(name) {
        Ok(channel) => Some(Rc::new(channel)),
        Err(error) => {
            eframe::web_sys::console::warn_1(
                &format!("PdfCraft: the room's broadcast channel did not open: {error:?}; the reader polls its journal").into(),
            );
            None
        }
    }
}

/// How often a reader tab also looks for the owner's new journal lines.
#[cfg(target_arch = "wasm32")]
const RELAY_POLL_MS: i32 = 400;

/// How often a tab asks the room's store whether it still owns the room. The lease holds for
/// [`LEASE_MS`](pdfcraft_collab_adapter::LEASE_MS), so a writer's record stays fresh while its tab
/// lives, and a reader finds the room free once the owner's tab has been silent for that long
/// (increment 1.40).
#[cfg(target_arch = "wasm32")]
const LEASE_POLL_MS: i32 = 5_000;

/// Watch the room's write lease (increment 1.40): the writer touches its record, the reader waits for
/// it to stand untouched past the lease. Both ask the store's `claim`, and the answer that differs
/// from the tab's half reopens the page — the tab that took the room comes back as its writer, and a
/// tab that lost it comes back as a reader. The room's state is the store's, so the reload loses no
/// change, only this tab's scrolling and undo history.
#[cfg(target_arch = "wasm32")]
fn watch_lease(store: Rc<crate::store::BrowserStore>, writer: bool) {
    wasm_bindgen_futures::spawn_local(async move {
        loop {
            sleep_ms(LEASE_POLL_MS).await;
            match store.claim().await {
                // The tab's half still matches the store's answer: nothing to do.
                Ok(owns) if owns == writer => {}
                Ok(true) => {
                    eframe::web_sys::console::warn_1(&wasm_bindgen::JsValue::from_str(
                        "PdfCraft: the room's owner tab is gone; this tab takes the room and reopens as its writer",
                    ));
                    reload_page();
                    return;
                }
                Ok(false) => {
                    eframe::web_sys::console::warn_1(&wasm_bindgen::JsValue::from_str(
                        "PdfCraft: another tab holds the room's write lease; this tab reopens as a reader",
                    ));
                    reload_page();
                    return;
                }
                Err(error) => {
                    eframe::web_sys::console::warn_1(&format!("PdfCraft: the room's write lease did not read: {error}").into());
                }
            }
        }
    });
}

/// Start the reader's follow (increments 1.37–1.38). Two paths share one cursor: the room's channel
/// delivers a message per owner's line and the reader applies it at once, and every
/// [`RELAY_POLL_MS`] the reader also reads the journal after the cursor, so a dropped message, a
/// missed compaction or a page that opened late still reaches it. A snapshot ahead of the cursor — a
/// compaction or a commit the reader did not see — is answered by reopening the page: a reader
/// cannot take a new base without replacing the document, and a reload does exactly that.
#[cfg(target_arch = "wasm32")]
fn spawn_relay(
    store: Rc<crate::store::BrowserStore>,
    feed: RelayFeed,
    follow: JournalFollow,
    channel: Option<Rc<web_sys::BroadcastChannel>>,
    wake: craft::host::Wake,
) {
    let follow = Rc::new(RefCell::new(follow));

    // The fast path: the owner's beat is applied on the channel's callback, on the page's own task.
    if let Some(channel) = &channel {
        use wasm_bindgen::JsCast as _;

        let heard = Rc::clone(&follow);
        let heard_feed = feed.clone();
        let heard_wake = wake.clone();
        let on_message = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |event: web_sys::MessageEvent| {
            let Some(message) = event.data().as_string() else { return };
            match heard.borrow_mut().beat(&message) {
                Ok(changes) if !changes.is_empty() => {
                    heard_feed.push_changes(changes);
                    heard_wake.wake();
                }
                Ok(_) => {}
                Err(error) => {
                    // A beat that skips versions means a compaction happened between the lines; the
                    // poll reads the store's snapshot plus tail and rebases the reader in place
                    // (increment 1.43) instead of reloading the page.
                    eframe::web_sys::console::warn_1(
                        &format!("PdfCraft: this reader fell behind the room's beats: {error}; the poll will take the store's base").into(),
                    );
                    heard_wake.wake();
                }
            }
        });
        channel.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        // The callback lives on the channel, which lives with the page; nothing else owns it.
        on_message.forget();
    }

    wasm_bindgen_futures::spawn_local(async move {
        loop {
            sleep_ms(RELAY_POLL_MS).await;
            let state = match store.relay().await {
                Ok(state) => state,
                Err(error) => {
                    eframe::web_sys::console::warn_1(&format!("PdfCraft: the reader's journal did not read: {error}").into());
                    continue;
                }
            };
            if state.snapshot > follow.borrow().version() {
                // The owner compacted past this reader (once or many times): read the latest
                // snapshot plus tail and rebase the reader in place instead of reloading the page.
                match catch_up_from_store(&store, &feed, &follow).await {
                    Ok(()) => {
                        wake.wake();
                        continue;
                    }
                    Err(error) => {
                        eframe::web_sys::console::warn_1(
                            &format!("PdfCraft: this reader could not read the room's compacted store: {error}; reloading").into(),
                        );
                        reload_page();
                        return;
                    }
                }
            }
            let taken = follow.borrow_mut().take(&state.tail);
            match taken {
                Ok(changes) if !changes.is_empty() => {
                    feed.push_changes(changes);
                    wake.wake();
                }
                Ok(_) => {}
                Err(error) => {
                    // A gap here is a compaction the poll did not see through the version marker;
                    // catch up from the store's snapshot plus tail rather than reloading the page.
                    eframe::web_sys::console::warn_1(
                        &format!("PdfCraft: this reader fell behind the room's journal: {error}; catching up from the store").into(),
                    );
                    match catch_up_from_store(&store, &feed, &follow).await {
                        Ok(()) => {
                            wake.wake();
                            continue;
                        }
                        Err(catch_up) => {
                            eframe::web_sys::console::warn_1(
                                &format!("PdfCraft: this reader could not catch up from the room's store: {catch_up}; reloading").into(),
                            );
                            reload_page();
                            return;
                        }
                    }
                }
            }
        }
    });
}

/// A reader that fell past a compaction (increment 1.43): read the store's consistent snapshot and
/// journal tail, rebuild the room on them, and hand the new base to the window through the feed.
/// The cursor moves to the store's version; the browser page itself does not reload.
#[cfg(target_arch = "wasm32")]
async fn catch_up_from_store(store: &crate::store::BrowserStore, feed: &RelayFeed, follow: &Rc<RefCell<JournalFollow>>) -> Result<(), String> {
    let stored = store.load().await?;
    let snapshot = stored.snapshot.ok_or_else(|| "the room's store holds no snapshot".to_owned())?;
    let rebased = Store::from_snapshot_with_tail(&snapshot, &stored.tail).map_err(|error| error.to_string())?;
    let version = rebased.journal_version().map_err(|error| error.to_string())?;
    feed.push_base(rebased);
    follow.borrow_mut().rebase(version);
    Ok(())
}

/// Wait on the page's clock. A browser has no blocking sleep and the shell owns the timer, so this
/// is the one wait the poll uses.
#[cfg(target_arch = "wasm32")]
async fn sleep_ms(ms: i32) {
    let promise = js_sys::Promise::new(&mut |resolve, _reject| {
        if let Some(window) = web_sys::window() {
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
        }
    });
    let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
}

/// Reopen the page: the reader's way to take a base a compaction or a commit wrote past it, and both
/// halves' way to change sides when the room's write lease moves.
#[cfg(target_arch = "wasm32")]
pub(crate) fn reload_page() {
    if let Some(window) = web_sys::window() {
        let _ = window.location().reload();
    }
}

#[cfg(target_arch = "wasm32")]
fn query_param(key: &str) -> Option<String> {
    let search = web_sys::window()?.location().search().ok()?;
    web_sys::UrlSearchParams::new_with_str(&search).ok()?.get(key)
}
