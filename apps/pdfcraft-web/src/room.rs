//! The page's side of the daemon's WebSocket (increment 1.31): a `web-sys` socket behind the
//! adapter's transport trait, so the same [`RoomClient`] a headless test drives runs in the
//! browser.
//!
//! A browser's `WebSocket` cannot set an `Authorization` header, so the cabinet ticket travels as
//! the sub-protocol pair the daemon already accepts: `pdfcraft` and `ticket.<jwt>`. The daemon
//! echoes `pdfcraft` back and binds the connection to the ticket's file and role; the page never
//! puts the token in the URL, where a request log would carry it.
//!
//! Frames are the adapter's `PeerMessage`/`RoomMessage` JSON, one per WebSocket message, binary
//! both ways. The page shell opens one client per document and ticks it with [`pump`](RoomClient::pump);
//! this module owns the socket and the callbacks, not the room's policy.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use pdfcraft_collab_adapter::client::{ClientTransport, LinkStatus, RoomClient};
use pdfcraft_collab_adapter::{Access, AdapterError};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{BinaryType, CloseEvent, MessageEvent, WebSocket};

struct LinkState {
    frames: VecDeque<Vec<u8>>,
    status: LinkStatus,
    reason: Option<String>,
    /// Frames a caller wrote before the socket opened; the browser refuses `send` while
    /// `CONNECTING`, so the join waits here until `onopen`.
    outbox: VecDeque<Vec<u8>>,
}

impl Default for LinkState {
    fn default() -> Self {
        Self { frames: VecDeque::new(), status: LinkStatus::Connecting, reason: None, outbox: VecDeque::new() }
    }
}

/// One document's socket to the daemon. The callbacks keep the shared state and are dropped with
/// the link, so a closed page releases them.
pub struct WebSocketLink {
    socket: WebSocket,
    state: Rc<RefCell<LinkState>>,
    _on_open: Closure<dyn FnMut()>,
    _on_message: Closure<dyn FnMut(MessageEvent)>,
    _on_close: Closure<dyn FnMut(CloseEvent)>,
}

impl WebSocketLink {
    /// Open a socket with the cabinet ticket in the sub-protocol pair. The caller joins through
    /// the returned client; the ticket alone decides the file and the role.
    pub fn connect(url: &str, ticket: &str) -> Result<Self, AdapterError> {
        let protocols = js_sys::Array::new();
        protocols.push(&wasm_bindgen::JsValue::from_str("pdfcraft"));
        protocols.push(&wasm_bindgen::JsValue::from_str(&format!("ticket.{ticket}")));
        let protocols: wasm_bindgen::JsValue = protocols.into();
        let socket = WebSocket::new_with_str_sequence(url, &protocols)
            .map_err(|error| AdapterError::Live(format!("the room socket cannot be opened: {}", describe(&error))))?;
        socket.set_binary_type(BinaryType::Arraybuffer);
        let state = Rc::new(RefCell::new(LinkState::default()));

        let opened = Rc::clone(&state);
        let opening = socket.clone();
        let on_open = Closure::<dyn FnMut()>::new(move || {
            if let Ok(mut state) = opened.try_borrow_mut() {
                state.status = LinkStatus::Open;
                // The join a caller wrote while the socket connected goes out now, in order.
                for frame in std::mem::take(&mut state.outbox) {
                    let _ = opening.send_with_u8_array(&frame);
                }
            }
        });
        socket.set_onopen(Some(on_open.as_ref().unchecked_ref()));

        let received = Rc::clone(&state);
        let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
            let Some(frame) = frame_of(&event) else { return };
            if let Ok(mut state) = received.try_borrow_mut() {
                // A page that stopped reading keeps a bounded queue: the room is authoritative and
                // the page can join again for the tail.
                if state.frames.len() < MAX_QUEUED_FRAMES {
                    state.frames.push_back(frame);
                }
            }
        });
        socket.set_onmessage(Some(on_message.as_ref().unchecked_ref()));

        let closed = Rc::clone(&state);
        let on_close = Closure::<dyn FnMut(CloseEvent)>::new(move |event: CloseEvent| {
            if let Ok(mut state) = closed.try_borrow_mut() {
                state.status = LinkStatus::Closed;
                // A close frame's reason survives; a bare drop (`1005`/`1006`) has none, and the
                // interface shows the code instead.
                let reason = event.reason();
                if !reason.is_empty() {
                    state.reason = Some(reason);
                } else {
                    state.reason = Some(format!("the room closed the connection (code {})", event.code()));
                }
            }
        });
        socket.set_onclose(Some(on_close.as_ref().unchecked_ref()));

        Ok(Self { socket, state, _on_open: on_open, _on_message: on_message, _on_close: on_close })
    }
}

/// The most frames a page buffers between two pumps; a lagging page joins again for the tail.
const MAX_QUEUED_FRAMES: usize = 256;

impl ClientTransport for WebSocketLink {
    fn send(&mut self, body: &[u8]) -> Result<(), AdapterError> {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            return Err(AdapterError::Live("the room socket's state is busy".to_owned()));
        };
        match state.status {
            LinkStatus::Open => {
                self.socket.send_with_u8_array(body).map_err(|error| AdapterError::Live(format!("the frame cannot be written: {}", describe(&error))))
            }
            LinkStatus::Connecting if state.outbox.len() < MAX_QUEUED_FRAMES => {
                state.outbox.push_back(body.to_vec());
                Ok(())
            }
            LinkStatus::Connecting => Err(AdapterError::Live("the room socket's opening queue is full".to_owned())),
            LinkStatus::Closed => Err(AdapterError::Live("the room socket is closed".to_owned())),
        }
    }

    fn poll(&mut self) -> Result<Option<Vec<u8>>, AdapterError> {
        Ok(self.state.try_borrow_mut().ok().and_then(|mut state| state.frames.pop_front()))
    }

    fn status(&self) -> LinkStatus {
        self.state.try_borrow().map_or(LinkStatus::Closed, |state| state.status)
    }

    fn close_reason(&self) -> Option<String> {
        self.state.try_borrow().ok().and_then(|state| state.reason.clone())
    }
}

/// Open one document's client and join it. The shell ticks the returned client and reads its
/// [`ClientEvent`](pdfcraft_collab_adapter::ClientEvent)s; a viewer's writes still go on the wire
/// and the daemon refuses them, so the page never has to be trusted with the role rule.
pub fn join(url: &str, ticket: &str, role: Access) -> Result<RoomClient<WebSocketLink>, AdapterError> {
    let link = WebSocketLink::connect(url, ticket)?;
    let mut client = RoomClient::new(link, role);
    client.join()?;
    Ok(client)
}

/// Map a ticket's role name to the interface's gate, for a shell that learned it from the cabinet.
pub fn role_of(name: &str) -> Access {
    match name.trim().to_ascii_lowercase().as_str() {
        "viewer" | "view" => Access::View,
        "commenter" | "comment" => Access::Comment,
        _ => Access::Edit,
    }
}

/// Start the page's room when the shell was opened with `?room=<ws-url>`. The ticket comes from
/// the URL fragment (`#ticket=<jwt>&role=<role>`), which browsers never put in the request line or
/// a server log; a page that learns it from the cabinet can call [`join`] itself instead.
///
/// Returns whether a room was started. The client's events are logged and repaint is left to the
/// window: the window integration that draws them is the next increment.
pub fn attach_from_window() -> bool {
    let Some(url) = query_param("room") else { return false };
    let Some(ticket) = fragment_param("ticket").or_else(|| query_param("ticket")) else {
        eframe::web_sys::console::warn_1(&"PdfCraft: ?room= needs a cabinet ticket in #ticket=<jwt>".into());
        return false;
    };
    let role = role_of(&query_param("role").unwrap_or_default());
    match join(&url, &ticket, role) {
        Ok(client) => {
            wasm_bindgen_futures::spawn_local(pump(client));
            true
        }
        Err(error) => {
            eframe::web_sys::console::warn_1(&format!("PdfCraft: the room did not open: {error}").into());
            false
        }
    }
}

/// Read the room's events on a browser timer: a page without a 60 Hz repaint still joins, catches
/// up and sees the room's answers.
async fn pump(mut client: RoomClient<WebSocketLink>) {
    loop {
        let promise = js_sys::Promise::new(&mut |resolve, _reject| {
            if let Some(window) = web_sys::window() {
                let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ROOM_TICK_MS);
            }
        });
        let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
        match client.pump() {
            Ok(events) => {
                for event in events {
                    eframe::web_sys::console::log_1(&format!("PdfCraft room: {event:?}").into());
                    if let pdfcraft_collab_adapter::ClientEvent::Closed { reason } = event {
                        eframe::web_sys::console::warn_1(&format!("PdfCraft room closed: {reason:?}").into());
                    }
                }
            }
            Err(error) => eframe::web_sys::console::warn_1(&format!("PdfCraft room: {error}").into()),
        }
        if !client.is_open() && !client.is_connecting() {
            break;
        }
    }
}

/// How often the page reads the room's frames when the window is not repainting.
const ROOM_TICK_MS: i32 = 100;

fn query_param(key: &str) -> Option<String> {
    let search = web_sys::window()?.location().search().ok()?;
    web_sys::UrlSearchParams::new_with_str(&search).ok()?.get(key)
}

fn fragment_param(key: &str) -> Option<String> {
    let hash = web_sys::window()?.location().hash().ok()?;
    let hash = hash.strip_prefix('#')?;
    web_sys::UrlSearchParams::new_with_str(hash).ok()?.get(key)
}

/// A message or close event's payload as bytes: binary is an `ArrayBuffer` (the socket's binary
/// type), text is UTF-8.
fn frame_of(event: &MessageEvent) -> Option<Vec<u8>> {
    let data = event.data();
    if let Some(buffer) = data.dyn_ref::<js_sys::ArrayBuffer>() {
        return Some(js_sys::Uint8Array::new(buffer).to_vec());
    }
    data.as_string().map(String::into_bytes)
}

/// A JS value's text, for an error the interface can show. `JsValue`'s `Display` is unusable on
/// wasm, so a thrown error is read through its `message` when it has one.
fn describe(value: &wasm_bindgen::JsValue) -> String {
    value
        .as_string()
        .or_else(|| js_sys::Reflect::get(value, &wasm_bindgen::JsValue::from_str("message")).ok().and_then(|message| message.as_string()))
        .unwrap_or_else(|| "a JavaScript error".to_owned())
}
