//! The page room's durable store in the browser (increments 1.35–1.36, lease in 1.36 and 1.40):
//! IndexedDB under one database per room.
//!
//! The adapter's [`Store`](pdfcraft_collab_adapter::Store) owns the room's state — the committed
//! base, the journal tail and what the cabinet holds. Increment 1.35 wrote the whole state as one
//! snapshot on every changed frame; a big PDF's base is megabytes, so increment 1.36 keeps the
//! snapshot and appends the journal records after it as small values of their own:
//!
//! ```text
//! pdfcraft-room-<id>/
//!   room     "snapshot" → the adapter's portable snapshot at some version
//!   journal  <version>  → one JournalRecord line, exactly as `Store::journal_wire_after` writes it
//!   meta     "owner"    → "<token>:<milliseconds>" of the tab that may write the room
//!   meta     "version"  → the version the stored snapshot stands at
//! ```
//!
//! The adapter decides when the snapshot is due ([`RoomPersistence`]); this module only writes
//! what it is handed: `store` replaces the snapshot and drops the lines it now contains, `append`
//! adds one line. A reload reads the snapshot and the lines, and the room opens from
//! `Store::from_snapshot_with_tail`. The `version` marker is the cheap cursor a reader tab checks
//! before it reads the lines: a snapshot ahead of it means the owner compacted past it.
//!
//! The owner record is the tab lease ([`Lease`]): a readwrite transaction on `meta` both reads and
//! conditionally writes it, so two tabs opening the same `?page-room=` cannot both claim it —
//! IndexedDB serialises readwrite transactions on the same store. A tab that does not own the
//! database opens the same state as a reader (the shell's `PageReplica::reader`): it never appends,
//! never writes the snapshot, and cannot overwrite the owner's. A lease older than
//! [`LEASE_MS`](pdfcraft_collab_adapter::LEASE_MS) is free, which is what a tab that closed without
//! releasing leaves behind.
//!
//! Increment 1.40 makes the record a claim both halves keep asking about. The owner tab touches it
//! every few seconds and only writes while the record is still its own, so a tab that was suspended
//! and lost the room cannot write beside the tab that took it; a reader tab asks on its poll and
//! takes the room when the owner's tab has gone. The tab's token lives in its session storage, so a
//! reload of the owner is still the owner — without that, every reload would make the tab a reader
//! for one lease period.
//!
//! Increment 1.43 tells a duplicated tab from a reload: a duplicated tab copies the session storage
//! and with it the token, so the record alone looks like the owner's own. On open a tab that found
//! a stored token probes the room's lease channel; a live tab answering with that token means this
//! is a duplicate, which rotates to a fresh token (`Opening::Rotate`), stores it and is honestly
//! refused the held room as a reader. A reload finds no live twin and keeps its token and the room.
//!
//! Where the write fails (a private window with storage refused, a quota) the page keeps working
//! in memory and the next reload starts the room again from `?file=`; the console says why. The
//! values are the adapter's own bytes, never JSON built here.

use std::cell::Cell;
use std::rc::Rc;

use pdfcraft_collab_adapter::{Lease, Opening};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{IdbDatabase, IdbObjectStore, IdbRequest, IdbTransaction, IdbTransactionMode};

/// The object store holding the page room's snapshot.
const ROOM: &str = "room";
/// The one key the snapshot store holds.
const SNAPSHOT: &str = "snapshot";
/// The object store holding the journal lines after that snapshot, keyed by their version.
const JOURNAL: &str = "journal";
/// The object store holding the write lease.
const META: &str = "meta";
/// The one key the lease store holds.
const OWNER: &str = "owner";
/// The key the stored snapshot's version is kept under, for a reader tab's cursor.
const VERSION_KEY: &str = "version";
/// The second schema: `journal` and `meta` join the 1.35 `room` store.
const VERSION: u32 = 2;

/// What the room's browser store held: the last snapshot and the journal lines after it.
pub struct Stored {
    pub snapshot: Option<Vec<u8>>,
    pub tail: Vec<Vec<u8>>,
}

/// What a reader tab reads from the store on each poll: the version the snapshot stands at and the
/// journal lines after it. A snapshot ahead of the reader's cursor means it missed a compaction.
pub struct Relayed {
    pub snapshot: u64,
    pub tail: Vec<Vec<u8>>,
}

/// One room's IndexedDB database. Shared (`Rc`) between the page's load and the sink that writes
/// each change, so the database is opened once per page.
pub struct BrowserStore {
    db: Rc<IdbDatabase>,
    /// This tab's claim on the room: the token every record it writes carries. It survives a reload
    /// (the tab's session storage holds it), so the owner that reloads is still the owner.
    lease: Lease,
    /// The room's lease channel: it answers a duplicated tab's token probe and stays alive with the
    /// store (increment 1.43).
    _lease_channel: Option<Rc<web_sys::BroadcastChannel>>,
}

impl BrowserStore {
    /// Open (and create or upgrade on first use) the database named for this room.
    pub async fn open(name: &str) -> Result<Self, String> {
        let window = web_sys::window().ok_or("the page has no window")?;
        let factory = window.indexed_db().map_err(describe)?.ok_or("the page has no IndexedDB")?;
        let request = factory.open_with_u32(name, VERSION).map_err(describe)?;
        let upgrading = request.clone();
        let upgrade = Closure::once_into_js(move |_event: web_sys::Event| {
            if let Some(db) = upgrading.result().ok().and_then(|value| value.dyn_into::<IdbDatabase>().ok()) {
                // A new database gets all three stores, an upgraded one only the two it lacks; a
                // store that exists refuses a second create, which is how the two are told apart
                // without listing names.
                for store in [ROOM, JOURNAL, META] {
                    let _ = db.create_object_store(store);
                }
            }
        });
        request.set_onupgradeneeded(Some(upgrade.unchecked_ref()));
        let value =
            JsFuture::from(await_request(request.dyn_ref::<IdbRequest>().ok_or("the open request is not an IdbRequest")?)).await.map_err(describe)?;
        let db = value.dyn_into::<IdbDatabase>().map_err(describe)?;
        let (lease, lease_channel) = tab_lease(name).await;
        Ok(Self { db: Rc::new(db), lease, _lease_channel: lease_channel })
    }

    /// The snapshot and the journal lines after it, as the last writer left them. Both requests are
    /// issued in one readonly transaction before either is awaited, so a concurrent writer cannot
    /// hand back a snapshot and a tail that disagree.
    pub async fn load(&self) -> Result<Stored, String> {
        let transaction = self.transaction(&[ROOM, JOURNAL], IdbTransactionMode::Readonly)?;
        let room = transaction.object_store(ROOM).map_err(describe)?;
        let journal = transaction.object_store(JOURNAL).map_err(describe)?;
        let snapshot = room.get(&JsValue::from_str(SNAPSHOT)).map_err(describe)?;
        let tail = journal.get_all().map_err(describe)?;
        let snapshot = JsFuture::from(await_request(&snapshot)).await.map_err(describe)?;
        let tail = JsFuture::from(await_request(&tail)).await.map_err(describe)?;
        let snapshot = if snapshot.is_undefined() || snapshot.is_null() { None } else { Some(js_sys::Uint8Array::new(&snapshot).to_vec()) };
        let tail = js_sys::Array::from(&tail).iter().map(|value| js_sys::Uint8Array::new(&value).to_vec()).collect();
        Ok(Stored { snapshot, tail })
    }

    /// Try to become the room's writer, or stay it. One readwrite transaction reads the lease and,
    /// when it is free — absent, older than the lease, or this tab's own — writes this tab's: no
    /// other tab can interleave between the two, because IndexedDB serialises readwrite transactions
    /// with the same scope. Answers whether this tab owns the room.
    ///
    /// The writer's tab calls this as a heartbeat; a reader's poll calls it to find out whether the
    /// writer's tab has gone (increment 1.40). The answer is the same question both halves ask.
    pub async fn claim(&self) -> Result<bool, String> {
        let transaction = self.transaction(&[META], IdbTransactionMode::Readwrite)?;
        let store = transaction.object_store(META).map_err(describe)?;
        let request = store.get(&JsValue::from_str(OWNER)).map_err(describe)?;
        let promise = claim_lease(request, store, self.lease.clone(), js_sys::Date::now());
        let value = JsFuture::from(promise).await.map_err(describe)?;
        Ok(value.as_bool().unwrap_or(false))
    }

    /// Write the room's next snapshot and drop the journal lines it now contains. The page does
    /// not wait for it: the store is a cache of the room's state, and a write the browser refuses
    /// costs the next reload, not the edit. `version` is the state the snapshot holds; a reader
    /// tab checks it before it reads lines, so a compaction past its cursor is noticed.
    pub fn save_snapshot(&self, version: u64, snapshot: &[u8]) {
        let written = self.transaction(&[ROOM, JOURNAL, META], IdbTransactionMode::Readwrite).and_then(|transaction| {
            let room = transaction.object_store(ROOM).map_err(describe)?;
            let journal = transaction.object_store(JOURNAL).map_err(describe)?;
            let meta = transaction.object_store(META).map_err(describe)?;
            let held = meta.get(&JsValue::from_str(OWNER)).map_err(describe)?;
            let bytes = js_sys::Uint8Array::from(snapshot);
            write_while_owned(held, meta, self.lease.clone(), move |lease, now, meta| {
                room.put_with_key(&bytes, &JsValue::from_str(SNAPSHOT)).map_err(describe)?;
                journal.clear().map_err(describe)?;
                meta.put_with_key(&JsValue::from_f64(version as f64), &JsValue::from_str(VERSION_KEY)).map_err(describe)?;
                keep_lease(meta, lease, now)
            })
        });
        if let Err(error) = written {
            eframe::web_sys::console::warn_1(&format!("PdfCraft: the room's browser store did not take the snapshot: {error}").into());
        }
    }

    /// The snapshot's version and the journal lines after it, in one readonly transaction, for a
    /// reader tab's poll. Only the small values are read: the snapshot's base never travels just to
    /// learn its version.
    pub async fn relay(&self) -> Result<Relayed, String> {
        let transaction = self.transaction(&[META, JOURNAL], IdbTransactionMode::Readonly)?;
        let meta = transaction.object_store(META).map_err(describe)?;
        let journal = transaction.object_store(JOURNAL).map_err(describe)?;
        let version = meta.get(&JsValue::from_str(VERSION_KEY)).map_err(describe)?;
        let tail = journal.get_all().map_err(describe)?;
        let version = JsFuture::from(await_request(&version)).await.map_err(describe)?;
        let tail = JsFuture::from(await_request(&tail)).await.map_err(describe)?;
        let snapshot = version.as_f64().map_or(0, |value| value.max(0.0) as u64);
        let tail = js_sys::Array::from(&tail).iter().map(|value| js_sys::Uint8Array::new(&value).to_vec()).collect();
        Ok(Relayed { snapshot, tail })
    }

    /// Append one journal line after the snapshot, keyed by its version so a repeated write of the
    /// same line replaces it instead of duplicating it. The lease moves with it, and only while this
    /// tab still holds it.
    pub fn append(&self, version: u64, record: &[u8]) {
        let written = self.transaction(&[JOURNAL, META], IdbTransactionMode::Readwrite).and_then(|transaction| {
            let journal = transaction.object_store(JOURNAL).map_err(describe)?;
            let meta = transaction.object_store(META).map_err(describe)?;
            let held = meta.get(&JsValue::from_str(OWNER)).map_err(describe)?;
            let bytes = js_sys::Uint8Array::from(record);
            write_while_owned(held, meta, self.lease.clone(), move |lease, now, meta| {
                journal.put_with_key(&bytes, &JsValue::from_f64(version as f64)).map_err(describe)?;
                keep_lease(meta, lease, now)
            })
        });
        if let Err(error) = written {
            eframe::web_sys::console::warn_1(&format!("PdfCraft: the room's browser store did not take the journal line: {error}").into());
        }
    }

    fn transaction(&self, names: &[&str], mode: IdbTransactionMode) -> Result<IdbTransaction, String> {
        let list = js_sys::Array::new();
        for name in names {
            list.push(&JsValue::from_str(name));
        }
        self.db.transaction_with_str_sequence_and_mode(list.as_ref(), mode).map_err(describe)
    }
}

/// This tab's token for the room's lease (increments 1.40 and 1.43): random on the tab's first visit
/// to the room, then kept in the tab's session storage, so a reload of the owner still finds its own
/// record. A duplicated tab copies the session storage, so a stored token is probed on the room's
/// lease channel: a live tab answering it means this is a duplicate, which rotates to a fresh token
/// and is refused the held room instead of sharing the owner's lease. Session storage is per tab and
/// nothing sends it anywhere. A browser that refuses it (a private window) hands out a token per
/// page load and a reloaded owner waits one lease period for the room back, which the reader's poll
/// then does.
async fn tab_lease(database: &str) -> (Lease, Option<Rc<web_sys::BroadcastChannel>>) {
    let channel = web_sys::BroadcastChannel::new(&format!("{database}-lease")).ok().map(Rc::new);
    let lease = match session_token(database) {
        Some(existing) => {
            let candidate = Lease::new(existing);
            let twin = match &channel {
                Some(channel) => probe_token(channel, candidate.token()).await,
                None => false,
            };
            match candidate.opening(twin) {
                Opening::Keep => candidate,
                Opening::Rotate => {
                    let fresh = new_token();
                    store_session_token(database, &fresh);
                    eframe::web_sys::console::warn_1(&JsValue::from_str(
                        "PdfCraft: this tab was duplicated with the room's session token; taking a fresh token and leaving the room to its owner",
                    ));
                    candidate.renew(fresh)
                }
            }
        }
        None => {
            let fresh = new_token();
            store_session_token(database, &fresh);
            Lease::new(fresh)
        }
    };
    if let Some(channel) = &channel {
        answer_token_probes(channel, lease.token());
    }
    (lease, channel)
}

fn new_token() -> String {
    format!("{:.0}-{:.0}", js_sys::Date::now(), js_sys::Math::random() * 1e12)
}

fn session_token(database: &str) -> Option<String> {
    let key = format!("{database}-token");
    let storage = web_sys::window().and_then(|window| window.session_storage().ok().flatten())?;
    storage.get_item(&key).ok().flatten().filter(|token| !token.is_empty())
}

fn store_session_token(database: &str, token: &str) {
    let key = format!("{database}-token");
    if let Some(storage) = web_sys::window().and_then(|window| window.session_storage().ok().flatten()) {
        let _ = storage.set_item(&key, token);
    }
}

/// Answer a duplicated tab's probe on the room's lease channel (increment 1.43): a live page with
/// this token says so, and the new page rotates its token instead of sharing the lease.
fn answer_token_probes(channel: &Rc<web_sys::BroadcastChannel>, token: &str) {
    let probe = format!("probe:{token}");
    let reply = format!("here:{token}");
    let reply_channel = Rc::clone(channel);
    let handler = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |event: web_sys::MessageEvent| {
        if event.data().as_string().as_deref() == Some(probe.as_str()) {
            let _ = reply_channel.post_message(&JsValue::from_str(&reply));
        }
    });
    channel.set_onmessage(Some(handler.as_ref().unchecked_ref()));
    handler.forget();
}

/// Whether another live page answers to `token` within a short window. The original tab answers on
/// the same channel; a reload has no other page and hears nothing.
async fn probe_token(channel: &Rc<web_sys::BroadcastChannel>, token: &str) -> bool {
    let expect = format!("here:{token}");
    let heard = Rc::new(Cell::new(false));
    let heard_in = Rc::clone(&heard);
    let handler = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |event: web_sys::MessageEvent| {
        if event.data().as_string().as_deref() == Some(expect.as_str()) {
            heard_in.set(true);
        }
    });
    channel.set_onmessage(Some(handler.as_ref().unchecked_ref()));
    let _ = channel.post_message(&JsValue::from_str(&format!("probe:{token}")));
    for _ in 0..15 {
        if heard.get() {
            break;
        }
        sleep_ms(20).await;
    }
    channel.set_onmessage(None);
    drop(handler);
    heard.get()
}

/// Wait on a timer; the probe's reply arrives on the page's task queue, so the wait yields to it.
async fn sleep_ms(ms: i32) {
    let promise = js_sys::Promise::new(&mut |resolve, _reject| {
        if let Some(window) = web_sys::window() {
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
        }
    });
    let _ = JsFuture::from(promise).await;
}

/// Write the record a change needs into the room's lease, inside a transaction the caller opened.
fn keep_lease(meta: &IdbObjectStore, lease: &Lease, now: f64) -> Result<(), String> {
    meta.put_with_key(&JsValue::from_str(&lease.record(now)), &JsValue::from_str(OWNER)).map(|_| ()).map_err(describe)
}

/// Run a planned write only while this tab still holds the room, in the transaction that read the
/// owner record. A record another live tab wrote — this tab was suspended, or a reader took the room
/// while it was idle — writes nothing and reloads the page into a reader: the store never has two
/// writers, and the state goes on from the tab that owns it.
fn write_while_owned(
    held: IdbRequest,
    meta: IdbObjectStore,
    lease: Lease,
    write: impl FnOnce(&Lease, f64, &IdbObjectStore) -> Result<(), String> + 'static,
) -> Result<(), String> {
    let now = js_sys::Date::now();
    let mut write = Some(write);
    let reading = held.clone();
    let on_success = Closure::once_into_js(move |_event: web_sys::Event| {
        let Some(write) = write.take() else { return };
        let stored = reading.result().ok().and_then(|value| value.as_string());
        if !lease.free(stored.as_deref(), now) {
            eframe::web_sys::console::warn_1(&JsValue::from_str(
                "PdfCraft: another tab holds the room's write lease; this tab writes nothing and reopens as a reader",
            ));
            reload_as_reader();
            return;
        }
        if let Err(error) = write(&lease, now, &meta) {
            eframe::web_sys::console::warn_1(&format!("PdfCraft: the room's browser store refused the write: {error}").into());
        }
    });
    held.set_onsuccess(Some(on_success.unchecked_ref()));
    let failed = held.clone();
    let on_error = Closure::once_into_js(move |_event: web_sys::Event| {
        let error = failed
            .error()
            .ok()
            .flatten()
            .map(|error| JsValue::from_str(&error.message()))
            .unwrap_or_else(|| JsValue::from_str("the browser store refused the lease request"));
        eframe::web_sys::console::warn_1(&format!("PdfCraft: the room's write did not read the lease: {error:?}").into());
    });
    held.set_onerror(Some(on_error.unchecked_ref()));
    Ok(())
}

/// Reopen this page: the tab that lost the room's lease becomes a reader on the same store, and the
/// reader that took the lease becomes the room's writer. The room's state is the store's, so the
/// reload loses no change — only the tab's scrolling and undo history.
fn reload_as_reader() {
    crate::page_room::reload_page();
}

/// The claim as one readwrite transaction: read the lease and, in the same success handler, write
/// ours when it is free. The write is issued synchronously inside the handler, so the transaction
/// is still active and no other tab's transaction can run between the read and the write.
fn claim_lease(request: IdbRequest, store: IdbObjectStore, lease: Lease, now: f64) -> js_sys::Promise {
    js_sys::Promise::new(&mut move |resolve, reject| {
        let succeeded = request.clone();
        let store = store.clone();
        let lease = lease.clone();
        let ok = resolve.clone();
        let refused = reject.clone();
        let on_success = Closure::once_into_js(move |_event: web_sys::Event| {
            let held = succeeded.result().ok().and_then(|value| value.as_string());
            let Some(record) = lease.claim(held.as_deref(), now) else {
                let _ = ok.call1(&JsValue::NULL, &JsValue::FALSE);
                return;
            };
            match store.put_with_key(&JsValue::from_str(&record), &JsValue::from_str(OWNER)) {
                Ok(put) => {
                    let taken = ok.clone();
                    let on_taken = Closure::once_into_js(move |_event: web_sys::Event| {
                        let _ = taken.call1(&JsValue::NULL, &JsValue::TRUE);
                    });
                    put.set_onsuccess(Some(on_taken.unchecked_ref()));
                }
                // A store that refused the lease makes this tab a reader: safer than two writers.
                Err(_) => {
                    let _ = ok.call1(&JsValue::NULL, &JsValue::FALSE);
                }
            }
        });
        request.set_onsuccess(Some(on_success.unchecked_ref()));
        let failed = request.clone();
        let broken = refused.clone();
        let on_error = Closure::once_into_js(move |_event: web_sys::Event| {
            let error = failed
                .error()
                .ok()
                .flatten()
                .map(|error| JsValue::from_str(&error.message()))
                .unwrap_or_else(|| JsValue::from_str("the browser store refused the lease request"));
            let _ = broken.call1(&JsValue::NULL, &error);
        });
        request.set_onerror(Some(on_error.unchecked_ref()));
    })
}

/// A request's answer as a promise: `onsuccess` resolves with `result`, `onerror` rejects with the
/// browser's error. The handlers live in the DOM node, so the values are `once_into_js` and not
/// kept by this frame.
fn await_request(request: &IdbRequest) -> js_sys::Promise {
    let request = request.clone();
    js_sys::Promise::new(&mut move |resolve, reject| {
        let succeeded = request.clone();
        let ok = resolve.clone();
        let refused = reject.clone();
        let on_success = Closure::once_into_js(move |_event: web_sys::Event| match succeeded.result() {
            Ok(value) => {
                let _ = ok.call1(&JsValue::NULL, &value);
            }
            Err(error) => {
                let _ = refused.call1(&JsValue::NULL, &error);
            }
        });
        request.set_onsuccess(Some(on_success.unchecked_ref()));
        let failed = request.clone();
        let broken = reject.clone();
        let on_error = Closure::once_into_js(move |_event: web_sys::Event| {
            let error = failed
                .error()
                .ok()
                .flatten()
                .map(|error| JsValue::from_str(&error.message()))
                .unwrap_or_else(|| JsValue::from_str("the browser store refused the request"));
            let _ = broken.call1(&JsValue::NULL, &error);
        });
        request.set_onerror(Some(on_error.unchecked_ref()));
    })
}

/// A JS value's text, for the console and the page's notice.
fn describe(value: JsValue) -> String {
    value
        .as_string()
        .or_else(|| js_sys::Reflect::get(&value, &JsValue::from_str("message")).ok().and_then(|message| message.as_string()))
        .unwrap_or_else(|| "a browser storage error".to_owned())
}
