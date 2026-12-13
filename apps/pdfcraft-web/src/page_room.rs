//! The page's own room, kept in the browser (increment 1.35): a page without a desktop host holds
//! the room's replica itself and persists it where the browser keeps files.
//!
//! The adapter already carries the pieces: `BridgeRoom` is one document's room over the page
//! bridge, `PageReplica` is the window's edit path over it, and `Store` owns the base and the
//! journal. What the page adds is durability — the page's claim to a room that outlives a reload.
//! IndexedDB keeps one snapshot (the adapter's portable form) and this module is the seam:
//!
//! - a first open (`?page-room=<id>` with `?file=<url>`) seeds the room from the fetched document;
//! - every frame that changed the room hands the sink the next snapshot, which `store` writes;
//! - a reload reads the snapshot back, opens the room from it with no seed, and the join answer
//!   continues the same version and journal;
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
use pdfcraft_collab_adapter::{AdapterError, BridgeRoom, PageReplica, RoomLoop, Seed, SnapshotSink, Store};

#[cfg(target_arch = "wasm32")]
use std::rc::Rc;

/// One page's room as the shell hands it to the window: the replica the app drives, the document
/// it holds (the room's base plus journal), and the name both carry.
pub struct PageRoom {
    pub replica: PageReplica<Box<dyn Cabinet>>,
    pub bytes: Vec<u8>,
    pub name: String,
}

/// Build the page's room from the state its shell kept and the cabinet that takes its commits.
/// This is the whole assembly with no browser API in it: the caller supplies the store (restored
/// from a snapshot or fresh), the seed a new room starts from, and the sink each snapshot goes to.
pub fn open(
    cabinet: Box<dyn Cabinet>,
    name: &str,
    store: Store,
    seed: Option<Seed>,
    actor: &str,
    sink: Box<dyn SnapshotSink>,
) -> Result<PageRoom, AdapterError> {
    let room = RoomLoop::open_with(cabinet, name, store, seed)?;
    let mut bridge = BridgeRoom::new(room);
    // The window opens the document the room stands at, journal tail included; `PageReplica`
    // reads the same bytes, so the window's copy and the room's start together.
    let bytes = bridge.base_bytes()?;
    bridge.set_snapshot_sink(sink);
    let replica = PageReplica::new(bridge, name, actor)?;
    Ok(PageRoom { replica, bytes, name: name.to_owned() })
}

/// A page room whose cabinet is missing: the room edits and persists, and a Save is refused with
/// the reason instead of silently downloading what the document's owner expects committed.
struct NoCabinet;

impl Cabinet for NoCabinet {
    fn commit(&mut self, _request: &CommitRequest) -> Result<Committed, CabinetError> {
        Err(CabinetError::Unavailable("this page's room has no cabinet; open it with ?cabinet=".to_owned()))
    }
}

/// Whether this page was opened with `?page-room=`; the shell checks before it awaits anything.
#[cfg(target_arch = "wasm32")]
pub fn requested() -> bool {
    query_param("page-room").is_some_and(|room| !room.trim().is_empty())
}

/// Load (or seed) the room from the browser store and hand it to the window. `None` when the page
/// did not ask for one or the store cannot be read; a page that cannot seed a fresh room says why
/// in the console and stays the single-user editor.
#[cfg(target_arch = "wasm32")]
pub async fn open_from_window(wake: craft::host::Wake) -> Option<PageRoom> {
    let id = query_param("page-room").filter(|room| !room.trim().is_empty())?;
    let name = query_param("name").filter(|name| !name.trim().is_empty()).unwrap_or_else(|| format!("{id}.pdf"));
    let actor = query_param("author").filter(|author| !author.trim().is_empty()).unwrap_or_else(|| "page".to_owned());
    let cabinet = crate::cabinet::from_window(wake);

    let browser = match crate::store::BrowserStore::open(&format!("pdfcraft-room-{id}")).await {
        Ok(store) => Rc::new(store),
        Err(error) => {
            eframe::web_sys::console::warn_1(&format!("PdfCraft: the room's browser store did not open: {error}").into());
            return None;
        }
    };
    let snapshot = browser.load().await.unwrap_or_else(|error| {
        eframe::web_sys::console::warn_1(&format!("PdfCraft: the room's browser store did not read: {error}").into());
        None
    });
    let store = match snapshot {
        Some(bytes) => match Store::from_snapshot(&bytes) {
            Ok(store) => store,
            Err(error) => {
                // A snapshot this build cannot read is not a room: start again from `?file=` and
                // overwrite the value with the next frame's state.
                eframe::web_sys::console::warn_1(&format!("PdfCraft: the stored room was not readable: {error}").into());
                Store::in_memory()
            }
        },
        None => Store::in_memory(),
    };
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
    let cabinet: Box<dyn Cabinet> = cabinet.map_or_else(|| Box::new(NoCabinet) as Box<dyn Cabinet>, |cabinet| cabinet.cabinet);
    let sink: Box<dyn SnapshotSink> = {
        let browser = Rc::clone(&browser);
        Box::new(move |snapshot: &[u8]| browser.save(snapshot))
    };
    match open(cabinet, &file, store, seed, &actor, sink) {
        Ok(room) => Some(PageRoom { name, ..room }),
        Err(error) => {
            eframe::web_sys::console::error_1(&format!("PdfCraft: the page's room did not open: {error}").into());
            None
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn query_param(key: &str) -> Option<String> {
    let search = web_sys::window()?.location().search().ok()?;
    web_sys::UrlSearchParams::new_with_str(&search).ok()?.get(key)
}
