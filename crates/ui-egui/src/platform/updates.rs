//! Help ▸ Check for updates and the check at start, through `craft_update`: the flow itself is its
//! `Updater`; this module feeds it the app's unsaved-work facts and carries out what it asks for,
//! and shows the outcome of a check in `UpdateCheckDialog` on the app's `DialogHost`.

// PLAN: `craft::update` needs the `update` feature of the craft facade in crates/ui-egui/Cargo.toml (pdf-hub-w1, L-206).
#[cfg(not(target_arch = "wasm32"))]
use craft::ui::contract::ShowContainer as _;
#[cfg(not(target_arch = "wasm32"))]
use craft::ui::dialog::{Dialog, DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
#[cfg(not(target_arch = "wasm32"))]
use craft::ui::sections::{DialogRole, FooterButton};
#[cfg(not(target_arch = "wasm32"))]
use craft::update::stack_dialogs::{CheckChoice, UpdateCheckDialog};
#[cfg(not(target_arch = "wasm32"))]
use craft::update::updater::{Action, Status};
#[cfg(not(target_arch = "wasm32"))]
use egui::Ui;

use crate::PdfCraftApp;

/// The package probe runs outside the UI frame after a release becomes available.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub(crate) enum ManualDownloadContext {
    #[default]
    NotStarted,
    Pending(std::sync::mpsc::Receiver<Option<(craft::update::platform::Platform, craft::update::self_update::Install)>>),
    Ready(Option<(craft::update::platform::Platform, craft::update::self_update::Install)>),
}

#[cfg(not(target_arch = "wasm32"))]
const MAX_INLINE_RELEASE_NOTES: usize = 64 * 1024;

/// Plain release notes and the URL requested by craft-update's Download action.
#[cfg(not(target_arch = "wasm32"))]
struct ReleaseNotesDialog {
    id: DialogId,
    tag: String,
    notes: String,
    target: String,
    package_name: Option<String>,
    package_size: Option<u64>,
}

#[cfg(not(target_arch = "wasm32"))]
impl ReleaseNotesDialog {
    fn new(release: &craft::update::Release, target: String) -> Self {
        let selected = release.assets.iter().find(|asset| craft::update::release::same_download_url(&asset.url, &target));
        Self {
            id: dialog_id("update-release-notes"),
            tag: release.tag.clone(),
            notes: bounded_release_notes(&release.notes),
            target,
            package_name: selected.map(|asset| asset.name.clone()),
            package_size: selected.map(|asset| asset.size),
        }
    }

    /// A quick click on Download can open this dialog before the installation probe returns.
    fn package_ready(&mut self, release: &craft::update::Release, platform: craft::update::Platform, install: &craft::update::self_update::Install) {
        if self.tag == release.tag
            && let Some(url) = compatible_download_url_for(release, platform, install)
        {
            *self = Self::new(release, url);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl StackDialog for ReleaseNotesDialog {
    type Result = String;

    fn id(&self) -> DialogId {
        self.id
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<String>> {
        let package = self.package_name.is_some();
        let primary = if package { tl!("Download package…") } else { tl!("View release page…") };
        let shown = Dialog::prompt(tl!("Release notes"))
            .buttons([FooterButton::new(primary, DialogRole::Accept), FooterButton::new(tl!("Cancel"), DialogRole::Cancel)])
            .show(ui, |ui, _| {
                if let Some(name) = &self.package_name {
                    ui.label(crate::i18n::fmt(tl!("Package: {name}"), &[("name", name)]));
                    if let Some(size) = self.package_size {
                        ui.label(crate::i18n::fmt(tl!("Download size: {size} bytes"), &[("size", &size.to_string())]));
                    }
                }
                ui.add_space(8.0);
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    ui.label(&self.notes);
                });
                ui.add_space(8.0);
                ui.label(tl!("Downloads open in your browser. Installation is manual."));
            });
        match shown.output.picked {
            Some(0) => Some(DialogResult::Ok(self.target.clone())),
            Some(_) => Some(DialogResult::Cancel),
            None if shown.output.closed.is_some() => Some(DialogResult::Cancel),
            None => None,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn bounded_release_notes(notes: &str) -> String {
    let empty = tl!("No release notes were provided.").to_string();
    let marker = format!("\n\n{}", tl!("Release notes were shortened for display."));
    let budget = MAX_INLINE_RELEASE_NOTES.saturating_sub(marker.len());
    let mut end = notes.len().min(budget);
    while !notes.is_char_boundary(end) {
        end -= 1;
    }
    let mut bounded: String = notes[..end]
        .chars()
        .filter(|ch| {
            (*ch == '\n' || *ch == '\t' || !ch.is_control())
                && !matches!(ch, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect();
    if end < notes.len() {
        bounded.push_str(&marker);
    }
    if bounded.is_empty() { empty } else { bounded }
}

/// Where every PdfCraft release is listed.
pub const RELEASES_PAGE: &str = "https://github.com/storytold/pdfcraft/releases";

impl PdfCraftApp {
    /// Whether the app asks for a newer release on its first frame (off until the desktop app turns it on).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_startup_update_check(&mut self, on: bool) {
        self.startup_check = on;
    }

    /// Help ▸ Check for updates: ask for the latest release. The result dialog opens while the
    /// updater's status is not idle ([`Self::update_logic`]).
    pub fn check_for_updates(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        self.updater.check_now();
        #[cfg(target_arch = "wasm32")]
        self.open_url(RELEASES_PAGE);
    }

    /// One frame of the update flow, before the dialog host runs: starts the checks, drives the
    /// startup prompt, shows the result of a check and carries out what they ask for.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn update_logic(&mut self, ctx: &egui::Context) {
        self.updater.tick(ctx);
        self.prepare_manual_download_context(ctx);
        if let Some(DialogResult::Ok(url)) = self.dialogs.take::<ReleaseNotesDialog>() {
            self.open_url(&url);
        }
        // Settled on the first frame: a preference turned on later waits for the next start.
        if std::mem::take(&mut self.startup_check) && self.update_check_at_start {
            if self.last_update_prompt_day == Some(self.session.today()) {
                // A previous installation can still have finished or failed since the prompt appeared.
                self.updater.read_last_update();
            } else {
                self.updater.check_at_start();
            }
        }
        // Answer any closed check-result dialog before `show_update_check`, so dismissing or
        // restarting does not immediately reopen the dialog while `status` is still non-idle.
        let dirty: Vec<usize> = (0..self.views.len()).filter(|&i| self.has_unsaved_work(i)).collect();
        self.answer_update_check(ctx, dirty.is_empty());
        self.show_update_check(ctx);

        // The restart helper is scheduled before the app closes, so no update starts over unsaved work.
        let can_save = dirty.iter().all(|&i| self.saves_in_place(i));
        match self.updater.run_with_save(&mut self.dialogs, dirty.is_empty(), can_save) {
            Action::OpenUrl(url) => self.preview_manual_download(url),
            Action::Close => {
                self.request_quit(ctx);
            }
            // `None`, and any later action this app doesn't know: nothing to do this frame.
            _ => {}
        }
        if self.updater.take_save_request() {
            let mut saved = true;
            for &i in &dirty {
                saved &= self.save_view(ctx, i, crate::editing::SaveTarget::InPlace);
            }
            if !saved {
                // The save path has told the user why.
                self.updater.save_stopped(None);
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn preview_manual_download(&mut self, url: String) {
        let target = manual_download_target(
            url,
            self.updater.available(),
            match &self.manual_download_context {
                ManualDownloadContext::Ready(context) => context.as_ref(),
                ManualDownloadContext::NotStarted | ManualDownloadContext::Pending(_) => None,
            },
        );
        if let Some(release) = self.updater.available() {
            self.dialogs.open(ReleaseNotesDialog::new(release, target));
        } else {
            self.open_url(&target);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn prepare_manual_download_context(&mut self, ctx: &egui::Context) {
        use std::sync::mpsc::TryRecvError;

        if self.updater.available().is_none() {
            return;
        }
        match std::mem::take(&mut self.manual_download_context) {
            ManualDownloadContext::NotStarted => {
                let (send, receive) = std::sync::mpsc::channel();
                let ctx = ctx.clone();
                let worker = std::thread::Builder::new().name("pdfcraft-update-package-probe".to_owned()).spawn(move || {
                    let context = craft::update::platform::Platform::current()
                        .and_then(|platform| craft::update::self_update::current(&crate::UPDATE_APP).map(|install| (platform, install)));
                    let _ = send.send(context);
                    ctx.request_repaint();
                });
                self.manual_download_context =
                    if worker.is_ok() { ManualDownloadContext::Pending(receive) } else { ManualDownloadContext::Ready(None) };
            }
            ManualDownloadContext::Pending(receive) => match receive.try_recv() {
                Ok(context) => {
                    if let Some((platform, install)) = &context
                        && let Some(release) = self.updater.available()
                        && let Some(dialog) = self.dialogs.get_mut::<ReleaseNotesDialog>()
                    {
                        dialog.package_ready(release, *platform, install);
                    }
                    self.manual_download_context = ManualDownloadContext::Ready(context);
                }
                Err(TryRecvError::Empty) => self.manual_download_context = ManualDownloadContext::Pending(receive),
                Err(TryRecvError::Disconnected) => self.manual_download_context = ManualDownloadContext::Ready(None),
            },
            ready @ ManualDownloadContext::Ready(_) => self.manual_download_context = ready,
        }
    }

    /// Without an updater the web build has nothing to run.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn update_logic(&mut self, _ctx: &egui::Context) {}

    /// Whether tab `index` saves in place without a question: it has a path that is no mail
    /// temporary copy and none read back from a recovery sidecar.
    #[cfg(not(target_arch = "wasm32"))]
    fn saves_in_place(&self, index: usize) -> bool {
        let Some(view) = self.views.get(index) else { return false };
        let path = self.session.get(view.id).and_then(|d| d.path.as_deref());
        path.is_some_and(|p| !craft::dialogs::save::is_mail_temp_copy(std::path::Path::new(p))) && !self.recovered_paths.contains(&view.id)
    }

    /// Keeps the check-result dialog on the host while the updater has something to report, and
    /// feeds it.
    #[cfg(not(target_arch = "wasm32"))]
    fn show_update_check(&mut self, ctx: &egui::Context) {
        if matches!(self.updater.status(), Status::Idle) {
            if self.dialogs.is_open::<UpdateCheckDialog>() {
                self.dialogs.cancel::<UpdateCheckDialog>(ctx);
                let _ = self.dialogs.take::<UpdateCheckDialog>();
            }
            return;
        }
        if !self.dialogs.is_open::<UpdateCheckDialog>() {
            self.dialogs.open(UpdateCheckDialog::new(env!("CARGO_PKG_VERSION")));
        }
        let (status, installing, message) = (self.updater.status().clone(), self.updater.is_installing(), self.updater.status_message());
        if let Some(dialog) = self.dialogs.get_mut::<UpdateCheckDialog>() {
            dialog.set_status(status);
            dialog.set_installing(installing);
            dialog.set_message(message);
        }
    }

    /// Carries out the answer to the check-result dialog. With unsaved changes Restart to Update
    /// dismisses the result and asks about them through the quit path; Cancel there leaves the
    /// update ready.
    #[cfg(not(target_arch = "wasm32"))]
    fn answer_update_check(&mut self, ctx: &egui::Context, clean: bool) {
        let choice = match self.dialogs.take::<UpdateCheckDialog>() {
            Some(DialogResult::Ok(choice)) => choice,
            // The dialog host sends Cancel when it closes a dialog from outside (for example,
            // Escape). Consume it as Close so the last non-idle status doesn't reopen it.
            Some(DialogResult::Cancel) => CheckChoice::Close,
            _ => return,
        };
        match choice {
            CheckChoice::Close => self.updater.dismiss_status(),
            CheckChoice::CheckNow | CheckChoice::CheckAgain => self.updater.check_now(),
            CheckChoice::Update => {
                self.updater.request_install(clean);
            }
            CheckChoice::Download => self.preview_manual_download(RELEASES_PAGE.to_owned()),
            CheckChoice::RestartToUpdate if clean => self.updater.restart_to_update(),
            CheckChoice::RestartToUpdate => {
                self.updater.dismiss_status();
                self.request_quit(ctx);
            }
            _ => {}
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn compatible_download_url_for(
    release: &craft::update::Release,
    platform: craft::update::platform::Platform,
    install: &craft::update::self_update::Install,
) -> Option<String> {
    use craft::update::{PackageKind, release::safe_web_link, self_update::Install};

    let kind = match install {
        Install::MacApp(_) => PackageKind::Dmg,
        Install::Msi(_) => PackageKind::Msi,
        Install::Portable(_) => PackageKind::PortableZip,
        Install::AppImage(_) => PackageKind::AppImage,
        Install::Package(kind, _) => *kind,
        Install::Flatpak => PackageKind::Flatpak,
        Install::Standalone(_) if platform.os == craft::update::Os::Windows => PackageKind::PortableZip,
        Install::Standalone(_) => PackageKind::TarGz,
    };
    let asset = pdfcraft_platform::updates::manual_package(release, platform, kind)?;
    // GitHub accepts a literal plus in a release path. Open only the spelling that
    // passes Craft's browser safety check, including its ban on shell expansions.
    let url = asset.url.replace("%2B", "+");
    safe_web_link(&url).then_some(url)
}

#[cfg(not(target_arch = "wasm32"))]
fn manual_download_target(
    fallback: String,
    release: Option<&craft::update::Release>,
    context: Option<&(craft::update::platform::Platform, craft::update::self_update::Install)>,
) -> String {
    release.zip(context).and_then(|(release, (platform, install))| compatible_download_url_for(release, *platform, install)).unwrap_or(fallback)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::{MAX_INLINE_RELEASE_NOTES, compatible_download_url_for};
    use craft::update::{
        Asset, Release,
        platform::{Arch, Os, Platform},
        self_update::Install,
    };

    fn asset(name: &str) -> Asset {
        Asset { name: name.to_owned(), url: format!("https://github.com/storytold/pdfcraft/releases/download/v99.0.0/{name}"), size: 1, sha256: None }
    }

    #[test]
    fn manual_download_selects_this_install_formats_matching_package() {
        let release = Release {
            tag: "v99.0.0".to_owned(),
            assets: vec![asset("pdfcraft-99.0.0-windows-arm64.msi"), asset("pdfcraft-99.0.0-windows-x64.msi")],
            ..Release::default()
        };
        let platform = Platform { os: Os::Windows, arch: Arch::X64 };
        let install = Install::Msi(std::path::PathBuf::new());

        assert_eq!(
            compatible_download_url_for(&release, platform, &install).as_deref(),
            Some("https://github.com/storytold/pdfcraft/releases/download/v99.0.0/pdfcraft-99.0.0-windows-x64.msi")
        );
    }

    #[test]
    fn manual_download_has_no_package_when_this_install_format_is_absent() {
        let release = Release { tag: "v99.0.0".to_owned(), assets: vec![asset("pdfcraft-99.0.0-windows-x64-portable.zip")], ..Release::default() };
        let platform = Platform { os: Os::Windows, arch: Arch::X64 };
        let install = Install::Msi(std::path::PathBuf::new());

        assert!(compatible_download_url_for(&release, platform, &install).is_none());
    }

    #[test]
    fn manual_download_rejects_a_matching_asset_name_with_a_foreign_url() {
        let mut release = Release { tag: "v99.0.0".to_owned(), assets: vec![asset("pdfcraft-99.0.0-windows-x64.msi")], ..Release::default() };
        release.assets[0].url = "https://example.org/pdfcraft-99.0.0-windows-x64.msi".to_owned();
        let platform = Platform { os: Os::Windows, arch: Arch::X64 };
        let install = Install::Msi(std::path::PathBuf::new());

        assert!(compatible_download_url_for(&release, platform, &install).is_none());
    }

    #[test]
    fn updater_download_action_uses_the_compatible_package_when_the_probe_is_ready() {
        let release = Release { tag: "v99.0.0".to_owned(), assets: vec![asset("pdfcraft-99.0.0-windows-x64.msi")], ..Release::default() };
        let context = (Platform { os: Os::Windows, arch: Arch::X64 }, Install::Msi(std::path::PathBuf::new()));

        assert_eq!(
            super::manual_download_target("https://github.com/storytold/pdfcraft/releases/tag/v99.0.0".to_owned(), Some(&release), Some(&context)),
            "https://github.com/storytold/pdfcraft/releases/download/v99.0.0/pdfcraft-99.0.0-windows-x64.msi"
        );
    }

    #[test]
    fn updater_download_action_keeps_its_fallback_while_the_probe_is_pending() {
        let fallback = "https://github.com/storytold/pdfcraft/releases/tag/v99.0.0".to_owned();

        assert_eq!(super::manual_download_target(fallback.clone(), None, None), fallback);
    }

    #[test]
    fn updater_download_action_keeps_the_release_page_when_no_exact_package_exists() {
        let fallback = "https://github.com/storytold/pdfcraft/releases/tag/v99.0.0".to_owned();
        let release = Release { tag: "v99.0.0".to_owned(), assets: vec![asset("pdfcraft-99.0.0-windows-x64-portable.zip")], ..Release::default() };
        let context = (Platform { os: Os::Windows, arch: Arch::X64 }, Install::Msi(std::path::PathBuf::new()));

        assert_eq!(super::manual_download_target(fallback.clone(), Some(&release), Some(&context)), fallback);
    }

    #[test]
    fn a_late_probe_upgrades_only_the_matching_release_and_accepts_encoded_build_metadata() {
        let file = "pdfcraft-99.0.0+build.1-windows-x64.msi";
        let mut download = asset(file);
        download.url = format!("https://github.com/storytold/pdfcraft/releases/download/v99.0.0%2Bbuild.1/{}", file.replace('+', "%2B"));
        let release = Release { tag: "v99.0.0+build.1".into(), assets: vec![download], ..Release::default() };
        let platform = Platform { os: Os::Windows, arch: Arch::X64 };
        let install = Install::Msi(std::path::PathBuf::new());
        let mut notes = super::ReleaseNotesDialog::new(&release, super::RELEASES_PAGE.into());
        assert!(notes.package_name.is_none());
        notes.package_ready(&release, platform, &install);
        assert_eq!(notes.package_name.as_deref(), Some(file));
        assert!(craft::update::release::safe_web_link(&notes.target));
        assert!(craft::update::release::same_download_url(&notes.target, &release.assets[0].url));
        let next = Release { tag: "v100.0.0".into(), ..Release::default() };
        let mut other = super::ReleaseNotesDialog::new(&next, super::RELEASES_PAGE.into());
        other.package_ready(&release, platform, &install);
        assert!(other.package_name.is_none());
    }

    #[test]
    fn a_package_from_an_older_version_is_not_offered() {
        let mut old = asset("pdfcraft-98.0.0-windows-x64.msi");
        old.url = format!("https://github.com/storytold/pdfcraft/releases/download/v99.0.0/{}", old.name);
        let release = Release { tag: "v99.0.0".into(), assets: vec![old], ..Release::default() };
        let platform = Platform { os: Os::Windows, arch: Arch::X64 };
        assert!(compatible_download_url_for(&release, platform, &Install::Msi(std::path::PathBuf::new())).is_none());
    }

    #[test]
    fn release_notes_are_plain_text_and_bounded_for_the_companion_dialog() {
        let notes = format!("A\0\u{202e} note.{}", " Next paragraph.".repeat(MAX_INLINE_RELEASE_NOTES / 8));
        let shown = super::bounded_release_notes(&notes);

        assert!(shown.len() <= MAX_INLINE_RELEASE_NOTES);
        assert!(!shown.contains('\0'));
        assert!(!shown.contains('\u{202e}'));
        assert!(shown.contains("Release notes were shortened for display."));
    }
}
