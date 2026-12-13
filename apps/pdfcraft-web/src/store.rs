//! The page room's durable store in the browser (increment 1.35): IndexedDB under one key.
//!
//! The adapter's [`Store`] owns the room's state — the committed base, the journal tail and what
//! the cabinet holds — and can travel as one snapshot ([`Store::snapshot`]); this module is the
//! shell's half: it reads that snapshot back on reload and writes the next one whenever the room
//! hands it over. The browser offers two key-value filesystems; IndexedDB needs no worker and no
//! synchronous access handle, so the page's main thread can use it.
//!
//! One database per room (`pdfcraft-room-<id>`), one object store, one record. A page that reloads
//! finds its room exactly where the last frame left it: the seed and the journal before the first
//! commit, the committed base after it. Where the write fails (a private window with storage
//! refused, a quota) the page keeps working in memory and the next reload starts the room again
//! from `?file=`; the console says why.
//!
//! The values are the adapter's own bytes, never JSON built here: the snapshot format belongs to
//! the adapter, so a change to it does not need a change in this file.

use std::rc::Rc;

use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{IdbDatabase, IdbRequest, IdbTransactionMode};

/// The object store holding the page room's snapshot.
const STORE: &str = "room";
/// The one key the store holds.
const KEY: &str = "snapshot";

/// One room's IndexedDB database. Shared (`Rc`) between the page's load and the sink that writes
/// each snapshot, so the database is opened once per page.
pub struct BrowserStore {
    db: Rc<IdbDatabase>,
}

impl BrowserStore {
    /// Open (and create on first use) the database named for this room.
    pub async fn open(name: &str) -> Result<Self, String> {
        let window = web_sys::window().ok_or("the page has no window")?;
        let factory = window.indexed_db().map_err(describe)?.ok_or("the page has no IndexedDB")?;
        let request = factory.open(name).map_err(describe)?;
        let upgrading = request.clone();
        let upgrade = Closure::once_into_js(move |_event: web_sys::Event| {
            if let Some(db) = upgrading.result().ok().and_then(|value| value.dyn_into::<IdbDatabase>().ok()) {
                // A new database gets the store here; an existing one refuses a second create,
                // which is the only way to tell the two apart without listing names.
                let _ = db.create_object_store(STORE);
            }
        });
        request.set_onupgradeneeded(Some(upgrade.unchecked_ref()));
        let value =
            JsFuture::from(await_request(request.dyn_ref::<IdbRequest>().ok_or("the open request is not an IdbRequest")?)).await.map_err(describe)?;
        let db = value.dyn_into::<IdbDatabase>().map_err(describe)?;
        Ok(Self { db: Rc::new(db) })
    }

    /// The snapshot the last page stored, or `None` on a first open.
    pub async fn load(&self) -> Result<Option<Vec<u8>>, String> {
        let store = self.transaction(IdbTransactionMode::Readonly)?.object_store(STORE).map_err(describe)?;
        let value = JsFuture::from(await_request(&store.get(&JsValue::from_str(KEY)).map_err(describe)?)).await.map_err(describe)?;
        if value.is_undefined() || value.is_null() {
            return Ok(None);
        }
        let buffer = js_sys::Uint8Array::new(&value);
        Ok(Some(buffer.to_vec()))
    }

    /// Write the room's next snapshot. The page does not wait for it: the store is a cache of the
    /// room's state, and a write the browser refuses costs the next reload, not the edit.
    pub fn save(&self, snapshot: &[u8]) {
        let written = self.transaction(IdbTransactionMode::Readwrite).and_then(|transaction| {
            let store = transaction.object_store(STORE).map_err(describe)?;
            let bytes = js_sys::Uint8Array::from(snapshot);
            store.put_with_key(&bytes, &JsValue::from_str(KEY)).map_err(describe)?;
            Ok(())
        });
        if let Err(error) = written {
            eframe::web_sys::console::warn_1(&format!("PdfCraft: the room's browser store did not take the snapshot: {error}").into());
        }
    }

    fn transaction(&self, mode: IdbTransactionMode) -> Result<web_sys::IdbTransaction, String> {
        self.db.transaction_with_str_and_mode(STORE, mode).map_err(describe)
    }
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
