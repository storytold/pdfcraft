//! The RFC-0020 contract seams: `DocSchema` for the model half and `HubAdapter` for the session.
//!
//! Increment 1 named no trait: the contracts PR did not exist, and a local `DocSchema`-shaped
//! trait would have been a second protocol copy. `storytold/craft-libs#8139` now ships those
//! contracts as `craft-live`, so this module binds the existing projection to them instead of
//! inventing a wire: a change is serialised with the wire names `change.rs` already asserts
//! stable, and the contract decides only whether it travels as a lock-free operation or an
//! ordered command under the page-tree scope. These traits are the app-side seam over
//! `craft_live`; they add no message and no payload.
//!
//! The PDF mapping keeps its two classes: a merge-class change (a comment, a reply, a field value)
//! rides lock-free and is resolved when each replica applies it; a structural page change takes
//! the page-tree scope for the length of one submission, so two clients cannot renumber pages
//! concurrently. The two whole-string properties are the contract's `Texts` surface: an edit is
//! per-character `TextOp`s in `Body::Crdt`, applied through the same engine that resolves them
//! ([`crate::text`]); only the resolved string reaches the document replica. Presence uses the
//! contract's `Presence` surface unchanged.
//!
//! The pin follows ADR-0016 §3: `craft-live` comes from `copoka/craft-libs` at `bd573ed6`
//! (PR `storytold/craft-libs#8139`) until that PR lands, recorded in `docs/collab/adapters.md`.

use std::collections::HashMap;
use std::sync::Arc;

use craft_live::{
    Body, DocumentId, Entry, Join, JoinRequest, Joined, Peer, PeerPresence, Presence, PresenceError, ReplicaId, Role, SELECTION, Scope, Sequence,
    Session as LiveSession, SessionError, SessionId, TextError, TextId, TextOp, Texts,
};
use serde_json::Value;

use crate::apply::{Access, AdapterError, PdfAdapter};
use crate::change::{ChangeClass, PdfChange};
use crate::presence::{self, PAGE_KIND, PageSelection, Room};
use crate::schema::PdfSchema;
use crate::text::{self, TextBody, TextTarget};

/// The lock-free kind a merge-class change travels under. The relay never reads the payload.
pub const MERGE_KIND: &str = "pdf.change";

/// The scope a structural page change locks while it is submitted.
pub const PAGE_TREE_SCOPE: &str = "pdf.page-tree";

/// How long one submission holds the page-tree scope; the release follows the submit at once.
pub const LOCK_TTL_MS: u64 = 30_000;

/// The model half of the adapter, as the session contracts call it.
pub trait DocSchema {
    /// The contract body that carries one change.
    fn body(&self, change: &PdfChange) -> Result<Body, AdapterError>;

    /// The change a sequenced entry carries.
    fn change(&self, body: &Body) -> Result<PdfChange, AdapterError>;

    /// The text a whole-string change addresses, when it is one of the two `Texts` properties.
    fn text_id(&self, change: &PdfChange) -> Option<TextId>;
}

impl DocSchema for PdfSchema {
    fn body(&self, change: &PdfChange) -> Result<Body, AdapterError> {
        // The bounds are enforced before serialising, so a locally built change fails where a
        // body read from the wire fails.
        change.check()?;
        let payload = serde_json::to_vec(&change.to_value()).map_err(|error| AdapterError::Invalid(error.to_string()))?;
        Ok(match change.class() {
            ChangeClass::Merge => Body::Crdt { kind: MERGE_KIND.to_owned(), payload },
            ChangeClass::Structural => Body::Command { scope: Scope::new(PAGE_TREE_SCOPE), payload },
        })
    }

    fn change(&self, body: &Body) -> Result<PdfChange, AdapterError> {
        let payload = match body {
            Body::Crdt { kind, payload } if kind == MERGE_KIND => payload,
            Body::Command { scope, payload } if scope.as_str() == PAGE_TREE_SCOPE => payload,
            Body::Crdt { kind, .. } => return Err(AdapterError::Unsupported(format!("the lock-free kind `{kind}`"))),
            Body::Command { scope, .. } => return Err(AdapterError::Unsupported(format!("the ordered scope `{scope}`"))),
            Body::Frame(_) => return Err(AdapterError::Unsupported("an opaque frame".to_owned())),
        };
        let value: Value = serde_json::from_slice(payload).map_err(|error| AdapterError::Invalid(error.to_string()))?;
        PdfChange::from_value(&value)
    }

    fn text_id(&self, change: &PdfChange) -> Option<TextId> {
        match change {
            PdfChange::SetAnnotationContents { name, .. } => Some(TextId::new(format!("text:annotation:{name}"))),
            PdfChange::SetFieldValue { name, .. } => Some(TextId::new(format!("text:field:{name}"))),
            _ => None,
        }
    }
}

/// The session half of the adapter: a participant joined through the live contract.
pub trait HubAdapter {
    fn document(&self) -> &DocumentId;

    fn session(&self) -> &SessionId;

    fn peer(&self) -> &Peer;

    fn access(&self) -> Access;

    fn sequence(&self) -> Sequence;

    /// Submit one change under this participant's role.
    fn submit(&mut self, change: PdfChange) -> Result<Sequence, AdapterError>;

    /// Apply one sequenced entry to a replica. A text operation is applied through `Texts` first,
    /// then the resolved string reaches the replica; a change entry is applied as before.
    fn apply_entry(&mut self, replica: &mut PdfAdapter, entry: &Entry) -> Result<(), AdapterError>;

    /// Replace a whole-string property through `Texts`. The edit becomes per-character
    /// operations, each sequenced as a lock-free body; the caller applies the returned entries to
    /// its own replica, and [`crate::text::inverse`] holds the operations that put it back.
    fn edit_text(&mut self, target: &TextTarget, from: &str, to: &str) -> Result<TextEdit, AdapterError>;

    /// Put a property back by submitting the inverse operations of an earlier [`TextEdit`].
    fn undo_text(&mut self, target: &TextTarget, inverse: &[TextOp]) -> Result<Vec<Entry>, AdapterError>;

    /// Read every named text back from the relay into a replica, so a late joiner shows the
    /// current comment bodies and field values. The count is what was refreshed.
    fn sync_texts(&mut self, replica: &mut PdfAdapter) -> Result<usize, AdapterError>;

    /// Publish ephemeral state; allowed without edit permission.
    fn publish(&self, kind: &str, payload: Vec<u8>) -> Result<(), AdapterError>;

    /// Everyone's latest presence.
    fn peers(&self) -> Result<Vec<PeerPresence>, AdapterError>;

    /// Read a whole-string property back through the contract's `Texts` surface.
    fn text(&self, change: &PdfChange) -> Result<Option<String>, AdapterError>;

    fn leave(&mut self) -> Result<(), AdapterError>;
}

/// A whole-string edit as it reached the relay.
#[derive(Clone, Debug)]
pub struct TextEdit {
    pub target: TextTarget,
    /// The sequenced lock-free entries, in order, that the author applies to its own replica.
    pub entries: Vec<Entry>,
    /// The operations that put the property back if nothing else changed (per-user undo).
    pub inverse: Vec<TextOp>,
}

/// A PDF participant joined through the RFC-0020 session contract.
pub struct PdfSession<H> {
    hub: Arc<H>,
    document: DocumentId,
    access: Access,
    joined: Joined,
    sequence: Sequence,
    /// The sequence `catch_up` asks after: what this session has read from the relay, which a
    /// local submission must not advance (a peer's entry before it would be skipped for good).
    cursor: Sequence,
    /// The sequences this session submitted itself. Their changes are already applied to its own
    /// replica, so `catch_up` steps over them instead of applying them twice.
    own: std::collections::BTreeSet<Sequence>,
    /// The replica the relay granted; every text element this session authors is named by it.
    replica: ReplicaId,
    /// The next element counter, so two edits of one text never reuse an identifier.
    next_text: u64,
    /// The operations this session published or applied, by text: the mirror the layout names
    /// characters from. The app never looks inside the engine's `TextState`.
    mirror: HashMap<TextId, Vec<TextOp>>,
}

impl<H: LiveSession + Presence + Texts> PdfSession<H> {
    /// Join a document. The relay grants the session, the replica and the tail the caller missed.
    pub fn join(hub: Arc<H>, document: DocumentId, display: &str, access: Access, resume: Join) -> Result<Self, AdapterError> {
        let request = JoinRequest { display: display.to_owned(), role: role(access), resume };
        let joined = hub.join(&document, &request).map_err(session_error)?;
        let (sequence, replica) = (joined.sequence, joined.replica);
        Ok(Self {
            hub,
            document,
            access,
            joined,
            sequence,
            cursor: sequence,
            own: std::collections::BTreeSet::new(),
            replica,
            next_text: 0,
            mirror: HashMap::new(),
        })
    }

    /// The entries the relay handed over at join, oldest first.
    pub fn tail(&self) -> &[Entry] {
        &self.joined.tail
    }

    /// Apply the join tail to a replica, then refresh the texts the tail does not journal; the
    /// count is what was replayed.
    pub fn replay(&mut self, replica: &mut PdfAdapter) -> Result<usize, AdapterError> {
        let tail = self.joined.tail.clone();
        for entry in &tail {
            self.apply_entry(replica, entry)?;
        }
        self.sync_texts(replica)?;
        Ok(tail.len())
    }

    /// Read what the relay accepted after this session's sequence. The in-process relay has no
    /// push channel, so a probe joins after the sequence and leaves at once; a transport with a
    /// push hands its entries to [`HubAdapter::apply_entry`] instead.
    pub fn catch_up(&mut self) -> Result<Vec<Entry>, AdapterError> {
        let request = JoinRequest { display: self.joined.peer.display.clone(), role: role(self.access), resume: Join::After(self.cursor) };
        let joined = self.hub.join(&self.document, &request).map_err(session_error)?;
        let tail = joined.tail.clone();
        let _ = LiveSession::leave(&*self.hub, &self.document, &joined.session);
        if let Some(last) = tail.last() {
            self.cursor = last.sequence;
        }
        // The cursor is what this session read, so the tail may hold this session's own entries
        // first (its replica applied them when they were submitted): drop exactly those, never the
        // entries before them.
        Ok(tail.into_iter().filter(|entry| !self.own.remove(&entry.sequence)).collect())
    }

    /// The operations this session knows for a text, as they were published or applied.
    pub fn mirror(&self, text: &TextId) -> &[TextOp] {
        self.mirror.get(text).map(Vec::as_slice).unwrap_or_default()
    }

    /// The counter the next authored element takes; a test asserts it only grows.
    pub fn next_element(&self) -> u64 {
        self.next_text
    }

    /// A viewer is refused before any relay call, and a commenter may address only an annotation.
    fn writable(&self, target: &TextTarget) -> Result<(), AdapterError> {
        if !self.access.may_edit(target) {
            return Err(AdapterError::Forbidden);
        }
        Ok(())
    }

    /// Submit the operations one by one and apply each through the relay's `Texts` engine — the
    /// same surface a replica reads the resolved text back from. The entries are what the room
    /// broadcasts, so the author applies them like any other replica.
    fn publish_ops(&mut self, target: &TextTarget, ops: &[TextOp]) -> Result<Vec<Entry>, AdapterError> {
        let id = target.text_id();
        let mut entries = Vec::with_capacity(ops.len());
        for op in ops {
            let body = TextBody { target: target.clone(), op: *op }.body();
            let sequence = self.hub.submit(&self.document, &self.joined.session, body.clone()).map_err(session_error)?;
            self.hub.apply(&self.document, &id, op).map_err(text_error)?;
            self.mirror.entry(id.clone()).or_default().push(*op);
            entries.push(Entry { sequence, body });
        }
        for entry in &entries {
            self.own.insert(entry.sequence);
        }
        if let Some(last) = entries.last() {
            self.sequence = last.sequence;
        }
        Ok(entries)
    }

    /// Create the text behind a whole-string change, if it is one.
    pub fn create_text(&self, change: &PdfChange) -> Result<Option<TextId>, AdapterError> {
        let Some(id) = PdfSchema.text_id(change) else { return Ok(None) };
        self.hub.create(&self.document, &id).map_err(text_error)?;
        Ok(Some(id))
    }

    /// The interface's room: the join's participant and every peer's latest ephemeral state.
    ///
    /// This is the live feed `PresenceView` draws; nothing on it touches the document, and a
    /// view-only session reads it like any other.
    pub fn room(&self) -> Result<Room, AdapterError> {
        let snapshot = self.hub.snapshot(&self.document).map_err(presence_error)?;
        Ok(presence::room(&self.joined.peer, self.access, &snapshot))
    }

    /// Publish the page this reader is on. Latest-wins, never journaled.
    pub fn publish_page(&self, page: usize) -> Result<(), AdapterError> {
        self.publish(PAGE_KIND, page.to_string().into_bytes())
    }

    /// Publish this reader's selection, or `None` to clear it.
    pub fn publish_selection(&self, selection: Option<&PageSelection>) -> Result<(), AdapterError> {
        match selection {
            Some(selection) => self.publish(SELECTION, selection.to_payload()),
            None => self.publish(SELECTION, b"null".to_vec()),
        }
    }
}

impl<H: LiveSession + Presence + Texts> HubAdapter for PdfSession<H> {
    fn document(&self) -> &DocumentId {
        &self.document
    }

    fn session(&self) -> &SessionId {
        &self.joined.session
    }

    fn peer(&self) -> &Peer {
        &self.joined.peer
    }

    fn access(&self) -> Access {
        self.access
    }

    fn sequence(&self) -> Sequence {
        self.sequence
    }

    fn submit(&mut self, change: PdfChange) -> Result<Sequence, AdapterError> {
        if !self.access.may_change(&change) {
            return Err(AdapterError::Forbidden);
        }
        if matches!(&change, PdfChange::SetAnnotationContents { .. } | PdfChange::SetFieldValue { .. }) {
            return Err(AdapterError::Unsupported("a whole-string property travels as `Texts` operations; use `edit_text`".to_owned()));
        }
        let body = PdfSchema.body(&change)?;
        let sequence = match body {
            Body::Command { scope, payload } => {
                self.hub.acquire(&self.document, &self.joined.session, &scope, LOCK_TTL_MS).map_err(session_error)?;
                let submitted = self.hub.submit(&self.document, &self.joined.session, Body::Command { scope: scope.clone(), payload });
                let released = self.hub.release(&self.document, &self.joined.session, &scope);
                let sequence = submitted.map_err(session_error)?;
                released.map_err(session_error)?;
                sequence
            }
            other => self.hub.submit(&self.document, &self.joined.session, other).map_err(session_error)?,
        };
        self.sequence = sequence;
        // `self.cursor` stays where the last read stopped: a peer whose entry was sequenced before
        // this submission is still delivered by the next `catch_up`, and this submission is
        // already applied here, so `own` names it for the tail to step over.
        self.own.insert(sequence);
        Ok(sequence)
    }

    fn apply_entry(&mut self, replica: &mut PdfAdapter, entry: &Entry) -> Result<(), AdapterError> {
        if let Some(edit) = TextBody::from_body(&entry.body)? {
            let id = edit.target.text_id();
            // The engine behind `Texts` merges the operation, in any order and on a repeat; the
            // replica then writes the string the relay now holds, never the operation itself.
            self.hub.apply(&self.document, &id, &edit.op).map_err(text_error)?;
            self.mirror.entry(id.clone()).or_default().push(edit.op);
            let value = self.hub.text(&self.document, &id).map_err(text_error)?;
            return replica.apply(edit.target.resolved(value)).map(|_| ());
        }
        let change = PdfSchema.change(&entry.body)?;
        replica.apply(change).map(|_| ())
    }

    fn edit_text(&mut self, target: &TextTarget, from: &str, to: &str) -> Result<TextEdit, AdapterError> {
        self.writable(target)?;
        let id = target.text_id();
        self.hub.create(&self.document, &id).map_err(text_error)?;
        let held = self.hub.text(&self.document, &id).map_err(text_error)?;
        let known = self.mirror.get(&id).cloned().unwrap_or_default();
        let mut before = text::layout(&known);
        let mut ops = Vec::new();
        // A fresh text is seeded with the value the document already shows; a text the relay
        // holds must be one this session saw, or it cannot name the characters an edit deletes.
        if held.is_empty() && before.is_empty() && !from.is_empty() {
            let (seed, next) = text::seed(from, self.replica, self.next_text);
            self.next_text = next;
            before = text::layout(&seed);
            ops.extend(seed);
        }
        let base: String = before.iter().map(|(_, text)| *text).collect();
        if base != from {
            return Err(AdapterError::Invalid(format!("the text `{id}` reads {base:?}, not the value {from:?} this edit starts from")));
        }
        let (edit, next) = text::diff(&before, to, self.replica, self.next_text);
        self.next_text = next;
        let after: Vec<TextOp> = known.iter().chain(ops.iter()).chain(edit.iter()).copied().collect();
        let (inverse, next) = text::inverse(&before, &text::layout(&after), self.replica, self.next_text);
        self.next_text = next;
        ops.extend(edit);
        let entries = self.publish_ops(target, &ops)?;
        Ok(TextEdit { target: target.clone(), entries, inverse })
    }

    fn undo_text(&mut self, target: &TextTarget, inverse: &[TextOp]) -> Result<Vec<Entry>, AdapterError> {
        self.writable(target)?;
        let id = target.text_id();
        self.hub.create(&self.document, &id).map_err(text_error)?;
        self.publish_ops(target, inverse)
    }

    fn sync_texts(&mut self, replica: &mut PdfAdapter) -> Result<usize, AdapterError> {
        let view = replica.view();
        let mut targets: Vec<(TextTarget, Option<String>)> = view
            .annotations
            .iter()
            .filter_map(|annotation| {
                let name = annotation.name.clone()?;
                Some((TextTarget::Annotation(name), annotation.contents.clone()))
            })
            .collect();
        targets.extend(view.fields.iter().map(|field| (TextTarget::Field(field.name.clone()), field.value.clone())));
        let mut synced = 0;
        for (target, current) in targets {
            let id = target.text_id();
            match self.hub.text(&self.document, &id) {
                Ok(value) if current.as_deref() != Some(value.as_str()) => {
                    replica.apply(target.resolved(value))?;
                    synced += 1;
                }
                Ok(_) => {}
                Err(TextError::Unknown) => {}
                Err(error) => return Err(text_error(error)),
            }
        }
        Ok(synced)
    }

    fn publish(&self, kind: &str, payload: Vec<u8>) -> Result<(), AdapterError> {
        self.hub.publish(&self.document, &self.joined.session, kind, payload).map_err(presence_error)
    }

    fn peers(&self) -> Result<Vec<PeerPresence>, AdapterError> {
        self.hub.snapshot(&self.document).map_err(presence_error)
    }

    fn text(&self, change: &PdfChange) -> Result<Option<String>, AdapterError> {
        let Some(id) = PdfSchema.text_id(change) else { return Ok(None) };
        self.hub.text(&self.document, &id).map(Some).map_err(text_error)
    }

    fn leave(&mut self) -> Result<(), AdapterError> {
        LiveSession::leave(&*self.hub, &self.document, &self.joined.session).map_err(session_error)
    }
}

fn role(access: Access) -> Role {
    match access {
        Access::View => Role::View,
        Access::Comment => Role::Comment,
        Access::Edit => Role::Edit,
    }
}

fn session_error(error: SessionError) -> AdapterError {
    match error {
        SessionError::ReadOnly => AdapterError::Forbidden,
        SessionError::Locked { scope, holder } => AdapterError::Conflict(format!("scope {scope} is locked by {holder}")),
        SessionError::LockRequired(scope) => AdapterError::Conflict(format!("scope {scope} must be locked first")),
        SessionError::SequenceAhead => AdapterError::Conflict("the relay sequence is behind the join".to_owned()),
        other => AdapterError::Live(other.to_string()),
    }
}

fn presence_error(error: PresenceError) -> AdapterError {
    AdapterError::Live(error.to_string())
}

fn text_error(error: TextError) -> AdapterError {
    AdapterError::Live(error.to_string())
}
