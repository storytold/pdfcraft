//! Help ▸ Check for updates and the check at start. Freakreader asks its own GitHub repository for
//! the newest release (`craft_update::check_for_update`) and offers it for download only: it never
//! installs an update in place. craft-update's in-place installer assumes the Craft suite's app ids
//! (`ai.storyteller.<id>`) and Windows folders (`Program Files\ArtCraft\<App>`), which Freakreader
//! doesn't use, so a copy installed there could be looked for, or moved, in the wrong place. The
//! prompt and the result window are craft-update's, with Update and Restart never offered.

#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc::{Receiver, TryRecvError};

#[cfg(not(target_arch = "wasm32"))]
use craft_update::updater::{CheckSource, Status};
#[cfg(not(target_arch = "wasm32"))]
use craft_update::{CheckResultDialog, CheckResultResponse, Release, StartupPrompt, StartupPromptResponse};

use crate::FreakreaderApp;

/// Where every Freakreader release is listed.
pub const RELEASES_PAGE: &str = "https://github.com/SourishManiyar/freakreader/releases";

/// Stands in for the network in tests.
#[cfg(not(target_arch = "wasm32"))]
pub type UpdateSource = CheckSource;

/// What a check came to: a newer release, nothing newer, or why it failed.
#[cfg(not(target_arch = "wasm32"))]
type Checked = Result<Option<Release>, String>;

#[derive(Default)]
pub(crate) struct Updates {
    /// The Updates dialog is showing.
    pub(crate) open: bool,
    /// Ask for a newer release at start, unless Preferences says not to; the desktop app turns
    /// it on, so tests never reach the network.
    #[cfg(not(target_arch = "wasm32"))]
    startup_check: bool,
    #[cfg(not(target_arch = "wasm32"))]
    check_requested: bool,
    /// Replaces the network (tests).
    #[cfg(not(target_arch = "wasm32"))]
    source: Option<UpdateSource>,
    /// The check running on its own thread, and whether Help ▸ Check for updates asked for it
    /// (then its outcome shows in the Updates dialog; the check at start stays quiet unless it
    /// finds a release).
    #[cfg(not(target_arch = "wasm32"))]
    check: Option<(Receiver<Checked>, bool)>,
    /// What the last requested check came to, for the Updates dialog.
    #[cfg(not(target_arch = "wasm32"))]
    status: Option<Status>,
    /// The prompt offering a newer release for download.
    #[cfg(not(target_arch = "wasm32"))]
    prompt: Option<StartupPrompt>,
}

impl Updates {
    /// The prompt that offers a newer release, after the check at start or Help ▸ Check for
    /// updates, is open over the whole window. It isn't the Updates dialog (`open`), and it leaves
    /// the menus on.
    pub(crate) fn prompt_open(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.prompt.is_some()
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Updates {
    fn status(&self) -> &Status {
        self.status.as_ref().unwrap_or(&Status::Idle)
    }

    /// Starts a check on its own thread. One already running carries on; a request makes it
    /// report in the Updates dialog.
    fn start_check(&mut self, ctx: &egui::Context, requested: bool) {
        if requested {
            self.status = Some(Status::Checking);
        }
        if let Some((_, asked)) = &mut self.check {
            *asked |= requested;
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let (source, ctx) = (self.source.clone(), ctx.clone());
        let spawned = std::thread::Builder::new().name("update-check".into()).spawn(move || {
            let ask = || match source {
                Some(ask) => ask(),
                None => {
                    let app = &crate::UPDATE_APP;
                    craft_update::Http::new(&format!("{}/Update", app.name))
                        .and_then(|http| craft_update::check_for_update(app, &http, env!("CARGO_PKG_VERSION")))
                }
            };
            let answer =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(ask)).unwrap_or_else(|_| Err("the update check failed unexpectedly".into()));
            let _ = tx.send(answer);
            ctx.request_repaint();
        });
        match spawned {
            Ok(_) => self.check = Some((rx, requested)),
            Err(e) => self.finish_check(Err(format!("couldn't start the update check ({e})")), requested),
        }
    }

    /// Picks up the answer of a running check.
    fn tick(&mut self) {
        let Some((rx, requested)) = &self.check else { return };
        let (answer, requested) = match rx.try_recv() {
            Ok(answer) => (answer, *requested),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => (Err("the update check stopped unexpectedly".into()), *requested),
        };
        self.check = None;
        self.finish_check(answer, requested);
    }

    fn finish_check(&mut self, answer: Checked, requested: bool) {
        match answer {
            Ok(Some(release)) => {
                log::info!("update check found {}", release.tag);
                if self.prompt.is_none() {
                    self.prompt = Some(download_prompt(release));
                }
                // The prompt answers a requested check, not the Updates dialog.
                if requested {
                    self.status = None;
                }
            }
            Ok(None) if requested => self.status = Some(Status::UpToDate),
            Ok(None) => {}
            Err(e) => {
                log::warn!("update check failed: {e}");
                if requested {
                    self.status = Some(Status::Failed(e));
                }
            }
        }
    }

    /// Draws the prompt; the address to open when the user chose Download.
    fn show_prompt(&mut self, ctx: &egui::Context) -> Option<String> {
        let prompt = self.prompt.as_mut()?;
        match prompt.show(ctx) {
            StartupPromptResponse::Pending => None,
            StartupPromptResponse::Download => {
                let url = download_url(&prompt.release);
                self.prompt = None;
                Some(url)
            }
            // Update and Restart is never offered (`download_prompt`); were it answered, it would
            // install nothing either.
            StartupPromptResponse::Later | StartupPromptResponse::UpdateAndRestart => {
                self.prompt = None;
                None
            }
        }
    }
}

/// craft-update's prompt for `release`, with Download in place of Update and Restart whatever the
/// installation is.
#[cfg(not(target_arch = "wasm32"))]
fn download_prompt(release: Release) -> StartupPrompt {
    let mut prompt = StartupPrompt::new(&crate::UPDATE_APP, release, env!("CARGO_PKG_VERSION"));
    prompt.is_self_updating = false;
    prompt.is_ready = false;
    prompt
}

/// The release's own page when it is one of Freakreader's, else the list of releases.
#[cfg(not(target_arch = "wasm32"))]
fn download_url(release: &Release) -> String {
    let page = &release.html_url;
    let ours = page.strip_prefix(RELEASES_PAGE).is_some_and(|rest| rest.starts_with('/') && !rest.contains(['?', '#', '\\', ' ']));
    if ours { page.clone() } else { RELEASES_PAGE.to_string() }
}

impl FreakreaderApp {
    /// Whether the app asks for a newer release on its first frame (off until the desktop app turns it on).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_startup_update_check(&mut self, on: bool) {
        self.updates.startup_check = on;
    }

    /// Replaces the network with `source` (tests).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_update_source(&mut self, source: UpdateSource) {
        self.updates.source = Some(source);
    }

    /// Help ▸ Check for updates: ask for the latest release and show the outcome.
    pub fn check_for_updates(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.updates.open = true;
            self.updates.check_requested = true;
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.open_url(RELEASES_PAGE);
        }
    }

    /// Starts the checks and picks up their answers (each frame).
    pub(crate) fn poll_updates(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(ctx) = self.ctx.clone() else { return };
            // Settled on the first frame: a preference turned on later waits for the next start.
            let at_start = std::mem::take(&mut self.updates.startup_check) && self.update_check_at_start;
            let updates = &mut self.updates;
            if std::mem::take(&mut updates.check_requested) {
                updates.start_check(&ctx, true);
            } else if at_start {
                updates.start_check(&ctx, false);
            }
            updates.tick();
        }
    }
}

/// The prompt offering a newer release, and the Updates dialog that answers Help ▸ Check for updates.
pub(crate) fn dialog(app: &mut FreakreaderApp, ctx: &egui::Context) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(url) = app.updates.show_prompt(ctx) {
            app.open_url(&url);
        }
        // A requested check that found a release is answered by the prompt, not by this dialog.
        if app.updates.open && !app.updates.check_requested && matches!(app.updates.status(), Status::Idle) {
            app.updates.open = false;
        }
        if app.updates.open {
            let dialog = CheckResultDialog::new(&crate::UPDATE_APP, env!("CARGO_PKG_VERSION"));
            let response = dialog.show(ctx, app.updates.status());
            answer_result(app, response);
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (app, ctx);
}

/// Carries out the answer to the Updates dialog.
#[cfg(not(target_arch = "wasm32"))]
fn answer_result(app: &mut FreakreaderApp, response: CheckResultResponse) {
    match response {
        CheckResultResponse::None => {}
        CheckResultResponse::CheckAgain => app.updates.check_requested = true,
        // Restart to Update needs an update installed in place, which never happens here.
        CheckResultResponse::Close | CheckResultResponse::RestartToUpdate => {
            app.updates.open = false;
            app.updates.status = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn release(html_url: &str) -> Release {
        Release { tag: "v99.0.0".into(), version: craft_update::parse_version("99.0.0"), html_url: html_url.into(), ..Default::default() }
    }

    /// Runs `updates`' checks until the running one has answered.
    fn settle(updates: &mut Updates) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while updates.check.is_some() {
            updates.tick();
            assert!(std::time::Instant::now() < deadline, "timed out waiting for the update check");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn a_newer_release_is_offered_for_download_only() {
        let mut updates = Updates {
            source: Some(Arc::new(|| Ok(Some(release("https://github.com/SourishManiyar/freakreader/releases/tag/v99.0.0"))))),
            ..Default::default()
        };
        updates.start_check(&egui::Context::default(), true);
        settle(&mut updates);
        let prompt = updates.prompt.as_ref().expect("the release is offered");
        assert!(!prompt.is_self_updating, "never Update and Restart");
        assert!(!prompt.is_ready);
        assert!(matches!(updates.status(), Status::Idle), "the prompt answers the request");
    }

    #[test]
    fn a_requested_check_reports_up_to_date_and_failures() {
        let ctx = egui::Context::default();
        let mut updates = Updates { source: Some(Arc::new(|| Ok(None))), ..Default::default() };
        updates.start_check(&ctx, true);
        settle(&mut updates);
        assert_eq!(updates.status(), &Status::UpToDate);
        let mut updates = Updates { source: Some(Arc::new(|| Err("offline".into()))), ..Default::default() };
        updates.start_check(&ctx, false);
        settle(&mut updates);
        assert_eq!(updates.status(), &Status::Idle, "the check at start stays quiet");
        updates.start_check(&ctx, true);
        settle(&mut updates);
        assert_eq!(updates.status(), &Status::Failed("offline".into()));
        assert!(updates.prompt.is_none());
    }

    #[test]
    fn download_opens_only_freakreader_release_pages() {
        let ours = "https://github.com/SourishManiyar/freakreader/releases/tag/v99.0.0";
        assert_eq!(download_url(&release(ours)), ours);
        for other in [
            "https://github.com/storytold/pdfcraft/releases/tag/v99.0.0",
            "https://github.com/SourishManiyar/freakreader/releases.evil.example/x",
            "https://github.com/SourishManiyar/freakreader/releases/tag/v1?x=1",
            "javascript:alert(1)",
            "",
        ] {
            assert_eq!(download_url(&release(other)), RELEASES_PAGE, "{other}");
        }
    }

    #[test]
    fn restart_to_update_closes_the_dialog_and_installs_nothing() {
        let mut app = FreakreaderApp::new();
        app.updates.open = true;
        app.updates.status = Some(Status::UpToDate);
        answer_result(&mut app, CheckResultResponse::RestartToUpdate);
        assert!(!app.updates.open);
        assert!(app.close_request.is_none() && !app.allow_quit, "the app stays open");
    }
}
