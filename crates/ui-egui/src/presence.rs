//! Who else is in the document, and what the shared session lets this reader do.
//!
//! This is the presence/UX half of the RFC-0020 adapter (`docs/collab/adapters.md` §2), app-side
//! and protocol-free. A live session hands its ephemeral, never-journaled presence here: each
//! peer's display name, role, page and the rectangles that peer has selected, in the page's own
//! view-space points. Nothing on this surface edits the document; a writer's operations are the
//! adapter's business.
//!
//! The default is a reader alone: [`PresenceView::single`] has no local participant, so the
//! participants row draws nothing and [`paint_remote`] returns before touching the page. A
//! single-user document therefore looks and behaves exactly as it did before this module existed.
//! A peer colour comes from the identifier through [`craft_ui::presence::colour_for`], the same
//! function the shared badge uses, so a cursor and its badge agree without passing state.

use craft::pages::ui::PlacedPage;
use egui::accesskit::Role as A11yRole;
use egui::{Align, Color32, FontId, Layout, Rect, RichText, Sense, Stroke, Ui, UiBuilder, pos2, vec2};

use crate::canvas::PageXform;

/// What a person is allowed to do in the room. Server-enforced: this is the label and the gate
/// the interface shows, never the authority (RFC-0020 surface 6).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    /// Sees the document and everyone's presence; changes nothing.
    Viewer,
    /// Annotates and fills forms; the page tree stays untouched.
    Commenter,
    /// Changes everything, pages included.
    Editor,
    /// Everything, and the session's lifecycle. A single-user document is its owner's.
    #[default]
    Owner,
}

impl Role {
    /// The English source string, a catalog key.
    pub fn key(self) -> &'static str {
        match self {
            Role::Viewer => "Viewer",
            Role::Commenter => "Commenter",
            Role::Editor => "Editor",
            Role::Owner => "Owner",
        }
    }

    /// The role as the interface names it.
    pub fn label(self) -> &'static str {
        crate::i18n::t(self.key())
    }

    /// Whether this role may change the document at all.
    pub fn can_edit(self) -> bool {
        matches!(self, Role::Editor | Role::Owner)
    }

    /// Whether this role may add annotations and form values.
    pub fn can_comment(self) -> bool {
        !matches!(self, Role::Viewer)
    }
}

/// A selection on one page, in that page's view-space points (`x0, y0, x1, y1`, y down). A text
/// selection is a list of line rectangles, as the branch's geometric model carries it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection {
    /// 0-based page index, as the adapter addresses pages.
    pub page: usize,
    /// The selected rectangles on that page, in view space.
    pub rects: Vec<[f32; 4]>,
}

/// A caret on one page, in that page's view-space points (x, y, y down): where a peer is about to
/// write. Unlike a selection a caret marks a point, so a reader with nothing selected still shows
/// one (increment 1.33).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Caret {
    /// 0-based page index, as the adapter addresses pages.
    pub page: usize,
    /// The top-left point of the caret's line, in view space.
    pub offset: [f32; 2],
}

/// Somebody else in the document right now.
#[derive(Clone, Debug, PartialEq)]
pub struct Peer {
    /// The session's identifier for the person; the source of their colour.
    pub id: String,
    /// A display name, never an identity.
    pub name: String,
    /// What they may do here.
    pub role: Role,
    /// Their current page, 0-based.
    pub page: usize,
    /// What they have selected, when the session reports it.
    pub selection: Option<Selection>,
    /// Where their caret sits, when the session reports it.
    pub caret: Option<Caret>,
}

impl Peer {
    /// A peer with nothing selected.
    pub fn new(id: impl Into<String>, name: impl Into<String>, role: Role, page: usize) -> Self {
        Peer { id: id.into(), name: name.into(), role, page, selection: None, caret: None }
    }

    /// This peer's colour, shared with the badge the framework draws.
    pub fn colour(&self) -> Color32 {
        craft_ui::presence::colour_for(&self.id)
    }
}

/// The interface role a contract access grants. The relay decides the access; this only names it.
pub(crate) fn role_of(access: pdfcraft_collab_adapter::Access) -> Role {
    match access {
        pdfcraft_collab_adapter::Access::View => Role::Viewer,
        pdfcraft_collab_adapter::Access::Comment => Role::Commenter,
        pdfcraft_collab_adapter::Access::Edit => Role::Editor,
    }
}

/// A participant of the live room (`pdfcraft_collab_adapter::RoomPeer`) as the pane draws it.
/// A peer that has published no page yet shows the first page: the row's number is cosmetic, the
/// page it names is the last one the session carried.
fn peer_of(peer: &pdfcraft_collab_adapter::RoomPeer) -> Peer {
    Peer {
        id: peer.id.clone(),
        name: peer.name.clone(),
        role: role_of(peer.access),
        page: peer.page.unwrap_or(0),
        selection: peer.selection.as_ref().map(|selection| Selection { page: selection.page, rects: selection.rects.clone() }),
        caret: peer.caret.as_ref().map(|caret| Caret { page: caret.page, offset: caret.offset }),
    }
}

/// The room's other participants as the pane draws them: the same mapping [`PresenceView::sync_room`]
/// uses, for a caller that feeds the peers on its own (the page's client of a hosted room).
pub fn peers_of(room: &pdfcraft_collab_adapter::Room) -> Vec<Peer> {
    room.peers.iter().map(peer_of).collect()
}

/// The local participant: who is reading this document and what they may do.
#[derive(Clone, Debug, PartialEq)]
pub struct Local {
    pub id: String,
    pub name: String,
    pub role: Role,
    /// Their current page, 0-based.
    pub page: usize,
}

/// How the live connection is doing. `Offline` is also the local, single-user state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SyncState {
    /// No live session.
    #[default]
    Offline,
    /// A session is being established.
    Connecting,
    /// Connected and receiving everyone's presence.
    Live,
    /// The last connection failed; the text says why.
    Error(String),
}

/// The presence surface of one open document.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PresenceView {
    me: Option<Local>,
    peers: Vec<Peer>,
    sync: SyncState,
}

impl PresenceView {
    /// A reader alone: no row, no remote paint, no status line.
    pub fn single() -> Self {
        Self::default()
    }

    /// Join a live room as `name` with `role`. The session is not connected yet.
    pub fn join(name: impl Into<String>, role: Role) -> Self {
        PresenceView { me: Some(Local { id: "local".to_owned(), name: name.into(), role, page: 0 }), peers: Vec::new(), sync: SyncState::Connecting }
    }

    /// Whether a live room is in play. A single-user document is not.
    pub fn is_shared(&self) -> bool {
        self.me.is_some()
    }

    /// The local participant, when the document is in a shared room.
    pub fn me(&self) -> Option<&Local> {
        self.me.as_ref()
    }

    /// Everybody else, as the session last reported them.
    pub fn peers(&self) -> &[Peer] {
        &self.peers
    }

    /// The connection's state.
    pub fn sync(&self) -> &SyncState {
        &self.sync
    }

    /// Replace the room's other participants. Their selections travel with them; nothing is journaled.
    pub fn set_peers(&mut self, peers: Vec<Peer>) {
        self.peers = peers;
    }

    /// Report the connection's state.
    pub fn set_sync(&mut self, sync: SyncState) {
        self.sync = sync;
    }

    /// Fill the pane from a joined session's room (`PdfSession::room`): the peers, each one's
    /// latest page and selection, and the connection as `Live`. The local identity and page come
    /// from the join; the local role stays what the app granted, never what a snapshot implies.
    ///
    /// This is the live feed: a room that fails to read takes [`PresenceView::sync_failed`], so
    /// the row says why instead of showing a stale `Live`.
    pub fn sync_room(&mut self, room: &pdfcraft_collab_adapter::Room) {
        let Some(me) = &mut self.me else { return };
        me.id = room.me.id.clone();
        me.name = room.me.name.clone();
        if let Some(page) = room.me.page {
            me.page = page;
        }
        self.set_peers(room.peers.iter().map(peer_of).collect());
        self.set_sync(SyncState::Live);
    }

    /// The relay could not hand the room over; the row carries the reason.
    pub fn sync_failed(&mut self, error: impl Into<String>) {
        self.set_sync(SyncState::Error(error.into()));
    }

    /// The page's client link changed (increment 1.32): a socket that is opening reads
    /// `Connecting`, a joined room `Live`, and a closed one the close frame's reason — a revoked
    /// session names itself there instead of showing a stale `Live`.
    pub fn set_client_link(&mut self, link: &pdfcraft_collab_adapter::ClientLink) {
        self.set_sync(match link {
            pdfcraft_collab_adapter::ClientLink::Connecting => SyncState::Connecting,
            pdfcraft_collab_adapter::ClientLink::Open => SyncState::Live,
            pdfcraft_collab_adapter::ClientLink::Down { reason } => {
                SyncState::Error(reason.clone().unwrap_or_else(|| crate::i18n::t("the room's connection closed").to_owned()))
            }
        });
    }

    /// The local reader's page changed. A single-user view ignores it.
    pub fn set_page(&mut self, page: usize) {
        if let Some(me) = &mut self.me {
            me.page = page;
        }
    }

    /// The local reader's role changed (the server refused or granted an edit, or the cabinet
    /// revoked access). A single-user view is its owner's.
    pub fn set_role(&mut self, role: Role) {
        if let Some(me) = &mut self.me {
            me.role = role;
        }
    }

    /// The local reader's role, `None` when alone.
    pub fn role(&self) -> Option<Role> {
        self.me.as_ref().map(|me| me.role)
    }

    /// Whether the local reader may change the document. Alone, the answer is yes, as before.
    pub fn can_edit(&self) -> bool {
        self.me.as_ref().is_none_or(|me| me.role.can_edit())
    }

    /// Whether the local reader may annotate. Alone, the answer is yes, as before.
    pub fn can_comment(&self) -> bool {
        self.me.as_ref().is_none_or(|me| me.role.can_comment())
    }

    /// The mark the row shows a restricted reader: [`Role::Viewer`] and [`Role::Commenter`] may not
    /// touch the page tree, and the interface says so before a click is refused.
    pub fn restriction(&self) -> Option<&'static str> {
        match self.me.as_ref()?.role {
            Role::Viewer => Some(crate::i18n::t("View only")),
            Role::Commenter => Some(crate::i18n::t("Comment only")),
            Role::Editor | Role::Owner => None,
        }
    }
}

/// The participants row above the Comments panel: who is here, their role and page, the
/// connection's state, and the local reader's restriction when there is one.
///
/// Draws nothing at all in a single-user document; the Comments panel keeps the height and the
/// layout it had. A peer's row is a focusable list item: clicking it, or Enter/Space while it has
/// focus, answers that peer's page for the caller to show (increment 1.42). The local row is a
/// plain item — there is nowhere to jump for yourself.
pub fn participants_row(ui: &mut Ui, presence: &PresenceView) -> Option<usize> {
    let me = presence.me()?;
    let heading = crate::i18n::t("Participants");
    let mut jump = None;
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(heading).strong());
        ui.label(RichText::new((presence.peers().len() + 1).to_string()).weak());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(mark) = presence.restriction() {
                ui.label(RichText::new(mark).small().strong());
            }
            sync_indicator(ui, presence.sync());
        });
    });
    ui.scope_builder(UiBuilder::new().id_salt("presence-participants").accessibility_role(A11yRole::List).accessibility_label(heading), |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        // A participant row is one control, not selectable text: otherwise a click on the name
        // lands on the label's own click sense instead of the row.
        ui.style_mut().interaction.selectable_labels = false;
        participant(ui, &me.id, &me.name, me.role, me.page, true);
        for peer in presence.peers() {
            if let Some(page) = participant(ui, &peer.id, &peer.name, peer.role, peer.page, false) {
                jump = jump.or(Some(page));
            }
        }
    });
    ui.add_space(4.0);
    ui.separator();
    jump
}

/// One person's row: a colour dot, a name, their role and page. The row is a list item named by
/// the person, so a screen reader can announce the list and each participant. A peer's row also
/// senses clicks (and is focusable, so Tab reaches it and Enter or Space activates it); it answers
/// its page when activated. The local row is not interactive.
fn participant(ui: &mut Ui, id: &str, name: &str, role: Role, page: usize, me: bool) -> Option<usize> {
    let mut builder = UiBuilder::new().id_salt(("presence-participant", id)).accessibility_role(A11yRole::ListItem).accessibility_label(name);
    if !me {
        builder = builder.sense(Sense::click());
    }
    let background = (!me).then(|| ui.painter().add(egui::Shape::Noop));
    let response = ui
        .scope_builder(builder, |ui| {
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 4.0, craft_ui::presence::colour_for(id));
                ui.label(RichText::new(name).strong());
                if me {
                    ui.label(RichText::new(crate::i18n::t("(you)")).weak());
                }
                ui.label(RichText::new(role.label()).weak());
                ui.label(RichText::new(page_label(page)).weak());
            });
        })
        .response;
    response.widget_info(|| egui::WidgetInfo::labeled(A11yRole::ListItem, true, name.to_owned()));
    if me {
        return None;
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if let Some(background) = background
        && (response.hovered() || response.has_focus())
    {
        let fill = if response.has_focus() { ui.visuals().selection.bg_fill.gamma_multiply(0.35) } else { ui.visuals().widgets.hovered.bg_fill };
        ui.painter().set(background, egui::Shape::rect_filled(response.rect.expand(2.0), 3.0, fill));
    }
    response.clicked().then_some(page)
}

/// "Page 7" for a 0-based page index.
fn page_label(page: usize) -> String {
    let number = (page + 1).to_string();
    crate::i18n::fmt(crate::i18n::t("Page {n}"), &[("n", &number)])
}

/// The connection's state as a line with a coloured dot, announced as a status.
pub fn sync_indicator(ui: &mut Ui, sync: &SyncState) {
    let (text, colour) = match sync {
        SyncState::Offline => (crate::i18n::t("Offline").to_owned(), Color32::from_rgb(128, 128, 128)),
        SyncState::Connecting => (crate::i18n::t("Connecting…").to_owned(), Color32::from_rgb(190, 140, 40)),
        SyncState::Live => (crate::i18n::t("Live").to_owned(), Color32::from_rgb(46, 160, 67)),
        SyncState::Error(why) => {
            let text = crate::i18n::fmt(crate::i18n::t("Sync error: {why}"), &[("why", why)]);
            (text, Color32::from_rgb(200, 60, 60))
        }
    };
    ui.scope_builder(UiBuilder::new().id_salt("presence-sync").accessibility_role(A11yRole::Status).accessibility_label(text.clone()), |ui| {
        ui.horizontal(|ui| {
            let (dot, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
            ui.painter().circle_filled(dot.center(), 4.0, colour);
            ui.label(RichText::new(&text).small());
        });
    });
}

/// Paint every peer's selection and caret on the page they belong to: a tinted, outlined
/// rectangle with the peer's name over the first line, and a thin line where their caret sits. A
/// single-user document paints nothing.
///
/// The rectangles and the caret point are view-space points, so the page's own `/Rotate`, the
/// view's rotation and the zoom all come from [`PageXform`]; nothing here stores screen
/// coordinates between passes.
///
/// Each painted caret also gets an accessibility note at its own place (increment 1.39), so a
/// screen reader reading the page meets "Cy's caret on page 2" instead of a silent line. The note
/// is a plain label, not a live region: a caret moves as its owner types, and a status node would
/// speak on every keystroke.
pub fn paint_remote(ui: &mut Ui, pages: &[PlacedPage], rotation: u16, sizes: &[(f32, f32)], presence: &PresenceView) {
    if !presence.is_shared() {
        return;
    }
    let painter = ui.painter().clone();
    for peer in presence.peers() {
        let colour = peer.colour();
        if let Some(selection) = peer.selection.as_ref()
            && let Some(placed) = pages.iter().find(|p| p.page == selection.page)
            && let Some(size) = sizes.get(selection.page).copied()
        {
            let xf = PageXform::of(placed, rotation, size);
            let rects = selection_rects(&xf, placed.rect, selection);
            if let Some(first) = rects.first() {
                peer_tag(&painter, placed, *first, &peer.name, colour);
            }
            for screen in rects {
                painter.rect_filled(screen, 2.0, colour.gamma_multiply(0.18));
                painter.rect_stroke(screen, 2.0, Stroke::new(1.0, colour), egui::StrokeKind::Inside);
            }
        }
        if let Some(caret) = peer.caret.as_ref()
            && let Some(placed) = pages.iter().find(|p| p.page == caret.page)
            && let Some(size) = sizes.get(caret.page).copied()
        {
            let xf = PageXform::of(placed, rotation, size);
            if let Some(screen) = caret_rect(&xf, placed.rect, caret) {
                peer_tag(&painter, placed, screen, &peer.name, colour);
                painter.rect_filled(screen, 0.0, colour);
                caret_note_at(ui, &peer.name, &peer.id, caret.page, screen);
            }
        }
    }
}

/// The phrase a screen reader reads for a peer's caret. A catalog key like the rest of this
/// module's text; a missing translation falls back to the English source.
fn caret_note(name: &str, page: usize) -> String {
    let number = (page + 1).to_string();
    crate::i18n::fmt(crate::i18n::t("{name}'s caret on page {n}"), &[("name", name), ("n", &number)])
}

/// Put a peer's caret in the accessibility tree where it is painted: a label node over the caret
/// line, named by the peer and the page, carrying the caret's screen bounds. Nothing is drawn and
/// nothing takes a click; a screen reader only reads it when its reading cursor reaches it.
fn caret_note_at(ui: &mut Ui, name: &str, id: &str, page: usize, at: Rect) {
    let text = caret_note(name, page);
    let response = ui
        .scope_builder(
            UiBuilder::new().id_salt(("remote-caret", id)).max_rect(at).accessibility_role(A11yRole::Label).accessibility_label(text.clone()),
            |ui| ui.allocate_space(at.size()),
        )
        .response;
    // The scoped node starts with a role and a label; a widget info gives it the caret's bounds,
    // which is where a screen reader's reading cursor finds it.
    response.widget_info(|| egui::WidgetInfo::labeled(A11yRole::Label, true, text.clone()));
}

/// Where a peer's caret lands on the screen for a placed page: a line one point wide and a text
/// line tall, clipped to the page. `None` when the point is off the page.
fn caret_rect(xf: &PageXform, page_rect: Rect, caret: &Caret) -> Option<Rect> {
    let [x, y] = caret.offset;
    let rect = xf.view_rect([x, y, x + 1.0, y + CARET_POINTS]).intersect(page_rect);
    (rect.width() > 0.0 && rect.height() > 0.0).then_some(rect)
}

/// How tall a caret is drawn, in the page's view-space points: one text line.
const CARET_POINTS: f32 = 14.0;

/// The peer's name over (or under) the first rectangle of their selection, kept on the page.
fn peer_tag(painter: &egui::Painter, placed: &PlacedPage, anchor: Rect, name: &str, colour: Color32) {
    let galley = painter.layout_no_wrap(name.to_owned(), FontId::proportional(11.0), Color32::WHITE);
    let size = galley.size() + vec2(8.0, 2.0);
    let mut at = pos2(anchor.left(), anchor.top() - size.y - 2.0);
    if at.y < placed.rect.top() {
        at.y = anchor.bottom() + 2.0;
    }
    at.x = at.x.clamp(placed.rect.left(), (placed.rect.right() - size.x).max(placed.rect.left()));
    at.y = at.y.clamp(placed.rect.top(), (placed.rect.bottom() - size.y).max(placed.rect.top()));
    let tag = Rect::from_min_size(at, size);
    painter.rect_filled(tag, 3.0, colour);
    painter.galley(tag.min + vec2(4.0, 1.0), galley, Color32::WHITE);
}

/// Where a selection's rectangles land on the screen for a placed page. Exposed for tests: the
/// paint path itself has no other reader.
fn selection_rects(xf: &PageXform, page_rect: Rect, selection: &Selection) -> Vec<Rect> {
    selection.rects.iter().map(|r| xf.view_rect(*r).intersect(page_rect)).filter(|r| r.width() > 0.0 && r.height() > 0.0).collect()
}

/// A remote selection's caret, when one is reported, as a thin rectangle in view space.
impl Selection {
    /// The selection as a caret at `at`, for a peer whose selection is a point.
    pub fn caret(page: usize, at: [f32; 2]) -> Selection {
        Selection { page, rects: vec![[at[0], at[1], at[0] + 1.0, at[1] + 14.0]] }
    }
}

#[cfg(test)]
mod tests {
    use egui::Pos2;
    use egui::accesskit::Role as A11y;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    fn room() -> PresenceView {
        let mut view = PresenceView::join("Ada", Role::Editor);
        view.set_sync(SyncState::Live);
        view.set_peers(vec![
            Peer::new("bob", "Bob", Role::Viewer, 2),
            Peer {
                id: "cy".to_owned(),
                name: "Cy".to_owned(),
                role: Role::Commenter,
                page: 0,
                selection: Some(Selection { page: 0, rects: vec![[10.0, 20.0, 60.0, 40.0]] }),
                caret: Some(Caret { page: 0, offset: [70.0, 20.0] }),
            },
        ]);
        view
    }

    #[test]
    fn single_user_draws_no_presence_ui() {
        let mut h = Harness::new_ui_state(
            |ui, view: &mut PresenceView| {
                let _ = participants_row(ui, view);
            },
            PresenceView::single(),
        );
        h.run();
        assert!(h.query_by_role(A11y::List).is_none(), "no list without a room");
        assert!(h.query_by_label("Participants").is_none());
    }

    #[test]
    fn participants_are_a_named_list_with_roles() {
        let mut h = Harness::new_ui_state(
            |ui, view: &mut PresenceView| {
                let _ = participants_row(ui, view);
            },
            room(),
        );
        h.run();
        let list = h.get_by_role_and_label(A11y::List, "Participants");
        assert_eq!(list.query_all_by_role(A11y::ListItem).count(), 3, "Ada, Bob and Cy");
        h.get_by_role_and_label(A11y::ListItem, "Ada");
        h.get_by_role_and_label(A11y::ListItem, "Bob");
        h.get_by_role_and_label(A11y::ListItem, "Cy");
        h.get_by_label("Editor");
        h.get_by_label("Viewer");
        h.get_by_label("Commenter");
        h.get_by_label("Page 3");
    }

    #[test]
    fn a_peer_row_jumps_to_that_peers_page_by_click_and_keyboard() {
        struct State {
            view: PresenceView,
            jumped: Option<usize>,
        }
        let mut h = Harness::new_ui_state(
            |ui, state: &mut State| {
                if let Some(page) = participants_row(ui, &state.view) {
                    state.jumped = Some(page);
                }
            },
            State { view: room(), jumped: None },
        );
        h.run();

        h.get_by_role_and_label(A11y::ListItem, "Bob").click();
        h.run_steps(2);
        assert_eq!(h.state().jumped, Some(2), "clicking Bob's row asks for Bob's page");

        h.state_mut().jumped = None;
        h.run();
        let bob = h.get_by_role_and_label(A11y::ListItem, "Bob");
        bob.focus();
        h.run();
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state().jumped, Some(2), "Enter on the focused row asks for the same page");

        h.state_mut().jumped = None;
        h.run();
        h.get_by_role_and_label(A11y::ListItem, "Ada").click();
        h.run_steps(2);
        assert_eq!(h.state().jumped, None, "the local reader's row is not a jump");
    }

    #[test]
    fn the_connection_state_is_a_status_and_errors_say_why() {
        let mut view = room();
        view.set_sync(SyncState::Error("the relay refused the token".to_owned()));
        let mut h = Harness::new_ui_state(
            |ui, view: &mut PresenceView| {
                let _ = participants_row(ui, view);
            },
            view,
        );
        h.run();
        h.get_by_role_and_label(A11y::Status, "Sync error: the relay refused the token");
    }

    #[test]
    fn a_restricted_reader_is_marked_before_a_click_is_refused() {
        let mut view = room();
        view.set_role(Role::Viewer);
        assert!(!view.can_edit() && !view.can_comment());
        let mut h = Harness::new_ui_state(
            |ui, view: &mut PresenceView| {
                let _ = participants_row(ui, view);
            },
            view,
        );
        h.run();
        h.get_by_label("View only");
        assert!(h.query_by_label("Comment only").is_none());
        assert!(PresenceView::single().can_edit(), "alone, the reader edits as before");
    }

    #[test]
    fn a_selection_maps_page_points_through_the_page_transform() {
        let placed = PlacedPage::new(0, Rect::from_min_size(pos2(100.0, 50.0), vec2(300.0, 400.0)), 1.0, (0.0, 400.0));
        let xf = PageXform::of(&placed, 0, (300.0, 400.0));
        let selection = Selection { page: 0, rects: vec![[30.0, 40.0, 90.0, 80.0]] };
        let rects = selection_rects(&xf, placed.rect, &selection);
        assert_eq!(rects, vec![Rect::from_min_max(Pos2::new(130.0, 90.0), Pos2::new(190.0, 130.0))]);
    }

    #[test]
    fn a_selection_outside_the_placed_page_is_not_painted() {
        let placed = PlacedPage::new(0, Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 400.0)), 1.0, (0.0, 400.0));
        let xf = PageXform::of(&placed, 0, (300.0, 400.0));
        let selection = Selection { page: 0, rects: vec![[500.0, 500.0, 600.0, 600.0]] };
        assert!(selection_rects(&xf, placed.rect, &selection).is_empty());
    }

    #[test]
    fn a_caret_maps_through_the_page_transform_as_a_line() {
        let placed = PlacedPage::new(0, Rect::from_min_size(pos2(100.0, 50.0), vec2(300.0, 400.0)), 1.0, (0.0, 400.0));
        let xf = PageXform::of(&placed, 0, (300.0, 400.0));
        let caret = Caret { page: 0, offset: [30.0, 40.0] };
        let rect = caret_rect(&xf, placed.rect, &caret).expect("the caret is on the page");
        assert_eq!(rect.left(), 130.0);
        assert_eq!(rect.top(), 90.0);
        assert_eq!(rect.height(), 14.0, "one text line tall");
        assert_eq!(rect.width(), 1.0, "one point wide");
    }

    #[test]
    fn a_caret_off_the_placed_page_is_not_painted() {
        let placed = PlacedPage::new(0, Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 400.0)), 1.0, (0.0, 400.0));
        let xf = PageXform::of(&placed, 0, (300.0, 400.0));
        let caret = Caret { page: 0, offset: [900.0, 900.0] };
        assert!(caret_rect(&xf, placed.rect, &caret).is_none());
    }

    #[test]
    fn a_remote_caret_carries_an_accessible_note_where_it_is_painted() {
        let view = room();
        let placed = PlacedPage::new(0, Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 400.0)), 1.0, (0.0, 400.0));
        let pages = [placed];
        let sizes = [(300.0, 400.0)];
        let mut h = Harness::new_ui(|ui| paint_remote(ui, &pages, 0, &sizes, &view));
        h.run();
        let note = h.get_by_role_and_label(A11y::Label, "Cy's caret on page 1");
        let rect = note.rect();
        assert_eq!(rect.left(), 70.0, "the note sits on the caret's line");
        assert_eq!(rect.top(), 20.0);
        assert_eq!(rect.height(), 14.0, "one text line tall, like the painted caret");
        assert!(h.query_by_label("Bob's caret on page 1").is_none(), "a peer without a caret has no note");
    }

    #[test]
    fn a_single_user_page_has_no_caret_note() {
        let view = PresenceView::single();
        let placed = PlacedPage::new(0, Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 400.0)), 1.0, (0.0, 400.0));
        let pages = [placed];
        let sizes = [(300.0, 400.0)];
        let mut h = Harness::new_ui(|ui| paint_remote(ui, &pages, 0, &sizes, &view));
        h.run();
        assert!(h.query_by_role(A11y::Label).is_none(), "alone, the page has nothing to announce");
    }

    #[test]
    fn a_caret_off_the_page_has_no_note() {
        let mut view = room();
        view.set_peers(vec![Peer {
            id: "cy".to_owned(),
            name: "Cy".to_owned(),
            role: Role::Commenter,
            page: 0,
            selection: None,
            caret: Some(Caret { page: 0, offset: [900.0, 900.0] }),
        }]);
        let placed = PlacedPage::new(0, Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 400.0)), 1.0, (0.0, 400.0));
        let pages = [placed];
        let sizes = [(300.0, 400.0)];
        let mut h = Harness::new_ui(|ui| paint_remote(ui, &pages, 0, &sizes, &view));
        h.run();
        assert!(h.query_by_label("Cy's caret on page 1").is_none(), "a clipped caret is not announced");
    }
}
