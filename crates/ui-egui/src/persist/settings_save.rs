//! Writes changed preferences soon after the change, so ending the app without a clean quit (a logout, a kill,
//! a crash) keeps them. eframe's own autosave runs only when a frame is drawn, so it never saves an idle window.

use std::cell::RefCell;
use std::time::Duration;

use craft::settings::{SaveStatus, SettingsError};
use web_time::Instant;

use crate::PdfCraftApp;
use crate::settings::{self, PdfCraftSettings, carry_changes, with_defaults};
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
    /// window saved, which this window must not take for its own change and write back. It is not adopted here
    /// (`SettingsStore::take_merged_change`): that would switch the theme and move the panels of a window in use.
    handed: PdfCraftSettings,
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
    /// Hands the app the settings store it saves the preferences to from now on. Call it after
    /// [`apply_settings`](Self::apply_settings) with the store's settings.
    ///
    /// A preference the file does not hold yet has its default in this window. That is no change of this window: taken
    /// for one, the first save would write it over what another window has set in the meantime.
    pub fn attach_settings(&mut self, mut store: settings::Store) {
        let known = with_defaults(store.get(), &self.settings_snapshot());
        store.update_loaded(|settings| settings.clone_from(&known));
        self.settings_save.handed = known;
        self.settings = Some(store);
    }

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
            report(&e);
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
            report(&e);
        }
    }

    /// Writes what the last save left because another window was saving. Runs as the app ends, when there is no
    /// later pass to try again in; [`WindowFiles`](crate::settings::WindowFiles) bounds the wait.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn finish_settings(&mut self) {
        let Some(store) = self.settings.as_mut() else { return };
        while store.is_dirty() {
            match store.flush() {
                Err(e) if another_window_saves(&e) => std::thread::sleep(Duration::from_millis(10)),
                Err(e) => return report(&e),
                Ok(()) => return,
            }
        }
    }

    /// Gives the store what changed in this window since the last time. Where the open documents are scrolled to
    /// changes all the time while reading, so alone it counts only with `places`, and otherwise goes with the next
    /// change.
    fn hand_over_settings(&mut self, now: Instant, places: bool) {
        if self.settings.is_none() {
            return;
        }
        let mut next = self.settings_snapshot();
        let Some(store) = self.settings.as_mut() else { return };
        let before = &mut self.settings_save.handed;
        if unchanged(before, &mut next, places) {
            return;
        }
        let value = carry_changes(before, &next, store.get());
        store.update_at(now, |settings| *settings = value);
        self.settings_save.handed = next;
    }
}

/// Whether `before` and `next` are the same; without `places`, wherever the open documents are scrolled to. Compared
/// in place, as the settings can hold megabytes of stamps: both are as they were afterwards.
fn unchanged(before: &mut PdfCraftSettings, next: &mut PdfCraftSettings, places: bool) -> bool {
    let take = |s: &mut PdfCraftSettings| (s.layout.last_views.take(), s.session.last_session.take());
    let (was, is) = (take(before), take(next));
    let same = before == next && (!places || was == is);
    (before.layout.last_views, before.session.last_session) = was;
    (next.layout.last_views, next.session.last_session) = is;
    same
}

/// Whether a save only waits for its turn.
fn another_window_saves(e: &SettingsError) -> bool {
    matches!(e, SettingsError::Io(e) if e.kind() == std::io::ErrorKind::WouldBlock)
}

/// Logs a write that failed. One that waits for another window's is tried again and is no failure.
fn report(e: &SettingsError) {
    if !another_window_saves(e) {
        log::warn!("the preferences could not be written: {e}");
    }
}
