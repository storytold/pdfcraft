//! The page window's own room client (increment 1.32): the joined room as a [`Replica`] the
//! window edits through.
//!
//! Increment 1.31 made the page a *client* of a room somebody else hosts: [`RoomClient`] joins
//! with the cabinet's ticket, submits and commits, and turns the daemon's frames into typed
//! [`ClientEvent`]s. Nothing drew them: the page's shell logged the events and the open document
//! stayed the file it was. This module is the seam between the two: [`ClientRoom`] holds the
//! client and the window's copy of the room's document, applies the join's base and tail, applies
//! every `Applied` change to that copy and hands the window the edit that shows it, and records
//! the publication answers a Save waits for.
//!
//! The daemon is the authority on the role and the document. This side only *gates* the
//! interface ([`ClientRoom::may_write`]) and refuses a viewer's submit or commit before they reach
//! the wire; the daemon refuses them again. A connection that closes (a revoked session, a room
//! that went away) is reported with the close frame's reason through [`ClientLink::Down`], so the
//! participants row says why instead of showing a stale `Live`.
//!
//! The wire names, the change bounds and the window edits are the ones the other replicas use:
//! [`change_of`], [`window_edit_of`] and the per-user [`Step`] history are shared, so a page client
//! and a hosted window map the same edit the same way.

use std::collections::{BTreeMap, VecDeque};

use pdfcraft_engine::Edit;

use crate::apply::{Access, AdapterError, PdfAdapter};
use crate::change::PdfChange;
use crate::client::{ClientEvent, ClientTransport, PresenceValue, RoomClient};
use crate::commit::{Committed, SaveAnswer};
use crate::host::Publication;
use crate::presence::{CARET_KIND, PageCaret, Room, RoomPeer};
use crate::replica::{Replica, Step, Submitted, change_of, step_of, window_edit_of};
use crate::view::PdfView;

/// How the page's socket to the room is doing, as the window draws it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ClientLink {
    /// The socket is opening, or the join answer has not arrived yet.
    #[default]
    Connecting,
    /// The socket is open and the room answered the join.
    Open,
    /// The socket closed; `reason` is the close frame's text (a revocation names itself).
    Down { reason: Option<String> },
}

/// One page's client of one hosted room, with the window's copy of the document.
pub struct ClientRoom {
    client: RoomClient<Box<dyn ClientTransport>>,
    /// The document's name for the engine and the errors.
    file: String,
    /// The author this client's submissions carry; the daemon rewrites it from the ticket.
    actor: String,
    /// The window's copy of the room's document; `None` until the join answer arrives.
    window: Option<PdfAdapter>,
    next_name: u64,
    joined: bool,
    /// The join's committed base, handed to the window once so it can open it or match it.
    joined_base: Option<Vec<u8>>,
    version: u64,
    epoch: u64,
    link: ClientLink,
    /// The cabinet's last `409`, as the save conflict the interface shows.
    conflict: Option<String>,
    resolved: bool,
    /// Whether the cabinet is known to hold the room's base (a commit it accepted).
    published: bool,
    /// Window edits collected since the last [`take_edits`](Self::take_edits).
    pending: Vec<Edit>,
    /// Save answers a commit or a forced publication produced, oldest first.
    saves: VecDeque<(SaveAnswer, Option<Vec<u8>>)>,
    /// Reasons the room gave for refusing a frame since the last
    /// [`take_refusals`](Self::take_refusals).
    refusals: Vec<String>,
    /// This participant's own edits, newest last: Undo and Redo are new operations, never
    /// snapshots (the room's document is the authority).
    history: Vec<Step>,
    redo: Vec<Step>,
    /// The room's other participants, from the join's snapshot and every relayed value since:
    /// latest-wins per peer and kind, never journaled (increment 1.33).
    presence: BTreeMap<String, RoomPeer>,
    /// This reader's caret as last published, so an unchanged caret does not repeat on the wire.
    caret: Option<PageCaret>,
    /// Whether a caret value was ever put on the wire (its first `None` is not sent).
    caret_sent: bool,
}

impl ClientRoom {
    /// Wrap an opened client and write the join. The transport may still be connecting: the
    /// browser's socket queues the frame until `onopen` (increment 1.31).
    pub fn new(mut client: RoomClient<Box<dyn ClientTransport>>, file: impl Into<String>, actor: impl Into<String>) -> Result<Self, AdapterError> {
        client.join()?;
        Ok(Self {
            client,
            file: file.into(),
            actor: actor.into(),
            window: None,
            next_name: 0,
            joined: false,
            joined_base: None,
            version: 0,
            epoch: 0,
            link: ClientLink::Connecting,
            conflict: None,
            resolved: false,
            published: false,
            pending: Vec::new(),
            saves: VecDeque::new(),
            refusals: Vec::new(),
            history: Vec::new(),
            redo: Vec::new(),
            presence: BTreeMap::new(),
            caret: None,
            caret_sent: false,
        })
    }

    /// The document's name, as the engine knows it.
    pub fn name(&self) -> &str {
        &self.file
    }

    /// The author this client submits under (the daemon's ticket is the authority).
    pub fn actor(&self) -> &str {
        &self.actor
    }

    /// The role the page was opened with; the daemon rewrites it from the ticket.
    pub fn role(&self) -> Access {
        self.client.role()
    }

    /// Whether this reader may change the document: a viewer sees, and nothing else.
    pub fn may_write(&self) -> bool {
        self.client.role() != Access::View
    }

    /// Whether the room answered the join.
    pub fn joined(&self) -> bool {
        self.joined
    }

    /// The last accepted version the room reported.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The committed base's epoch, from the join answer.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// The socket's state, as the participants row draws it.
    pub fn link(&self) -> &ClientLink {
        &self.link
    }

    /// The cabinet's last refusal when it answered `409`; `None` otherwise.
    pub fn conflict(&self) -> Option<&str> {
        self.conflict.as_deref()
    }

    /// Whether the operator's conflict resolution was recorded.
    pub fn resolved(&self) -> bool {
        self.resolved
    }

    /// Whether the cabinet is known to hold this room's base.
    pub fn published(&self) -> bool {
        self.published
    }

    /// Take the join's committed base once, for the window to open or recognise. `None` before the
    /// join or after the first call.
    pub fn take_join_base(&mut self) -> Option<Vec<u8>> {
        self.joined_base.take()
    }

    /// The window edits collected since the last call, in the room's order.
    pub fn take_edits(&mut self) -> Vec<Edit> {
        std::mem::take(&mut self.pending)
    }

    /// The Save answers the room produced since the last call, with the base the commit wrote.
    pub fn take_saves(&mut self) -> Vec<(SaveAnswer, Option<Vec<u8>>)> {
        self.saves.drain(..).collect()
    }

    /// The reasons the room refused frames since the last call.
    pub fn take_refusals(&mut self) -> Vec<String> {
        std::mem::take(&mut self.refusals)
    }

    /// The room as the participants pane draws it: the local reader plus everybody else's latest
    /// page, selection and caret. The local participant carries the name and role this client
    /// joined with; its page stays the one the view sets.
    pub fn room(&self) -> Room {
        let me = RoomPeer::new(self.actor.clone(), self.actor.clone(), self.client.role());
        let mut peers: Vec<RoomPeer> = self.presence.values().cloned().collect();
        peers.sort_by(|a, b| a.id.cmp(&b.id));
        Room { me, peers }
    }

    /// Publish this reader's caret, or `None` to clear it: the page and the point in that page's
    /// view space where it sits. Only a change goes on the wire, and a viewer publishes none —
    /// they see everybody else's caret and have none of their own to show (the daemon refuses a
    /// viewer's presence too).
    pub fn publish_caret(&mut self, caret: Option<&PageCaret>) -> Result<(), AdapterError> {
        if !self.may_write() {
            return Err(AdapterError::Forbidden);
        }
        if !self.joined {
            return Ok(());
        }
        if self.caret.as_ref() == caret && (self.caret_sent || caret.is_none()) {
            return Ok(());
        }
        let payload = caret.map(PageCaret::to_payload).unwrap_or_default();
        self.client.presence(&self.actor, CARET_KIND, &payload)?;
        self.caret = caret.cloned();
        self.caret_sent = true;
        Ok(())
    }

    /// Read everything the socket has now and fold it into the window's copy. Returns how many
    /// events were handled. Frames that arrive after the socket closed report the close once.
    pub fn tick(&mut self) -> Result<usize, AdapterError> {
        let events = self.client.pump()?;
        let handled = events.len();
        for event in events {
            self.accept(event)?;
        }
        // The transport can close without a frame (a bare drop); the close frame's reason is
        // already in `link` then, so only a socket that never reported a close is updated here.
        if self.client.is_open() {
            if self.joined {
                self.link = ClientLink::Open;
            }
        } else if self.client.is_connecting() {
            self.link = ClientLink::Connecting;
        } else if !matches!(self.link, ClientLink::Down { .. }) {
            self.link = ClientLink::Down { reason: None };
        }
        Ok(handled)
    }

    /// File › Save: commit the room now. The answer arrives on a later tick as
    /// [`take_saves`](Self::take_saves); a viewer may not commit and the daemon refuses it too.
    pub fn request_commit(&mut self) -> Result<(), AdapterError> {
        if !self.may_write() {
            return Err(AdapterError::Forbidden);
        }
        if !self.joined {
            return Err(AdapterError::Invalid("the room has not answered the join yet".to_owned()));
        }
        self.client.commit()
    }

    /// Publish what the room's queue already holds, without a new commit.
    pub fn request_publish(&mut self) -> Result<(), AdapterError> {
        if !self.may_write() {
            return Err(AdapterError::Forbidden);
        }
        self.client.publish()
    }

    fn accept(&mut self, event: ClientEvent) -> Result<(), AdapterError> {
        match event {
            ClientEvent::Joined { version, epoch, base, tail, presence } => {
                self.window = Some(PdfAdapter::open(&self.file, base.clone())?);
                self.joined = true;
                self.version = version;
                self.epoch = epoch;
                self.joined_base = Some(base);
                self.link = ClientLink::Open;
                for value in presence {
                    self.fold_presence(value);
                }
                for record in tail {
                    self.apply_remote(record.change)?;
                }
            }
            ClientEvent::Accepted { version, published } => {
                self.version = version;
                if let Some(publication) = published {
                    self.publication(publication);
                }
            }
            ClientEvent::Applied { version, change } => {
                self.version = version;
                self.apply_remote(*change)?;
            }
            ClientEvent::Published(publication) => self.publication(publication),
            ClientEvent::Resolved => self.resolved = true,
            ClientEvent::Refused { kind, message } => self.refusals.push(format!("{kind}: {message}")),
            ClientEvent::Presence(value) => self.fold_presence(value),
            ClientEvent::Left { peer } => {
                self.presence.remove(&peer);
            }
            ClientEvent::Closed { reason } => self.link = ClientLink::Down { reason },
        }
        Ok(())
    }

    /// Fold one relayed presence value into the room: a new peer appears on its first value, an
    /// empty payload clears its kind, and a payload the app cannot read changes nothing. A peer
    /// that leaves keeps its place in the participants row only until [`ClientEvent::Left`].
    fn fold_presence(&mut self, value: PresenceValue) {
        let peer = self.presence.entry(value.peer.clone()).or_insert_with(|| RoomPeer::new(value.peer, value.name.clone(), value.access));
        peer.name = value.name;
        peer.access = value.access;
        peer.apply(&value.kind, &value.payload);
    }

    /// Apply an accepted change to the window's copy and queue the edit that shows it.
    fn apply_remote(&mut self, change: PdfChange) -> Result<(), AdapterError> {
        let window = self.window.as_mut().ok_or_else(|| AdapterError::Invalid("the room's base has not arrived yet".to_owned()))?;
        let before = window.view();
        let edit = window_edit_of(&change, &before)?;
        window.apply(change)?;
        self.pending.push(edit);
        // A peer's write is a new branch: what Undo took back is no longer the next Redo.
        self.redo.clear();
        Ok(())
    }

    fn publication(&mut self, publication: Publication) {
        match publication {
            Publication::Committed { version, etag } => {
                self.version = version;
                self.published = true;
                self.conflict = None;
                let base = self.base_bytes();
                self.saves.push_back((SaveAnswer::Committed(Committed { version, etag }), base));
            }
            Publication::Refused { kind, message } => {
                if kind == "conflict" {
                    self.conflict = Some(message.clone());
                }
                let error = if kind == "conflict" {
                    AdapterError::Conflict(message)
                } else {
                    AdapterError::Invalid(format!("the cabinet refused the publication: {kind}: {message}"))
                };
                self.saves.push_back((SaveAnswer::Refused(error), None));
            }
            Publication::Idle => self.saves.push_back((SaveAnswer::Idle, self.base_bytes())),
            // The base is on the wire and the daemon has not answered yet: nothing failed, and the
            // Save stays with the caller (the page's `fetch` in a page-hosted room, increment 1.34).
            Publication::Pending => self.saves.push_back((SaveAnswer::Pending, self.base_bytes())),
        }
    }

    fn base_bytes(&self) -> Option<Vec<u8>> {
        self.window.as_ref().and_then(|window| window.save().ok())
    }

    fn next_comment_name(&mut self) -> String {
        let number = self.next_name;
        self.next_name = self.next_name.saturating_add(1);
        format!("{}-c{number}", self.actor)
    }

    /// Write one change to the room, apply it to this copy and hand the window the edit that shows
    /// it. The daemon is the authority: the local gate only refuses an obvious viewer before the
    /// frame is written. The caller decides what this submission means for the per-user history
    /// (a new edit records a step and clears Redo; an Undo or Redo moves the steps itself).
    fn send_change(&mut self, change: PdfChange) -> Result<Edit, AdapterError> {
        change.check()?;
        if !self.client.may_change(&change) {
            return Err(AdapterError::Forbidden);
        }
        let view = self.view();
        let window_edit = window_edit_of(&change, &view)?;
        self.client.submit(&self.actor, &change)?;
        let window = self.window.as_mut().ok_or_else(|| AdapterError::Invalid("the room's base has not arrived yet".to_owned()))?;
        let applied = window.apply(change.clone())?;
        if let Some(step) = step_of(&change, &applied) {
            self.history.push(step);
        }
        Ok(window_edit)
    }

    /// One window edit as a new operation: a new edit is a new branch, so what Undo took back is
    /// no longer the next Redo.
    fn publish_change(&mut self, change: PdfChange) -> Result<Edit, AdapterError> {
        let edit = self.send_change(change)?;
        self.redo.clear();
        Ok(edit)
    }

    /// Apply a change the client already owns (an Undo's inverse or a Redo's forward change)
    /// without recording it as a new edit: the step has already moved between the stacks.
    fn replay_change(&mut self, change: PdfChange) -> Result<Edit, AdapterError> {
        change.check()?;
        if !self.client.may_change(&change) {
            return Err(AdapterError::Forbidden);
        }
        let view = self.view();
        let window_edit = window_edit_of(&change, &view)?;
        self.client.submit(&self.actor, &change)?;
        let window = self.window.as_mut().ok_or_else(|| AdapterError::Invalid("the room's base has not arrived yet".to_owned()))?;
        window.apply(change)?;
        Ok(window_edit)
    }
}

impl Replica for ClientRoom {
    fn view(&self) -> PdfView {
        self.window.as_ref().map(PdfAdapter::view).unwrap_or_default()
    }

    fn base(&self) -> Result<Vec<u8>, AdapterError> {
        let window = self.window.as_ref().ok_or_else(|| AdapterError::Invalid("the room's base has not arrived yet".to_owned()))?;
        window.save()
    }

    fn submit(&mut self, edit: &Edit) -> Result<Submitted, AdapterError> {
        let view = self.view();
        let change = change_of(edit, &view, &mut || self.next_comment_name())?;
        let window = self.publish_change(change)?;
        Ok(Submitted { window, entries: Vec::new() })
    }

    fn receive(&mut self, _entry: &craft_live::Entry) -> Result<Option<Edit>, AdapterError> {
        // This client's room frames are `Applied` changes, read by `tick`; there are no relay
        // entries to hand over one at a time.
        Ok(None)
    }

    fn catch_up(&mut self) -> Result<Vec<Edit>, AdapterError> {
        // The tick applies every accepted change to this copy as it arrives; nothing is left to
        // catch up from a relay the room does not expose.
        Ok(Vec::new())
    }

    fn can_undo(&self) -> bool {
        self.may_write() && !self.history.is_empty()
    }

    fn can_redo(&self) -> bool {
        self.may_write() && !self.redo.is_empty()
    }

    fn undo(&mut self) -> Result<Vec<Edit>, AdapterError> {
        if !self.may_write() {
            return Err(AdapterError::Forbidden);
        }
        let Some(step) = self.history.pop() else { return Ok(Vec::new()) };
        let edits = match &step {
            Step::Change { undo, .. } => vec![self.replay_change((**undo).clone())?],
            Step::Batch { undo, .. } => undo.iter().cloned().map(|change| self.replay_change(change)).collect::<Result<Vec<_>, _>>()?,
            // This client's text changes are whole-string `SetAnnotationContents`/`SetFieldValue`
            // changes, which `step_of` records as a `Change` with a whole-string inverse.
            Step::Text { .. } => return Err(AdapterError::Unsupported("a text operation outside a session replica".to_owned())),
        };
        self.redo.push(step);
        Ok(edits)
    }

    fn redo(&mut self) -> Result<Vec<Edit>, AdapterError> {
        if !self.may_write() {
            return Err(AdapterError::Forbidden);
        }
        let Some(step) = self.redo.pop() else { return Ok(Vec::new()) };
        let edits = match &step {
            Step::Change { redo, .. } => vec![self.replay_change((**redo).clone())?],
            Step::Batch { redo, .. } => redo.iter().cloned().map(|change| self.replay_change(change)).collect::<Result<Vec<_>, _>>()?,
            Step::Text { .. } => return Err(AdapterError::Unsupported("a text operation outside a session replica".to_owned())),
        };
        self.history.push(step);
        Ok(edits)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    use serde_json::json;

    use super::*;
    use crate::client::LinkStatus;
    use crate::host::{AccessWire, RoomMessage, TailChange};

    fn presence_frame(peer: &str, kind: &str, payload: &[u8]) -> RoomMessage {
        use base64::Engine as _;
        RoomMessage::Presence {
            peer: peer.to_owned(),
            name: "Bo".to_owned(),
            access: AccessWire::Edit,
            kind: kind.to_owned(),
            payload: base64::engine::general_purpose::STANDARD.encode(payload),
        }
    }

    /// A transport the test scripts: frames in, what the window wrote out, a status it can close.
    #[derive(Clone)]
    struct Script {
        state: Rc<RefCell<ScriptState>>,
    }

    struct ScriptState {
        frames: VecDeque<Vec<u8>>,
        status: LinkStatus,
        reason: Option<String>,
        sent: Vec<Vec<u8>>,
    }

    impl Script {
        fn new(frames: Vec<RoomMessage>) -> Self {
            Self {
                state: Rc::new(RefCell::new(ScriptState {
                    frames: frames.into_iter().map(|frame| serde_json::to_vec(&frame).expect("the frame writes")).collect(),
                    status: LinkStatus::Open,
                    reason: None,
                    sent: Vec::new(),
                })),
            }
        }

        fn close(&self, reason: &str) {
            let mut state = self.state.borrow_mut();
            state.status = LinkStatus::Closed;
            state.reason = Some(reason.to_owned());
        }

        fn push(&self, frame: RoomMessage) {
            let body = serde_json::to_vec(&frame).expect("the frame writes");
            self.state.borrow_mut().frames.push_back(body);
        }

        fn sent(&self) -> usize {
            self.state.borrow().sent.len()
        }
    }

    impl ClientTransport for Script {
        fn send(&mut self, body: &[u8]) -> Result<(), AdapterError> {
            self.state.borrow_mut().sent.push(body.to_vec());
            Ok(())
        }

        fn poll(&mut self) -> Result<Option<Vec<u8>>, AdapterError> {
            Ok(self.state.borrow_mut().frames.pop_front())
        }

        fn status(&self) -> LinkStatus {
            self.state.borrow().status
        }

        fn close_reason(&self) -> Option<String> {
            self.state.borrow().reason.clone()
        }
    }

    fn note() -> PdfChange {
        PdfChange::from_value(&json!({
            "action": "annotation.add",
            "nm": "n1",
            "page": 0,
            "shape": {"kind": "note", "at": [40.0, 250.0], "icon": "comment"},
            "contents": "hello",
            "author": "peer",
        }))
        .expect("the note reads")
    }

    fn joined(base: &[u8]) -> RoomMessage {
        use base64::Engine as _;
        RoomMessage::Joined {
            version: 0,
            epoch: 0,
            base: base64::engine::general_purpose::STANDARD.encode(base),
            tail: Vec::new(),
            presence: Vec::new(),
        }
    }

    fn client(frames: Vec<RoomMessage>, role: Access) -> (ClientRoom, Script) {
        let script = Script::new(frames);
        let room = ClientRoom::new(RoomClient::new(Box::new(script.clone()) as Box<dyn ClientTransport>, role), "room.pdf", "me")
            .expect("the join is written");
        (room, script)
    }

    #[test]
    fn the_join_and_applied_changes_fill_the_window() {
        let bytes = crate::tests::fixture(1);
        let (mut room, _script) = client(vec![joined(&bytes), RoomMessage::Applied { version: 1, change: note().to_value() }], Access::Edit);
        room.tick().expect("the frames are read");
        assert!(room.joined());
        assert_eq!(room.version(), 1);
        assert_eq!(room.take_join_base().as_deref(), Some(bytes.as_slice()), "the committed base is handed to the window once");
        assert!(room.take_join_base().is_none(), "the base is taken once");
        let edits = room.take_edits();
        assert_eq!(edits.len(), 1, "the peer's note is one window edit");
        assert!(matches!(&edits[0], Edit::AddAnnotationNamed(new, name) if name == "n1" && new.contents == "hello"));
        assert_eq!(room.view().annotations.len(), 1, "the window's copy carries it");
        assert!(matches!(room.link(), ClientLink::Open));
    }

    #[test]
    fn the_join_tail_is_applied_before_the_window_sees_it() {
        let bytes = crate::tests::fixture(1);
        let mut base = joined(&bytes);
        if let RoomMessage::Joined { version, tail, .. } = &mut base {
            *version = 1;
            tail.push(TailChange { version: 1, actor: "peer".to_owned(), ms: 0, change: note().to_value() });
        }
        let (mut room, _script) = client(vec![base], Access::Edit);
        room.tick().expect("the join is read");
        assert_eq!(room.version(), 1, "the join's tail counts as the room's version");
        assert_eq!(room.take_edits().len(), 1, "a late joiner shows what it replayed");
        assert_eq!(room.view().annotations.len(), 1);
    }

    #[test]
    fn a_viewer_is_refused_before_the_wire() {
        let bytes = crate::tests::fixture(1);
        let (mut room, script) = client(vec![joined(&bytes)], Access::View);
        room.tick().expect("the join is read");
        let shape = pdfcraft_engine::Shape::Note { at: [40.0, 150.0], icon: pdfcraft_engine::NoteIcon::Comment };
        let edit = Edit::AddAnnotation(pdfcraft_engine::NewAnnotation {
            page: 0,
            style: pdfcraft_engine::Style::default_for(&shape),
            shape,
            contents: "no".to_owned(),
            author: "viewer".to_owned(),
        });
        let refused = <ClientRoom as Replica>::submit(&mut room, &edit);
        assert!(matches!(refused, Err(AdapterError::Forbidden)), "{refused:?}");
        assert!(matches!(room.request_commit(), Err(AdapterError::Forbidden)));
        assert_eq!(script.sent(), 1, "only the join went on the wire");
    }

    #[test]
    fn a_closed_socket_carries_its_reason() {
        let bytes = crate::tests::fixture(1);
        let (mut room, script) = client(vec![joined(&bytes)], Access::Edit);
        room.tick().expect("the join is read");
        assert!(matches!(room.link(), ClientLink::Open));
        script.close("session revoked");
        room.tick().expect("the close is read");
        match room.link() {
            ClientLink::Down { reason } => assert_eq!(reason.as_deref(), Some("session revoked")),
            other => panic!("expected a closed link, got {other:?}"),
        }
    }

    #[test]
    fn a_peers_caret_reaches_the_room_and_leaves_with_its_peer() {
        let bytes = crate::tests::fixture(1);
        let caret = PageCaret { page: 0, offset: [40.0, 100.0] };
        let (mut room, script) = client(vec![joined(&bytes)], Access::Edit);
        room.tick().expect("the join is read");
        script.push(presence_frame("user-8", CARET_KIND, &caret.to_payload()));
        room.tick().expect("the presence frame is read");
        let peers = room.room();
        assert_eq!(peers.peers.len(), 1, "the peer appears on its first value");
        assert_eq!(peers.peers[0].caret.as_ref(), Some(&caret), "the caret is the one the peer published");
        script.push(RoomMessage::Left { peer: "user-8".to_owned() });
        room.tick().expect("the leave is read");
        assert!(room.room().peers.is_empty(), "a peer that left takes its caret with it");
    }

    #[test]
    fn a_viewer_sees_a_caret_and_publishes_none_of_its_own() {
        let bytes = crate::tests::fixture(1);
        let caret = PageCaret { page: 0, offset: [12.0, 30.0] };
        let (mut room, script) = client(vec![joined(&bytes)], Access::View);
        room.tick().expect("the join is read");
        let refused = room.publish_caret(Some(&caret));
        assert!(matches!(refused, Err(AdapterError::Forbidden)), "{refused:?}");
        assert_eq!(script.sent(), 1, "only the join went on the wire");
        script.push(presence_frame("user-8", CARET_KIND, &caret.to_payload()));
        room.tick().expect("the peer's caret is read");
        assert_eq!(room.room().peers[0].caret.as_ref(), Some(&caret), "a viewer still sees the peer's caret");
    }

    #[test]
    fn an_editor_publishes_a_caret_only_when_it_changes() {
        let bytes = crate::tests::fixture(1);
        let (mut room, script) = client(vec![joined(&bytes)], Access::Edit);
        room.tick().expect("the join is read");
        let caret = PageCaret { page: 0, offset: [5.0, 6.0] };
        room.publish_caret(Some(&caret)).expect("the editor publishes its caret");
        assert_eq!(script.sent(), 2, "the join and one caret");
        room.publish_caret(Some(&caret)).expect("an unchanged caret is not repeated");
        assert_eq!(script.sent(), 2);
        room.publish_caret(None).expect("clearing the caret is a change of its own");
        assert_eq!(script.sent(), 3);
    }
}
