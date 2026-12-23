//! Writes changed preferences soon after the change, so ending the app without a clean quit (a logout, a kill,
//! a crash) keeps them. eframe's own autosave runs only when a frame is drawn, so it never saves an idle window.

use std::cell::RefCell;
use std::time::Duration;

use craft::settings::SaveStatus;
use web_time::Instant;

use crate::PdfCraftApp;
use crate::settings::{PdfCraftSettings, carry_changes};
use crate::stamps_ui::{self, CustomStamp};

/// How long after a pass the preferences are looked at, however many passes follow: the most a busy window does.
/// The store then waits for a pause in the changes ([`craft::settings::DEFAULT_DEBOUNCE`]) before it writes.
const CHECK_AFTER: Duration = Duration::from_millis(500);

/// What the timed saves remember between passes.
#[derive(Default)]
pub(crate) struct SettingsSave {
    /// When the preferences are looked at next; `None` when no pass ran since the last look.
    check_at: Option<Instant>,
    /// The preferences as this window last gave them to the store. The store's own value can also hold what another
    /// window saved, which this window must not take for its own change and write back.
    handed: Option<PdfCraftSettings>,
    /// The custom stamps as last encoded, with the text: each holds up to 4 MB, too much to encode at every look.
    stamps: RefCell<(Vec<CustomStamp>, Option<String>)>,
}

impl SettingsSave {
    /// `stamps` as settings store them, encoded again only when they changed.
    pub(crate) fn stamps_text(&self, stamps: &[CustomStamp]) -> Option<String> {
        let mut last = self.stamps.borrow_mut();
        if last.1.is_none() || last.0 != stamps {
            *last = (stamps.to_vec(), Some(stamps_ui::encode(stamps).to_string()));
        }
        last.1.clone()
    }
}

impl PdfCraftApp {
    /// Saves changed preferences once they have settled. Runs at the end of each pass, after anything in the pass
    /// that could change one, and asks for the next pass only while a look or a write is due.
    pub(crate) fn settings_tick(&mut self, ctx: &egui::Context, now: Instant) {
        if self.settings.is_none() {
            return;
        }
        if *self.settings_save.check_at.get_or_insert(now + CHECK_AFTER) <= now {
            self.settings_save.check_at = None;
            self.hand_over_settings(now, false);
        }
        let Some(store) = self.settings.as_mut() else { return };
        let tick = store.tick(now);
        if let SaveStatus::Failed(e) = tick.status {
            log::warn!("the preferences could not be written: {e}");
        }
        if let Some(next) = self.settings_save.check_at.into_iter().chain(tick.next_deadline).min() {
            ctx.request_repaint_after(next.saturating_duration_since(now));
        }
    }

    /// Hands the preferences to the settings store and writes them if they changed. A write that
    /// fails is logged: the preferences stay in the app and the next save tries again.
    pub(crate) fn save_settings(&mut self) {
        self.hand_over_settings(Instant::now(), true);
        if let Some(store) = self.settings.as_mut()
            && let Err(e) = store.flush()
        {
            log::warn!("the preferences could not be written: {e}");
        }
    }

    /// Gives the store what changed in this window since the last time. Where the open documents are scrolled to
    /// changes all the time while reading, so alone it counts only with `places`, and otherwise goes with the next
    /// change.
    fn hand_over_settings(&mut self, now: Instant, places: bool) {
        if self.settings.is_none() {
            return;
        }
        let next = self.settings_snapshot();
        let Some(store) = self.settings.as_mut() else { return };
        let value = match &self.settings_save.handed {
            None => next.clone(),
            Some(before) if *before == next || (!places && only_places_differ(before, &next)) => return,
            Some(before) => carry_changes(before, &next, store.get()),
        };
        store.update_at(now, |settings| *settings = value);
        self.settings_save.handed = Some(next);
    }
}

/// Whether nothing but the places in the open documents differs.
fn only_places_differ(before: &PdfCraftSettings, next: &PdfCraftSettings) -> bool {
    let mut next = next.clone();
    next.layout.last_views.clone_from(&before.layout.last_views);
    next.session.last_session.clone_from(&before.session.last_session);
    next == *before
}
