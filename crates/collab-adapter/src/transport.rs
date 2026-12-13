//! The app-side room driver: one joined session, its cadence, and the page it last published.
//!
//! Increments 1.9 and the presence pane gave the app a room to draw; the pane still took that
//! room from a value the caller assembled. This is the seam between a live session and the
//! interface: [`RoomPump`] owns a [`RoomFeed`], publishes the reader's page when it turns and reads
//! everyone's latest presence on a fixed interval. It is time-free — the caller passes the elapsed
//! time — so the same driver runs on the desktop and in the browser, and the tests do not sleep.
//!
//! Nothing here is a protocol: the feed is `PdfSession` over `craft_live`, and the page and
//! selection kinds are the ones [`crate::presence`] already fixes. A single-user document has no
//! pump and its [`crate::presence::PresenceView`] draws nothing, exactly as before.

use std::time::Duration;

use craft_live::{Presence, Session as LiveSession, Texts};

use crate::apply::AdapterError;
use crate::hub::{HubAdapter, PdfSession};
use crate::presence::{PageSelection, Room, RoomPeer};

/// How often the room is read when the reader's page has not moved.
///
/// Presence is ephemeral and never journaled, so a quarter of a second is fresh enough for the
/// participants row and cheap enough to poll without a push transport.
pub const ROOM_INTERVAL: Duration = Duration::from_millis(250);

/// What a joined session offers the driver. `PdfSession` implements it over `craft_live`; a test
/// may stand in its own relay behind the same three calls.
pub trait RoomFeed {
    /// The local participant, as the join named it: the row's own line before the first read.
    fn local(&self) -> RoomPeer;

    /// Everybody's latest presence, the local participant excluded.
    fn read_room(&self) -> Result<Room, AdapterError>;

    /// Publish the page this reader is on, latest-wins and never journaled.
    fn publish_page(&self, page: usize) -> Result<(), AdapterError>;

    /// Publish this reader's selection, or `None` to clear it.
    fn publish_selection(&self, selection: Option<&PageSelection>) -> Result<(), AdapterError>;
}

impl<H: LiveSession + Presence + Texts> RoomFeed for PdfSession<H> {
    fn local(&self) -> RoomPeer {
        RoomPeer::new(self.peer().id.as_str().to_owned(), self.peer().display.clone(), self.access())
    }

    fn read_room(&self) -> Result<Room, AdapterError> {
        PdfSession::room(self)
    }

    fn publish_page(&self, page: usize) -> Result<(), AdapterError> {
        PdfSession::publish_page(self, page)
    }

    fn publish_selection(&self, selection: Option<&PageSelection>) -> Result<(), AdapterError> {
        PdfSession::publish_selection(self, selection)
    }
}

/// What one tick did.
#[derive(Debug, Default)]
pub struct Step {
    /// The page just published, when the reader turned to a page the room had not seen.
    pub published: Option<usize>,
    /// The room when the read interval elapsed, or why it could not be read. A failed page
    /// publish is reported here too, so the pane can say why instead of claiming `Live`.
    pub room: Option<Result<Room, AdapterError>>,
}

/// The live room of one open document: a joined session, its read cadence and the last page it
/// announced.
pub struct RoomPump {
    feed: Box<dyn RoomFeed>,
    since_room: Duration,
    page: Option<usize>,
}

impl RoomPump {
    /// Drive `feed`. The first tick reads the room at once, because `since_room` starts due.
    pub fn new(feed: Box<dyn RoomFeed>) -> Self {
        Self { feed, since_room: ROOM_INTERVAL, page: None }
    }

    /// The local participant the pane shows before the first room is read.
    pub fn local(&self) -> RoomPeer {
        self.feed.local()
    }

    /// Advance by `elapsed`: publish `page` if the reader turned a page, and read the room when
    /// the interval is due. Publishing is skipped when the page is unchanged, so presence stays
    /// a change feed rather than a per-frame message.
    pub fn tick(&mut self, elapsed: Duration, page: usize) -> Step {
        self.since_room = self.since_room.saturating_add(elapsed);
        let due = self.since_room >= ROOM_INTERVAL;
        if due {
            self.since_room = Duration::ZERO;
        }
        let mut step = Step::default();
        if self.page != Some(page) {
            match self.feed.publish_page(page) {
                Ok(()) => {
                    self.page = Some(page);
                    step.published = Some(page);
                }
                Err(error) => {
                    step.room = Some(Err(error));
                    return step;
                }
            }
        }
        if due {
            step.room = Some(self.feed.read_room());
        }
        step
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use craft_live::{DocumentId, Join, MockHub};

    use crate::apply::Access;

    use super::*;

    fn session(hub: &Arc<MockHub>, display: &str) -> PdfSession<MockHub> {
        PdfSession::join(Arc::clone(hub), DocumentId::new("transport"), display, Access::Edit, Join::New).expect("the session joins")
    }

    #[test]
    fn the_pump_reads_the_room_on_its_cadence_and_publishes_a_page_turn_once() {
        let hub = Arc::new(MockHub::new());
        let mut pump = RoomPump::new(Box::new(session(&hub, "ada")));
        let bo = session(&hub, "bo");
        bo.publish_page(3).expect("bo's page publishes");

        // The first tick announces the reader's page and reads the room at once.
        let step = pump.tick(Duration::ZERO, 0);
        assert_eq!(step.published, Some(0));
        let room = step.room.expect("the first tick reads").expect("the room reads");
        assert_eq!(room.me.name, "ada");
        assert_eq!(room.peers.iter().map(|peer| peer.name.as_str()).collect::<Vec<_>>(), vec!["bo"]);
        assert_eq!(room.peers[0].page, Some(3));

        // Inside the interval nothing is re-published and nothing is read.
        let step = pump.tick(Duration::from_millis(10), 0);
        assert!(step.published.is_none() && step.room.is_none());

        // Turning the page publishes once; the peer's room sees the new page.
        let step = pump.tick(Duration::from_millis(10), 1);
        assert_eq!(step.published, Some(1));
        assert_eq!(bo.room().expect("the peer's room reads").peers[0].page, Some(1));

        // The same page again is not announced.
        let step = pump.tick(Duration::from_millis(10), 1);
        assert!(step.published.is_none());

        // The interval elapsing reads the room again.
        let step = pump.tick(ROOM_INTERVAL, 1);
        assert!(step.room.is_some());
    }
}
