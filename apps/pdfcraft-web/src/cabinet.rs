//! The cabinet's commit over the browser's `fetch` (increment 1.34): the page's half of
//! `craft-cloud`.
//!
//! A desktop shell publishes a room's base with [`HttpCabinet`], which answers inside the call
//! because it owns a socket. A page has no socket and no blocking call: `fetch` resolves on a
//! later microtask. The adapter's [`CommitSink`]/[`SinkCabinet`] split the commit in two for
//! exactly that — the room hands one [`CommitRequest`] to the sink and reads the answer on a later
//! retry — and this module is the sink: it starts the browser's `fetch`, and the answer lands in
//! the queue the room's next publication reads.
//!
//! The contract is the one the desktop carries, byte for byte: `POST` of
//! [`CommitRequest::callback`] (`{fileId, bytes(base64), sha256, version, expectedVersion}`), the
//! cabinet's ticket in `Authorization: Bearer …`, `200`/`201` as `committed {version, etag}`, a
//! stale etag as `409` with the copy the cabinet holds, and `403` for a ticket that may not commit
//! (a viewer). The version and etag the next commit replaces stay in
//! [`CabinetLink`](pdfcraft_collab_adapter::CabinetLink): the `409` is what the interface shows as
//! the save conflict, and a lost answer is the same `fileId:version:sha256` again.
//!
//! Shell parameters: `?cabinet=<url>` names the endpoint, `#ticket=<jwt>` the cabinet's ticket (a
//! fragment, so no request line and no server log carries it), `?file-id=<id>` the cabinet's file
//! id (the open document's name by default), and `?version=<n>` with `#etag=<etag>` the copy the
//! first commit replaces when the page reopens a file the cabinet already holds. A page without
//! `?cabinet=` attaches no cabinet, so the single-user editor is unchanged.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use pdfcraft_collab_adapter::commit::{Cabinet, CabinetError, CommitRequest, Committed};
use pdfcraft_collab_adapter::sink::{CommitSink, Resolved, SinkCabinet};
use serde_json::Value;

/// The answers the shell produced and the room has not read yet, shared between the `fetch` task
/// and the [`SinkCabinet`] the window attached.
#[derive(Default)]
pub struct Queue {
    started: VecDeque<CommitRequest>,
    answers: VecDeque<Resolved>,
}

impl Queue {
    /// The requests started so far, oldest first. The shell starts one at a time, and a test keeps
    /// the far end of the queue to answer them.
    #[cfg(test)]
    pub fn started(&self) -> impl Iterator<Item = &CommitRequest> {
        self.started.iter()
    }

    /// Answer one request, as the shell's `fetch` does when it resolves.
    pub fn resolve(&mut self, request: CommitRequest, answer: Result<Committed, CabinetError>) {
        self.answers.push_back(Resolved { request, answer });
    }
}

/// The page's transport: it starts a `fetch` for each request and queues the answer for the room.
/// The URL and the ticket are read by the browser build's fetch; a native test drives the queue.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub struct FetchCabinet {
    shared: Rc<RefCell<Queue>>,
    url: String,
    token: Option<String>,
    #[cfg(target_arch = "wasm32")]
    wake: Option<craft::host::Wake>,
}

impl FetchCabinet {
    /// A transport to `url`, with the cabinet's ticket when the endpoint asks for one. The returned
    /// queue is the shell's far end: a `fetch` task (or a test) resolves requests through it.
    pub fn new(url: impl Into<String>, token: Option<String>) -> (Self, Rc<RefCell<Queue>>) {
        let shared = Rc::new(RefCell::new(Queue::default()));
        (
            Self {
                shared: Rc::clone(&shared),
                url: url.into(),
                token,
                #[cfg(target_arch = "wasm32")]
                wake: None,
            },
            shared,
        )
    }

    /// Wake the window when an answer arrives, so a Save the cabinet answered does not wait for
    /// the next input event to be read.
    #[cfg(target_arch = "wasm32")]
    pub fn waking(mut self, wake: craft::host::Wake) -> Self {
        self.wake = Some(wake);
        self
    }
}

impl CommitSink for FetchCabinet {
    fn send(&mut self, request: CommitRequest) {
        self.shared.borrow_mut().started.push_back(request.clone());
        #[cfg(target_arch = "wasm32")]
        web::start(self.url.clone(), self.token.clone(), Rc::clone(&self.shared), self.wake.clone(), request);
    }

    fn take(&mut self) -> Vec<Resolved> {
        let mut shared = self.shared.borrow_mut();
        let answers = std::mem::take(&mut shared.answers);
        answers.into_iter().collect()
    }
}

/// What the page shell attaches under `?cabinet=`: the room's half of the browser's `fetch`, the
/// cabinet's file id, and the copy a rejoin replaces. Only the browser build opens one.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub struct PageCabinet {
    pub cabinet: Box<dyn Cabinet>,
    pub file: Option<String>,
    pub copy: Option<(u64, String)>,
}

/// Build the page's cabinet from the shell's URL. `None` when the page was opened without
/// `?cabinet=`, which is every single-user page.
#[cfg(target_arch = "wasm32")]
pub fn from_window(wake: craft::host::Wake) -> Option<PageCabinet> {
    let url = query_param("cabinet")?;
    let token = fragment_param("ticket").or_else(|| query_param("ticket"));
    let file = query_param("file-id").or_else(|| query_param("fileId"));
    let copy = fragment_param("etag").map(|etag| {
        let version = query_param("version").and_then(|version| version.parse::<u64>().ok()).unwrap_or(0);
        (version, etag)
    });
    let (fetch, _queue) = FetchCabinet::new(url, token);
    Some(PageCabinet { cabinet: Box::new(SinkCabinet::new(fetch.waking(wake))), file, copy })
}

/// The cabinet's answer to one commit: the contract's `committed`, the `409`, the `403` or an
/// endpoint outside it. Pure, so a test pins the mapping without a browser.
pub fn answer(status: u16, body: &[u8], expected: Option<String>) -> Result<Committed, CabinetError> {
    match status {
        200 | 201 => committed(body),
        409 => Err(CabinetError::Stale { expected, actual: actual_of(body) }),
        403 => Err(CabinetError::Forbidden),
        status => Err(CabinetError::Unavailable(format!("the cabinet answered {status}: {}", snippet(body)))),
    }
}

/// The JSON body of one commit: the contract's callback, exactly as the desktop sends it.
pub fn body_of(request: &CommitRequest) -> Result<String, CabinetError> {
    serde_json::to_string(&request.callback()).map_err(|error| CabinetError::Unavailable(format!("the commit body cannot be written: {error}")))
}

/// Read `committed {version, etag}`. An answer outside the contract is a retryable refusal.
fn committed(body: &[u8]) -> Result<Committed, CabinetError> {
    let value: Value =
        serde_json::from_slice(body).map_err(|error| CabinetError::Unavailable(format!("the cabinet's committed answer is not JSON: {error}")))?;
    let version = value
        .get("version")
        .and_then(Value::as_u64)
        .ok_or_else(|| CabinetError::Unavailable("the cabinet's committed answer names no version".to_owned()))?;
    let etag = value
        .get("etag")
        .and_then(Value::as_str)
        .ok_or_else(|| CabinetError::Unavailable("the cabinet's committed answer names no etag".to_owned()))?;
    Ok(Committed { version, etag: etag.to_owned() })
}

/// The copy the cabinet holds now, for the `409`: its etag or, failing that, its version.
fn actual_of(body: &[u8]) -> String {
    let value: Option<Value> = serde_json::from_slice(body).ok();
    value
        .as_ref()
        .and_then(|value| value.get("etag"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| value.as_ref().and_then(|value| value.get("version")).and_then(Value::as_u64).map(|version| format!("version {version}")))
        .unwrap_or_else(|| if body.is_empty() { "an unnamed copy".to_owned() } else { snippet(body) })
}

/// The first bytes of a body, for a refusal message: one line, bounded, lossy.
fn snippet(body: &[u8]) -> String {
    const LIMIT: usize = 120;
    let text = String::from_utf8_lossy(&body[..body.len().min(LIMIT)]);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(target_arch = "wasm32")]
fn query_param(key: &str) -> Option<String> {
    let search = web_sys::window()?.location().search().ok()?;
    web_sys::UrlSearchParams::new_with_str(&search).ok()?.get(key)
}

#[cfg(target_arch = "wasm32")]
fn fragment_param(key: &str) -> Option<String> {
    let hash = web_sys::window()?.location().hash().ok()?;
    let hash = hash.strip_prefix('#')?;
    web_sys::UrlSearchParams::new_with_str(hash).ok()?.get(key)
}

/// The `fetch` itself: one request, its ticket and the queue its answer lands in.
#[cfg(target_arch = "wasm32")]
mod web {
    use std::cell::RefCell;
    use std::rc::Rc;

    use pdfcraft_collab_adapter::commit::{CabinetError, CommitRequest, Committed};
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;

    use super::{Queue, answer, body_of};

    /// Start one commit and queue its answer. The task owns the request until the cabinet answers,
    /// so the room's retry reads a completed answer instead of asking the network again.
    pub(super) fn start(url: String, token: Option<String>, shared: Rc<RefCell<Queue>>, wake: Option<craft::host::Wake>, request: CommitRequest) {
        wasm_bindgen_futures::spawn_local(async move {
            let result = post(&url, token.as_deref(), &request).await;
            if let Ok(mut queue) = shared.try_borrow_mut() {
                queue.resolve(request, result);
            }
            if let Some(wake) = wake {
                wake.wake();
            }
        });
    }

    /// POST the contract's callback and read the cabinet's answer.
    async fn post(url: &str, token: Option<&str>, request: &CommitRequest) -> Result<Committed, CabinetError> {
        let payload = body_of(request)?;
        let window = web_sys::window().ok_or_else(|| CabinetError::Unavailable("the page has no window".to_owned()))?;
        let init = web_sys::RequestInit::new();
        init.set_method("POST");
        init.set_mode(web_sys::RequestMode::Cors);
        let headers = web_sys::Headers::new()
            .map_err(|error| CabinetError::Unavailable(format!("the request headers cannot be built: {}", describe(&error))))?;
        headers
            .set("Content-Type", "application/json")
            .map_err(|error| CabinetError::Unavailable(format!("the request headers cannot be built: {}", describe(&error))))?;
        headers
            .set("Accept", "application/json")
            .map_err(|error| CabinetError::Unavailable(format!("the request headers cannot be built: {}", describe(&error))))?;
        if let Some(token) = token {
            // The ticket travels in the header, never in the URL: a browser request log keeps it
            // out of the query string and the page's own history.
            headers
                .set("Authorization", &format!("Bearer {token}"))
                .map_err(|error| CabinetError::Unavailable(format!("the ticket cannot be set: {}", describe(&error))))?;
        }
        init.set_headers(&headers);
        init.set_body(&wasm_bindgen::JsValue::from_str(&payload));

        let response = JsFuture::from(window.fetch_with_str_and_init(url, &init))
            .await
            .map_err(|error| CabinetError::Unavailable(format!("the cabinet could not be reached: {}", describe(&error))))?;
        let response: web_sys::Response =
            response.dyn_into().map_err(|_| CabinetError::Unavailable("the cabinet answered outside the page's fetch API".to_owned()))?;
        let status = response.status();
        let body = JsFuture::from(
            response.text().map_err(|error| CabinetError::Unavailable(format!("the cabinet's answer cannot be read: {}", describe(&error))))?,
        )
        .await
        .map_err(|error| CabinetError::Unavailable(format!("the cabinet's answer cannot be read: {}", describe(&error))))?;
        let body = body.as_string().unwrap_or_default();
        answer(status, body.as_bytes(), request.expected.clone())
    }

    /// A JS value's text, for an error the interface can show.
    fn describe(value: &wasm_bindgen::JsValue) -> String {
        value
            .as_string()
            .or_else(|| js_sys::Reflect::get(value, &wasm_bindgen::JsValue::from_str("message")).ok().and_then(|message| message.as_string()))
            .unwrap_or_else(|| "a JavaScript error".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use pdfcraft_collab_adapter::commit::SessionSave;
    use pdfcraft_collab_adapter::{SaveAnswer, sha256};

    use super::*;

    fn request(expected: Option<&str>) -> CommitRequest {
        CommitRequest::new("file-1", 1, expected.map(str::to_owned), b"%PDF-1.7 page".to_vec())
    }

    #[test]
    fn the_committed_answer_names_the_new_version_and_etag() {
        let committed = answer(200, br#"{"version":3,"etag":"e3"}"#, None).expect("the cabinet committed");
        assert_eq!(committed, Committed { version: 3, etag: "e3".to_owned() });
    }

    #[test]
    fn a_stale_etag_is_the_409_with_both_sides() {
        let error = answer(409, br#"{"etag":"e9"}"#, Some("e1".to_owned())).expect_err("the cabinet refused");
        assert_eq!(error, CabinetError::Stale { expected: Some("e1".to_owned()), actual: "e9".to_owned() });
        // A cabinet that names only its version is still a conflict with both sides readable.
        let error = answer(409, br#"{"version":9}"#, Some("e1".to_owned())).expect_err("the cabinet refused");
        assert_eq!(error, CabinetError::Stale { expected: Some("e1".to_owned()), actual: "version 9".to_owned() });
    }

    #[test]
    fn a_refused_ticket_is_the_403() {
        assert_eq!(answer(403, b"", None).expect_err("a viewer may not commit"), CabinetError::Forbidden);
        let error = answer(500, b"the cabinet is down", None).expect_err("an endpoint outside the contract");
        assert!(matches!(error, CabinetError::Unavailable(reason) if reason.contains("500")));
    }

    #[test]
    fn the_body_is_the_contract_callback() {
        let body = body_of(&request(Some("e0"))).expect("the body is JSON");
        let value: Value = serde_json::from_str(&body).expect("the body parses");
        assert_eq!(value["fileId"], "file-1");
        assert_eq!(value["version"], 1);
        assert_eq!(value["expectedVersion"], "e0");
        assert_eq!(value["sha256"], sha256(b"%PDF-1.7 page"));
    }

    #[test]
    fn the_sink_starts_one_request_and_the_save_finishes_on_the_answer() {
        let (fetch, queue) = FetchCabinet::new("http://cabinet.test/v1/collab/commit", Some("t".to_owned()));
        let sink = SinkCabinet::new(fetch);
        let mut save = SessionSave::new(sink, "file-1");
        let bytes = b"%PDF-1.7 page".to_vec();
        // The page cannot answer inside the click: the base is queued and nothing has failed.
        assert!(matches!(save.save(bytes.clone()), SaveAnswer::Pending));
        assert!(save.pending());
        assert_eq!(save.version(), 0, "a pending commit does not renumber the file");
        assert_eq!(save.expected(), None);
        assert_eq!(queue.borrow().started().count(), 1, "the shell started exactly one fetch");

        // The fetch resolved: the next retry reads the answer and advances the link.
        let committed = Committed { version: 1, etag: sha256(&bytes) };
        queue.borrow_mut().resolve(request(None), Ok(committed.clone()));
        let SaveAnswer::Committed(answer) = save.retry() else { panic!("the cabinet took the base") };
        assert_eq!(answer, committed);
        assert_eq!(save.version(), 1);
        assert_eq!(save.expected(), Some(sha256(&bytes).as_str()));
        assert!(!save.pending());
    }

    #[test]
    fn the_sink_keeps_the_etag_a_409_names_and_the_room_stays_dirty() {
        let (fetch, queue) = FetchCabinet::new("http://cabinet.test/v1/collab/commit", None);
        let mut save = SessionSave::from_copy(SinkCabinet::new(fetch), "file-1", 7, "e7");
        let bytes = b"%PDF-1.7 reopened".to_vec();
        assert!(matches!(save.save(bytes.clone()), SaveAnswer::Pending));
        assert_eq!(save.expected(), Some("e7"));

        // The next commit is version 8 and names the copy this link holds.
        let refused = CommitRequest::new("file-1", 8, Some("e7".to_owned()), bytes);
        queue.borrow_mut().resolve(refused, Err(CabinetError::Stale { expected: Some("e7".to_owned()), actual: "e9".to_owned() }));
        let SaveAnswer::Refused(error) = save.retry() else { panic!("the cabinet refused the base") };
        assert!(matches!(&error, pdfcraft_collab_adapter::AdapterError::Conflict(_)), "{error}");
        assert!(error.to_string().contains("e9"), "the cabinet's copy is named: {error}");
        assert_eq!(save.version(), 7, "a refused commit does not renumber the file");
        assert_eq!(save.expected(), Some("e7"), "the link keeps the etag it named");
        assert!(!save.pending(), "the same expectedVersion cannot succeed until the copy is resolved");
        assert!(save.conflict().is_some(), "the conflict is what the interface shows");
    }

    #[test]
    fn a_forbidden_ticket_is_a_refusal_not_a_retry() {
        let (fetch, queue) = FetchCabinet::new("http://cabinet.test/v1/collab/commit", Some("viewer".to_owned()));
        let mut save = SessionSave::new(SinkCabinet::new(fetch), "file-1");
        let bytes = b"%PDF-1.7 viewer".to_vec();
        assert!(matches!(save.save(bytes.clone()), SaveAnswer::Pending));
        queue.borrow_mut().resolve(CommitRequest::new("file-1", 1, None, bytes), Err(CabinetError::Forbidden));
        let SaveAnswer::Refused(error) = save.retry() else { panic!("the cabinet refused the ticket") };
        assert!(matches!(error, pdfcraft_collab_adapter::AdapterError::Forbidden));
        assert!(!save.pending());
    }
}
