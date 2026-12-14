//! The page room's durable store in the browser (increments 1.35–1.36): IndexedDB under one
//! database per room.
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
//! The owner record is the tab lease: a readwrite transaction on `meta` both reads and conditionally
//! writes it, so two tabs opening the same `?page-room=` cannot both claim it — IndexedDB
//! serialises readwrite transactions on the same store. A tab that does not own the database opens
//! the same state as a reader (the shell's `PageReplica::reader`): it never appends, never writes
//! the snapshot, and cannot overwrite the owner's. A lease older than [`LEASE_MS`] is taken over,
//! which is what a tab that closed without releasing leaves behind.
//!
//! Where the write fails (a private window with storage refused, a quota) the page keeps working
//! in memory and the next reload starts the room again from `?file=`; the console says why. The
//! values are the adapter's own bytes, never JSON built here.

use std::rc::Rc;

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
/// How long a writer's lease holds after its last write. A closed tab stops writing, and the next
/// tab may take over after this; a writer touches the lease on every snapshot and every append.
const LEASE_MS: f64 = 15_000.0;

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
    /// This tab's lease token: millisecond time plus randomness, unique enough for one database.
    token: String,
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
        let token = format!("{:.0}-{:.0}", js_sys::Date::now(), js_sys::Math::random() * 1e12);
        Ok(Self { db: Rc::new(db), token })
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

    /// Try to become the room's writer. One readwrite transaction reads the lease and, when it is
    /// absent or stale, writes this tab's: no other tab can interleave between the two, because
    /// IndexedDB serialises readwrite transactions with the same scope. Answers whether this tab
    /// owns the room.
    pub async fn claim(&self) -> Result<bool, String> {
        let transaction = self.transaction(&[META], IdbTransactionMode::Readwrite)?;
        let store = transaction.object_store(META).map_err(describe)?;
        let request = store.get(&JsValue::from_str(OWNER)).map_err(describe)?;
        let promise = claim_lease(request, store, self.token.clone(), js_sys::Date::now());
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
            room.put_with_key(&js_sys::Uint8Array::from(snapshot), &JsValue::from_str(SNAPSHOT)).map_err(describe)?;
            journal.clear().map_err(describe)?;
            meta.put_with_key(&JsValue::from_f64(version as f64), &JsValue::from_str(VERSION_KEY)).map_err(describe)?;
            write_lease(&meta, &self.token)?;
            Ok(())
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
    /// same line replaces it instead of duplicating it. The lease moves with it.
    pub fn append(&self, version: u64, record: &[u8]) {
        let written = self.transaction(&[JOURNAL, META], IdbTransactionMode::Readwrite).and_then(|transaction| {
            let journal = transaction.object_store(JOURNAL).map_err(describe)?;
            let meta = transaction.object_store(META).map_err(describe)?;
            let key = JsValue::from_f64(version as f64);
            journal.put_with_key(&js_sys::Uint8Array::from(record), &key).map_err(describe)?;
            write_lease(&meta, &self.token)?;
            Ok(())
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

/// The lease this tab writes: `<token>:<milliseconds>`. A plain string, not an object, so reading
/// it needs no reflection in the transaction's success handler.
fn lease_of(token: &str, now: f64) -> String {
    format!("{token}:{now:.0}")
}

/// The milliseconds a lease string names, when it is one.
fn lease_time(lease: &str) -> Option<f64> {
    lease.rsplit_once(':').and_then(|(_, time)| time.parse().ok())
}

/// Write this tab's lease into the `meta` store, inside a transaction the caller already opened.
fn write_lease(meta: &IdbObjectStore, token: &str) -> Result<(), String> {
    let lease = lease_of(token, js_sys::Date::now());
    meta.put_with_key(&JsValue::from_str(&lease), &JsValue::from_str(OWNER)).map(|_| ()).map_err(describe)
}

/// The claim as one readwrite transaction: read the lease and, in the same success handler, write
/// ours when it is free. The write is issued synchronously inside the handler, so the transaction
/// is still active and no other tab's transaction can run between the read and the write.
fn claim_lease(request: IdbRequest, store: IdbObjectStore, token: String, now: f64) -> js_sys::Promise {
    js_sys::Promise::new(&mut move |resolve, reject| {
        let succeeded = request.clone();
        let store = store.clone();
        let token = token.clone();
        let ok = resolve.clone();
        let refused = reject.clone();
        let on_success = Closure::once_into_js(move |_event: web_sys::Event| {
            let held = succeeded.result().ok().and_then(|value| value.as_string()).and_then(|text| lease_time(&text));
            let free = held.is_none_or(|time| now - time > LEASE_MS);
            if !free {
                let _ = ok.call1(&JsValue::NULL, &JsValue::FALSE);
                return;
            }
            match store.put_with_key(&JsValue::from_str(&lease_of(&token, now)), &JsValue::from_str(OWNER)) {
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
